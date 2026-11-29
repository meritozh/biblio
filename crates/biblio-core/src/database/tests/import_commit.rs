use super::{
    LEGACY_SOURCE_STAMP, assert_ledger, assert_legacy_data, open, populate_legacy_database,
};
use sqlx::SqlitePool;

pub(super) async fn assert_no_import_receipts(pool: &SqlitePool) {
    let counts: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(manual_import_id) FROM files),
                (SELECT COUNT(*) FROM manual_import_attempts),
                (SELECT COUNT(*) FROM manual_import_members),
                (SELECT COUNT(*) FROM manual_import_remote_receipts),
                (SELECT COUNT(*) FROM duplicate_source_disposals),
                (SELECT COUNT(*) FROM category_directory_renames)",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0, 0, 0, 0));
}

async fn assert_remote_parts(pool: &SqlitePool) {
    let parent: (i64, String, String, String, i64, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT category_id, path, remote_provider, remote_container, remote_size, remote_fs_id, remote_md5
         FROM files WHERE id=92 AND storage_kind='remote'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        parent,
        (
            71,
            "split-placeholder".into(),
            "baidu_netdisk".into(),
            "bbx1-split".into(),
            12_884_901_888,
            None,
            None
        )
    );
    let parts: Vec<(i64, String, String, String, i64, i64)> = sqlx::query_as(
        "SELECT part_index, object_name, fs_id, md5, ciphertext_size, plaintext_size
         FROM remote_parts WHERE file_id=92 ORDER BY part_index",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(
        parts,
        [
            (
                0,
                "part-zero".into(),
                "part-zero-id".into(),
                "zero-md5".into(),
                10_737_418_304,
                10_737_418_240
            ),
            (
                1,
                "part-one".into(),
                "part-one-id".into(),
                "one-md5".into(),
                2_147_483_712,
                2_147_483_648
            ),
        ]
    );
}

async fn assert_reader_state(pool: &SqlitePool) {
    let book: (i64, i64, String, String, String, String) = sqlx::query_as(
        "SELECT b.paragraph_byte, b.restart_byte, b.source_stamp, b.position_codec, b.encoding, r.id
         FROM reader_books b JOIN reader_rules r ON r.id=b.rule_id WHERE b.file_id=91",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        book,
        (
            128,
            192,
            LEGACY_SOURCE_STAMP.into(),
            "gb18030".into(),
            "gb18030".into(),
            "classic".into()
        )
    );
    let preferences: (f64, String) =
        sqlx::query_as("SELECT size_pt, default_rule FROM reader_preferences WHERE id=1")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(preferences, (21.0, "classic".into()));
}

#[tokio::test]
async fn upgrades_v7_and_v8_without_backfilling_import_receipts() {
    for version in [7, 8] {
        let dir = tempfile::tempdir().unwrap();
        populate_legacy_database(dir.path(), version)
            .await
            .close()
            .await;
        for _ in 0..2 {
            let pool = open(dir.path()).await.unwrap();
            assert_ledger(&pool, 9).await;
            assert_legacy_data(&pool).await;
            assert_remote_parts(&pool).await;
            if version == 8 {
                assert_reader_state(&pool).await;
            }
            assert_no_import_receipts(&pool).await;
            pool.close().await;
        }
    }
}

#[tokio::test]
async fn import_migration_rolls_back_all_schema_changes_and_retries_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let v8 = populate_legacy_database(dir.path(), 8).await;
    // This name collision fails the final statement, after all the tables and the column.
    sqlx::query("CREATE INDEX category_directory_renames_by_category ON files(path)")
        .execute(&v8)
        .await
        .unwrap();
    let error = open(dir.path()).await.unwrap_err();
    assert!(
        error.contains("category_directory_renames_by_category already exists"),
        "{error}"
    );
    assert_ledger(&v8, 8).await;
    assert_legacy_data(&v8).await;
    assert_remote_parts(&v8).await;
    assert_reader_state(&v8).await;
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_schema WHERE type='table' AND
         (name GLOB 'manual_import_*' OR name IN ('duplicate_source_disposals', 'category_directory_renames'))",
    )
    .fetch_all(&v8)
    .await
    .unwrap();
    assert!(tables.is_empty(), "{tables:?}");
    let import_column: Option<String> = sqlx::query_scalar(
        "SELECT name FROM pragma_table_info('files') WHERE name='manual_import_id'",
    )
    .fetch_optional(&v8)
    .await
    .unwrap();
    assert_eq!(import_column, None);

    sqlx::query("DROP INDEX category_directory_renames_by_category")
        .execute(&v8)
        .await
        .unwrap();
    v8.close().await;
    let pool = open(dir.path()).await.unwrap();
    assert_ledger(&pool, 9).await;
    assert_legacy_data(&pool).await;
    assert_remote_parts(&pool).await;
    assert_reader_state(&pool).await;
    assert_no_import_receipts(&pool).await;
    pool.close().await;
}

#[tokio::test]
async fn finalized_import_keeps_its_unique_catalog_receipt_without_an_attempt_row() {
    let dir = tempfile::tempdir().unwrap();
    let pool = open(dir.path()).await.unwrap();
    let request = "25327a3c-9b95-4bfe-a33e-1982795e0930";
    sqlx::query("INSERT INTO files(id,path,display_name,manual_import_id) VALUES (13,'atlas.txt','Atlas',?)")
        .bind(request)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let pool = open(dir.path()).await.unwrap();
    let conflict = sqlx::query(
        "INSERT INTO files(path,display_name,manual_import_id) VALUES ('atlas-2.txt','Atlas',?)",
    )
    .bind(request)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        conflict
            .as_database_error()
            .is_some_and(|error| error.is_unique_violation())
    );
    let restored: (i64, String) =
        sqlx::query_as("SELECT id, path FROM files WHERE manual_import_id=?")
            .bind(request)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(restored, (13, "atlas.txt".into()));
    pool.close().await;
}

#[tokio::test]
async fn reopen_keeps_recovery_evidence_after_catalog_changes_and_attempt_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    populate_legacy_database(dir.path(), 8).await.close().await;
    let pool = open(dir.path()).await.unwrap();

    let mut write = pool.begin().await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO files (id,path,display_name,category_id,manual_import_id)
             VALUES (93,'Old library/atlas.zip','Atlas',71,'402eb19b-e765-40f6-9741-2fe58de09709');
         INSERT INTO manual_import_attempts (attempt,confirmation_id,item_id,source_path,source_read_path,source_key,
             source_identity,source_volume_identity,category_id,category_name,schema_snapshot,mode,storage_root,
             target_directory,target_volume_identity,target_directory_identity,authorization_id,work_directory,
             staged_path,staged_identity,final_path,final_identity,artifact_size,artifact_sha256,phase,file_id,
             old_file_id,old_edit_digest,old_object_snapshot,replacement_phase,warning)
         VALUES ('402eb19b-e765-40f6-9741-2fe58de09709','c296deca-bacb-4ddb-8fe2-3c438a49bd3c',
             '85c7d296-3f72-4bc0-8ef3-5a3d0f29417c','/incoming/atlas','/incoming/atlas','source-key',
             'atlas-directory','source-volume',71,'Old library','rules-at-confirmation','move','/old/storage',
             '/old/storage/Old library','target-volume','target-directory','import-grant','/old/storage/work',
             '/old/storage/work/atlas.zip','artifact-id','/old/storage/Old library/atlas.zip','artifact-id',
             1024,'artifact-digest','recorded',93,92,'old-edit-v1','frozen-remote-identity','awaiting-removal','source retained');
         INSERT INTO manual_import_members (attempt,relative_path,kind,source_identity,parent_identity,size,sha256,cleanup_state,isolation_path)
         VALUES ('402eb19b-e765-40f6-9741-2fe58de09709','readme.txt','file','member-id','atlas-directory',16,
             'member-digest','isolated','/incoming/work/readme.txt');
         INSERT INTO manual_import_remote_receipts (attempt,object_index,old_file_id,provider,account,remote_root,
             remote_container,object_name,object_identity,plaintext_size,total_plaintext_size,dispatch_state,receipt)
         VALUES ('402eb19b-e765-40f6-9741-2fe58de09709',0,92,'baidu_netdisk','original-account','/remote',
             'bbx1-split','part-zero','part-zero-id',10737418240,12884901888,'confirmed','provider-success'),
                ('402eb19b-e765-40f6-9741-2fe58de09709',1,92,'baidu_netdisk','original-account','/remote',
             'bbx1-split','part-one','part-one-id',2147483648,12884901888,'unknown',NULL);
         INSERT INTO duplicate_source_disposals (operation,category_id,category_name,storage_root,target_directory,
             target_volume_identity,target_directory_identity,source_path,source_identity,source_parent_identity,
             source_volume_identity,isolation_path,old_file_id,old_edit_digest,authorization_id,phase)
         VALUES ('767ae092-a0c5-4141-b8a1-86f567a0f097',71,'Old library','/old/storage','/old/storage/Old library',
             'target-volume','target-directory','/incoming/copy.txt','duplicate-id','source-directory',
             'source-volume','/incoming/work/copy.txt',91,'duplicate-edit-v1','duplicate-grant','isolated');
         INSERT INTO category_directory_renames (operation,category_id,old_name,new_name,old_path,new_path,
             volume_identity,directory_identity,authorization_id,phase)
         VALUES ('51400ffb-f4a6-480e-99a5-3fe0d8778f89',71,'Old library','New library','/old/storage/Old library',
             '/old/storage/New library','target-volume','target-directory','rename-grant','moved');",
    )
    .execute(&mut *write)
    .await
    .unwrap();
    write.commit().await.unwrap();

    sqlx::raw_sql("DELETE FROM files WHERE id IN (91,93); DELETE FROM categories WHERE id=71;")
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;

    let pool = open(dir.path()).await.unwrap();
    let pending: (
        i64,
        i64,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT a.category_id, a.file_id, a.category_name, a.target_directory, a.final_identity,
                a.phase, m.relative_path, m.isolation_path, m.cleanup_state
         FROM manual_import_attempts a JOIN manual_import_members m USING(attempt)
         WHERE a.attempt='402eb19b-e765-40f6-9741-2fe58de09709'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        pending,
        (
            71,
            93,
            "Old library".into(),
            "/old/storage/Old library".into(),
            "artifact-id".into(),
            "recorded".into(),
            "readme.txt".into(),
            "/incoming/work/readme.txt".into(),
            "isolated".into()
        )
    );
    let duplicate: (i64, i64, String, String, String, String) = sqlx::query_as(
        "SELECT category_id, old_file_id, source_path, isolation_path, authorization_id, phase
         FROM duplicate_source_disposals WHERE operation='767ae092-a0c5-4141-b8a1-86f567a0f097'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        duplicate,
        (
            71,
            91,
            "/incoming/copy.txt".into(),
            "/incoming/work/copy.txt".into(),
            "duplicate-grant".into(),
            "isolated".into()
        )
    );
    let rename: (i64, String, String, String, String, String) = sqlx::query_as(
        "SELECT category_id, old_path, new_path, directory_identity, authorization_id, phase
         FROM category_directory_renames WHERE operation='51400ffb-f4a6-480e-99a5-3fe0d8778f89'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        rename,
        (
            71,
            "/old/storage/Old library".into(),
            "/old/storage/New library".into(),
            "target-directory".into(),
            "rename-grant".into(),
            "moved".into()
        )
    );
    sqlx::query(
        "DELETE FROM manual_import_attempts WHERE attempt='402eb19b-e765-40f6-9741-2fe58de09709'",
    )
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    let pool = open(dir.path()).await.unwrap();
    let pending_members: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM manual_import_members")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pending_members, 0);
    let remote: Vec<(i64, String, String, i64, i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT r.object_index, r.object_name, r.object_identity, r.plaintext_size, r.total_plaintext_size,
                r.account, r.dispatch_state, r.receipt
         FROM manual_import_remote_receipts r JOIN remote_parts p ON r.old_file_id=p.file_id AND r.object_index=p.part_index
         WHERE r.old_file_id=92 AND p.object_name=r.object_name ORDER BY r.object_index",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        remote,
        [
            (
                0,
                "part-zero".into(),
                "part-zero-id".into(),
                10_737_418_240,
                12_884_901_888,
                "original-account".into(),
                "confirmed".into(),
                Some("provider-success".into())
            ),
            (
                1,
                "part-one".into(),
                "part-one-id".into(),
                2_147_483_648,
                12_884_901_888,
                "original-account".into(),
                "unknown".into(),
                None
            ),
        ]
    );
    pool.close().await;
}
