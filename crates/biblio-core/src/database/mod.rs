pub mod recovery;

struct Migration {
    version: i64,
    description: &'static str,
    sql: &'static str,
}

fn get_migrations() -> Vec<Migration> {
    vec![
        Migration {
            version: 1,
            description: "complete schema",
            sql: include_str!("schema.sql"),
        },
        Migration {
            version: 2,
            description: "remote container marker",
            // NULL = legacy raw upload; 'bbx1' = encrypted container object.
            // The download/re-encrypt paths key off this column, so it is the
            // authority for whether a remote object must be unwrapped.
            sql: "ALTER TABLE files ADD COLUMN remote_container TEXT;",
        },
        Migration {
            version: 3,
            description: "seed galgame filename prompt",
            // The galgame pipeline's filename LLM node resolves the active
            // (galgame, filename) prompt; `prompt_get_active` errors when none
            // exists, which would mark every galgame import as failed. Seed a
            // default so a fresh galgame category works out of the box.
            // INSERT-only: idempotent across existing DBs (no prior galgame
            // rows) and never touches user-edited prompts.
            sql: "INSERT INTO prompts (name, content, category, is_default, mime_group, step, schema_slug) VALUES \
                  ('Galgame Filename Extraction', \
                   'Extract the clean visual-novel / galgame title from this archive or folder name. Rules:' || char(10) || \
                   '- display_name: the game title only. Strip brand/circle tags like [Brand] or （ブランド）, release dates like (2020) or [2020.12], version markers, scanlator/cracker tags, and any [DL版] / [体験版] / region markers. Keep the original language; DO NOT translate.' || char(10) || \
                   '- authors: always return an empty list. The developer is filled from VNDB after the user confirms a match, not from the filename.' || char(10) || \
                   '- progress: null.' || char(10) || \
                   '' || char(10) || \
                   'Example:' || char(10) || \
                   '[Brand] 素晴らしき日々 (2010) [DL版] => display_name: 素晴らしき日々' || char(10) || \
                   '[まどそふと] ハミダシクリエイティブ凸 [DL版].zip => display_name: ハミダシクリエイティブ凸', \
                   'galgame_filename', 1, 'game', 'filename', 'galgame');",
        },
        Migration {
            version: 4,
            description: "remote multi-part objects",
            // A file larger than the remote per-object cap (Baidu SVIP: 20 GB)
            // is uploaded as N encrypted parts instead of one object. Each part
            // is an independent `.bbx` with its own remote object; this table
            // maps one logical file -> its ordered parts. The file row carries
            // `remote_container = 'bbx1-split'`; single-object rows ('bbx1') and
            // legacy raw rows (NULL) have no parts and are untouched.
            sql: "CREATE TABLE IF NOT EXISTS remote_parts (\
                      file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE, \
                      part_index INTEGER NOT NULL, \
                      object_name TEXT NOT NULL, \
                      fs_id TEXT, \
                      md5 TEXT, \
                      ciphertext_size INTEGER, \
                      plaintext_size INTEGER, \
                      PRIMARY KEY (file_id, part_index)\
                  );",
        },
        Migration {
            version: 5,
            description: "favorite file marker",
            sql: "ALTER TABLE files ADD COLUMN is_favorite BOOLEAN NOT NULL DEFAULT 0;\
                  CREATE INDEX IF NOT EXISTS idx_files_favorite ON files(is_favorite);",
        },
        Migration {
            version: 6,
            description: "runtime-defined schemas",
            // Schemas (resource types) become first-class rows instead of a
            // hard-coded enum + TS registry. `pipeline_template` picks the
            // built-in node composition (novel/comic/galgame) so behavior is
            // unchanged for the three seeded schemas; custom schemas added
            // later reuse a template. `semantic` on schema_fields marks the
            // fields code behavior attaches to (authors/cover/progress/...);
            // custom fields carry NULL and are pure data (metadata EAV).
            // Seeds mirror exactly the former frontend REGISTRY and
            // PROMPT_STEPS_BY_SCHEMA in src/lib/categorySchema.ts.
            sql: "CREATE TABLE IF NOT EXISTS schemas (\
                      id TEXT PRIMARY KEY,\
                      name TEXT NOT NULL,\
                      icon TEXT,\
                      description TEXT,\
                      accepted_extensions TEXT NOT NULL DEFAULT '[]',\
                      pipeline_template TEXT NOT NULL DEFAULT 'novel',\
                      is_builtin BOOLEAN NOT NULL DEFAULT 0,\
                      sort_order INTEGER NOT NULL DEFAULT 0,\
                      created_at TEXT NOT NULL DEFAULT (datetime('now')),\
                      updated_at TEXT NOT NULL DEFAULT (datetime('now'))\
                  );\
                  CREATE TABLE IF NOT EXISTS schema_fields (\
                      id INTEGER PRIMARY KEY AUTOINCREMENT,\
                      schema_id TEXT NOT NULL REFERENCES schemas(id) ON DELETE CASCADE,\
                      field_key TEXT NOT NULL,\
                      semantic TEXT,\
                      field_type TEXT NOT NULL DEFAULT 'builtin',\
                      label TEXT NOT NULL,\
                      options TEXT,\
                      form_visible BOOLEAN NOT NULL DEFAULT 1,\
                      card_visible BOOLEAN NOT NULL DEFAULT 0,\
                      sortable BOOLEAN NOT NULL DEFAULT 0,\
                      filterable BOOLEAN NOT NULL DEFAULT 0,\
                      required BOOLEAN NOT NULL DEFAULT 0,\
                      order_index INTEGER NOT NULL DEFAULT 0,\
                      UNIQUE(schema_id, field_key)\
                  );\
                  CREATE TABLE IF NOT EXISTS schema_pipeline_steps (\
                      id INTEGER PRIMARY KEY AUTOINCREMENT,\
                      schema_id TEXT NOT NULL REFERENCES schemas(id) ON DELETE CASCADE,\
                      step_key TEXT NOT NULL,\
                      label TEXT NOT NULL,\
                      enabled BOOLEAN NOT NULL DEFAULT 1,\
                      order_index INTEGER NOT NULL DEFAULT 0,\
                      UNIQUE(schema_id, step_key)\
                  );\
                  INSERT INTO schemas (id, name, accepted_extensions, pipeline_template, is_builtin, sort_order) VALUES \
                      ('novel', 'Novel', '[\"txt\"]', 'novel', 1, 0),\
                      ('comic', 'Comic', '[\"cbz\",\"zip\",\"cbr\",\"rar\"]', 'comic', 1, 1),\
                      ('galgame', 'Galgame', '[\"zip\",\"7z\",\"rar\"]', 'galgame', 1, 2);\
                  INSERT INTO schema_fields (schema_id, field_key, semantic, field_type, label, form_visible, card_visible, order_index) VALUES \
                      ('novel', 'display_name', 'display_name', 'builtin', 'Display Name', 1, 0, 0),\
                      ('novel', 'category', 'category', 'builtin', 'Category', 1, 0, 1),\
                      ('novel', 'authors', 'authors', 'builtin', 'Authors', 1, 1, 2),\
                      ('novel', 'tags', 'tags', 'builtin', 'Tags', 1, 0, 3),\
                      ('novel', 'progress', 'progress', 'builtin', 'Progress', 1, 0, 4),\
                      ('comic', 'display_name', 'display_name', 'builtin', 'Display Name', 1, 0, 0),\
                      ('comic', 'category', 'category', 'builtin', 'Category', 1, 0, 1),\
                      ('comic', 'authors', 'authors', 'builtin', 'Authors', 1, 1, 2),\
                      ('comic', 'cover', 'cover', 'builtin', 'Cover', 1, 0, 3),\
                      ('galgame', 'display_name', 'display_name', 'builtin', 'Display Name', 1, 0, 0),\
                      ('galgame', 'category', 'category', 'builtin', 'Category', 1, 0, 1),\
                      ('galgame', 'authors', 'authors', 'builtin', 'Authors', 1, 1, 2),\
                      ('galgame', 'cover', 'cover', 'builtin', 'Cover', 1, 0, 3);\
                  INSERT INTO schema_pipeline_steps (schema_id, step_key, label, enabled, order_index) VALUES \
                      ('novel', 'filename', 'Filename extraction', 1, 0),\
                      ('novel', 'content', 'Content analysis', 1, 1),\
                      ('comic', 'filename', 'Filename extraction', 1, 0),\
                      ('comic', 'cover_pick', 'Cover detection', 1, 1),\
                      ('comic', 'filename_folder', 'Folder filename extraction', 1, 2),\
                      ('galgame', 'filename', 'Filename extraction', 1, 0);",
        },
        Migration {
            version: 7,
            description: "vndb pipeline step for galgame",
            // The VNDB metadata lookup (review-dialog enrichment for
            // galgame imports) becomes a toggleable pipeline step so the
            // schema editor can switch it off. Frontend gates its VNDB
            // panel on this step being enabled.
            sql: "INSERT OR IGNORE INTO schema_pipeline_steps (schema_id, step_key, label, enabled, order_index) VALUES \
                      ('galgame', 'vndb', 'VNDB metadata lookup', 1, 1);",
        },
        Migration {
            version: 8,
            description: "text reader state",
            sql: include_str!("text_reader.sql"),
        },
        Migration {
            version: 9,
            description: "manga reader state",
            sql: include_str!("manga_reader.sql"),
        },
        Migration {
            version: 10,
            description: "extend comic accepted extensions",
            sql: "UPDATE schemas
                  SET accepted_extensions = (
                      SELECT json_group_array(ext)
                      FROM (
                          SELECT value AS ext, key AS ord, 0 AS grp
                          FROM json_each(schemas.accepted_extensions)
                          UNION ALL
                          SELECT v.ext, v.ord, 1 AS grp
                          FROM (
                              SELECT 'cb7' AS ext, 0 AS ord
                              UNION ALL SELECT 'cbt', 1
                              UNION ALL SELECT 'tar', 2
                          ) AS v
                          WHERE NOT EXISTS (
                              SELECT 1
                              FROM json_each(schemas.accepted_extensions) AS e
                              WHERE lower(e.value) = v.ext
                          )
                          ORDER BY grp, ord
                      )
                  )
                  WHERE id = 'comic' AND is_builtin = 1 AND json_valid(accepted_extensions);",
        },
        Migration {
            version: 11,
            description: "remote upload checkpoints",
            sql: "CREATE TABLE IF NOT EXISTS remote_upload_checkpoints (\
                      file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE, \
                      source_size INTEGER NOT NULL, \
                      source_mtime INTEGER NOT NULL, \
                      is_split BOOLEAN NOT NULL DEFAULT 0, \
                      placeholder_path TEXT, \
                      slice_size INTEGER NOT NULL, \
                      part_size INTEGER NOT NULL, \
                      current_part_index INTEGER NOT NULL DEFAULT 0, \
                      current_object_name TEXT NOT NULL, \
                      current_temp_file TEXT NOT NULL, \
                      current_ciphertext_size INTEGER NOT NULL, \
                      current_block_list_json TEXT NOT NULL, \
                      current_upload_id TEXT, \
                      completed_parts_json TEXT NOT NULL DEFAULT '[]', \
                      updated_at TEXT NOT NULL DEFAULT (datetime('now'))\
                  );",
        },
        Migration {
            version: 12,
            description: "editable builtin reader rules",
            sql: "CREATE TABLE IF NOT EXISTS reader_rule_overrides (\
                      rule_id TEXT PRIMARY KEY NOT NULL REFERENCES reader_rules(id) ON DELETE CASCADE, \
                      name TEXT NOT NULL, \
                      mode TEXT NOT NULL CHECK (mode IN ('template', 'regex')), \
                      chapter TEXT NOT NULL CHECK (length(chapter) > 0), \
                      volume TEXT, \
                      CHECK (rule_id != 'auto')\
                  );",
        },
        Migration {
            version: 13,
            description: "one category per built-in kind",
            sql: include_str!("fixed_categories.sql"),
        },
        Migration {
            version: 14,
            description: "drop runtime schemas",
            // Categories and schemas live in code (`crate::category`) since
            // migration 13: the runtime schema tables and the categories'
            // name-derived folder, icon, description and default flag are
            // read by nothing. Values of retired custom fields stay in
            // `metadata`.
            sql: "DROP TABLE IF EXISTS schema_pipeline_steps;\
                  DROP TABLE IF EXISTS schema_fields;\
                  DROP TABLE IF EXISTS schemas;\
                  ALTER TABLE categories DROP COLUMN description;\
                  ALTER TABLE categories DROP COLUMN icon;\
                  ALTER TABLE categories DROP COLUMN is_default;\
                  ALTER TABLE categories DROP COLUMN folder_name;",
        },
        Migration {
            version: 15,
            description: "drop legacy prompt columns",
            // `(schema_slug, step)` has keyed prompts since the schema-slug
            // refactor; `mime_group` and `category` were only written. A
            // legacy row without a slug takes the one its `mime_group`
            // names, inactive, as such rows were never looked up.
            sql: "UPDATE prompts SET is_default = 0, schema_slug = CASE mime_group \
                      WHEN 'archive' THEN 'comic' \
                      WHEN 'image_folder' THEN 'comic' \
                      WHEN 'game' THEN 'galgame' \
                      ELSE 'novel' END \
                  WHERE schema_slug IS NULL;\
                  DROP INDEX IF EXISTS idx_prompts_mime_step;\
                  ALTER TABLE prompts DROP COLUMN mime_group;\
                  ALTER TABLE prompts DROP COLUMN category;",
        },
        Migration {
            version: 16,
            description: "persistent duplicate pair dismissals",
            sql: "CREATE TABLE IF NOT EXISTS duplicate_dismissals (\
                      file_a INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE, \
                      file_b INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE, \
                      created_at TEXT NOT NULL DEFAULT (datetime('now')), \
                      PRIMARY KEY (file_a, file_b), \
                      CHECK (file_a < file_b)\
                  );\
                  CREATE INDEX IF NOT EXISTS idx_duplicate_dismissals_b \
                      ON duplicate_dismissals(file_b);",
        },
        Migration {
            version: 17,
            description: "local duplicate fingerprint caches",
            sql: "CREATE TABLE IF NOT EXISTS cover_fingerprints (\
                      file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE, \
                      version INTEGER NOT NULL, \
                      cover_sha256 TEXT NOT NULL, \
                      dhash_h INTEGER NOT NULL, \
                      dhash_v INTEGER NOT NULL, \
                      spread_left_h INTEGER, \
                      spread_left_v INTEGER, \
                      spread_right_h INTEGER, \
                      spread_right_v INTEGER, \
                      aspect_milli INTEGER NOT NULL, \
                      color_sig BLOB NOT NULL, \
                      is_low_contrast INTEGER NOT NULL DEFAULT 0, \
                      is_grayscale INTEGER NOT NULL DEFAULT 0, \
                      updated_at TEXT NOT NULL DEFAULT (datetime('now'))\
                  );\
                  CREATE INDEX IF NOT EXISTS idx_cover_fingerprints_sha256 \
                      ON cover_fingerprints(cover_sha256);\
                  CREATE TRIGGER IF NOT EXISTS trg_covers_fp_invalidate_insert \
                  AFTER INSERT ON covers \
                  BEGIN \
                      DELETE FROM cover_fingerprints WHERE file_id = NEW.file_id; \
                  END;\
                  CREATE TRIGGER IF NOT EXISTS trg_covers_fp_invalidate_update \
                  AFTER UPDATE OF data ON covers \
                  BEGIN \
                      DELETE FROM cover_fingerprints WHERE file_id = NEW.file_id; \
                  END;\
                  CREATE TRIGGER IF NOT EXISTS trg_covers_fp_invalidate_delete \
                  AFTER DELETE ON covers \
                  BEGIN \
                      DELETE FROM cover_fingerprints WHERE file_id = OLD.file_id; \
                  END;\
                  CREATE TABLE IF NOT EXISTS file_fingerprints (\
                      file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE, \
                      version INTEGER NOT NULL, \
                      file_size INTEGER NOT NULL, \
                      mtime_secs INTEGER NOT NULL, \
                      plaintext_sha256 TEXT, \
                      text_norm_len INTEGER, \
                      text_shingles BLOB, \
                      updated_at TEXT NOT NULL DEFAULT (datetime('now'))\
                  );\
                  CREATE INDEX IF NOT EXISTS idx_file_fingerprints_sha256 \
                      ON file_fingerprints(plaintext_sha256) \
                      WHERE plaintext_sha256 IS NOT NULL;",
        },
        Migration {
            version: 18,
            description: "preserve subsecond mtime on cached file fingerprints",
            sql: "ALTER TABLE file_fingerprints ADD COLUMN mtime_nanos INTEGER NOT NULL DEFAULT 0;",
        },
    ]
}

pub(crate) async fn open(directory: &std::path::Path) -> Result<sqlx::SqlitePool, String> {
    let pool = open_through(directory, i64::MAX).await?;
    crate::category::ensure_rows(&pool).await?;
    Ok(pool)
}

/// Opens the library database with the migrations up to `version` applied.
async fn open_through(
    directory: &std::path::Path,
    version: i64,
) -> Result<sqlx::SqlitePool, String> {
    use sqlx::SqlSafeStr;
    use sqlx::migrate::{Migration as SqlMigration, MigrationType, Migrator};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let options = SqliteConnectOptions::new()
        .filename(directory.join("biblio.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .connect_with(options)
        .await
        .map_err(|e| e.to_string())?;
    let migrations = get_migrations()
        .into_iter()
        .filter(|m| m.version <= version)
        .map(|m| {
            SqlMigration::new(
                m.version,
                m.description.into(),
                MigrationType::ReversibleUp,
                m.sql.into_sql_str(),
                false,
            )
        })
        .collect::<Vec<_>>();
    Migrator {
        migrations: migrations.into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .map_err(|e| format!("Database migration failed: {e}"))?;
    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::{get_migrations, open, open_through};
    use sqlx::SqlitePool;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::path::Path;

    // SHA-384 checksums in the pre-reader migration ledger, independent of the current SQL.
    const LEGACY_CHECKSUMS: [&str; 7] = [
        "E6DA0E47BB56EA628D419AB453B823D44220E6E7DE067DF1ECCF21A4588001F73A1EC334C26201372A3855D317BA6367",
        "C5B810D7A498A21C85059BAC6DDC162AAA4394DED388EECD6E7A070E5DF4C628650F8CA7E609E4AE69FEB96292EBE024",
        "70CEA11FCEBA2BDB02E42319184E8147267F1EFA0C7F8F10D28D95EE0C0E8B9A657D4B61275324FE8C6EDF17BA34EF71",
        "8899942B12BC2D2D10C0478AB5E30484C6595DB4272D367B9992CD031D2D0B920BB72A4726765561A54EFF04B963ECEA",
        "56D3A963DA0CF1FF18734A3D807BB4CDEDD38AD14C8C050BB7A72DEB3354082AD12F3C91D3368DFB88E2C22653196D0C",
        "A8496DA36544243EEF23D34F0C10C20D8A68A19FAC140608A65D3DF3C431096BAB860CA9A84C505D5896FBB0E3A7F5BF",
        "E666EB2749E0E34882AE85DC33F16A964FC6ABDCD4087C9FD94785CEDA61B37B19DE96326750293907EF8861062EFA33",
    ];

    async fn populate_legacy_database(dir: &Path, version: usize) -> SqlitePool {
        let options = SqliteConnectOptions::new()
            .filename(dir.join("biblio.db"))
            .create_if_missing(true);
        let old = SqlitePool::connect_with(options).await.unwrap();
        sqlx::query(
            "CREATE TABLE _sqlx_migrations(
                version BIGINT PRIMARY KEY, description TEXT NOT NULL,
                installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
                success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL
             )",
        )
        .execute(&old)
        .await
        .unwrap();
        for (migration, checksum) in get_migrations()
            .into_iter()
            .zip(&LEGACY_CHECKSUMS[..version])
        {
            sqlx::raw_sql(migration.sql).execute(&old).await.unwrap();
            sqlx::query(
                "INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time)
                         VALUES(?,?,1,unhex(?),0)",
            )
            .bind(migration.version)
            .bind(migration.description)
            .bind(*checksum)
            .execute(&old)
            .await
            .unwrap();
        }
        sqlx::raw_sql(
            r#"
            INSERT INTO categories(id,name,schema_slug,view_config)
                VALUES(71,'Old library','novel','{"open_app":"TextEdit"}');
            INSERT INTO files(id,path,display_name,category_id,progress)
                VALUES(91,'Old library/title.txt','水浒传',71,'完结');
            INSERT INTO tags(id,name) VALUES(81,'经典');
            INSERT INTO file_tags(file_id,tag_id) VALUES(91,81);
            UPDATE app_settings SET value='/old/storage' WHERE key='storage_path';
        "#,
        )
        .execute(&old)
        .await
        .unwrap();
        old
    }

    async fn assert_legacy_data(pool: &SqlitePool) {
        let row: (String, String, String, String, bool, String) = sqlx::query_as(
            "SELECT f.path, f.display_name, f.progress, t.name, f.is_favorite, c.name
             FROM files f JOIN categories c ON f.category_id=c.id
             JOIN file_tags ft ON f.id=ft.file_id JOIN tags t ON t.id=ft.tag_id WHERE f.id=91",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(
            row,
            (
                "Old library/title.txt".into(),
                "水浒传".into(),
                "完结".into(),
                "经典".into(),
                false,
                "Old library".into()
            )
        );
        let storage: String =
            sqlx::query_scalar("SELECT value FROM app_settings WHERE key='storage_path'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(storage, "/old/storage");
    }

    async fn assert_ledger(pool: &SqlitePool, version: usize) {
        let ledger: Vec<(i64, bool, String)> = sqlx::query_as(
            "SELECT version,success,hex(checksum) FROM _sqlx_migrations ORDER BY version",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        assert_eq!(ledger.len(), version);
        for (i, (v, success, checksum)) in ledger.iter().enumerate() {
            assert_eq!((*v, *success), (i as i64 + 1, true));
            if let Some(expected) = LEGACY_CHECKSUMS.get(i) {
                assert_eq!(checksum, expected, "checksum for migration {v}");
            }
        }
    }

    #[tokio::test]
    async fn opens_populated_tauri_database_and_preserves_migration_history() {
        let dir = tempfile::tempdir().unwrap();
        populate_legacy_database(dir.path(), 1).await.close().await;
        for _ in 0..2 {
            let pool = open(dir.path()).await.unwrap();
            assert_ledger(&pool, 18).await;
            assert_legacy_data(&pool).await;
            let categories: Vec<(String, String, Option<String>)> =
                sqlx::query_as("SELECT schema_slug, name, view_config FROM categories ORDER BY id")
                    .fetch_all(&pool)
                    .await
                    .unwrap();
            assert_eq!(
                categories,
                [
                    ("novel".into(), "Old library".into(), None),
                    ("comic".into(), "Comic".into(), None),
                    ("galgame".into(), "Galgame".into(), None),
                ]
            );
            let schema_tables: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name GLOB 'schema*'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(schema_tables, 0);
            let rules: Vec<String> =
                sqlx::query_scalar("SELECT id FROM reader_rules WHERE kind='builtin' ORDER BY id")
                    .fetch_all(&pool)
                    .await
                    .unwrap();
            assert_eq!(
                rules,
                [
                    "auto",
                    "classic",
                    "common",
                    "digits",
                    "english",
                    "number-title",
                    "symbols"
                ]
            );
            let defaults: (Option<String>, Option<String>, f64, f64, f64, bool, Option<String>) =
                sqlx::query_as("SELECT external_app,font_family,size_pt,line_ratio,spacing_pt,collapse_blanks,default_rule
                                FROM reader_preferences WHERE id=1")
                    .fetch_one(&pool).await.unwrap();
            assert_eq!(defaults, (None, None, 18.0, 1.6, 0.0, true, None));
            let books: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reader_books")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(books, 0);
            let manga_defaults: (Option<String>, String, String, String, bool, i64, String) =
                sqlx::query_as("SELECT external_app,page_mode,direction,fit_mode,first_page_single,page_gap,background
                                FROM manga_preferences WHERE id=1")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(
                manga_defaults,
                (
                    None,
                    "double".into(),
                    "rtl".into(),
                    "contain".into(),
                    true,
                    0,
                    "theme".into()
                )
            );
            let manga_books: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM manga_books")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(manga_books, 0);
            pool.close().await;
        }
    }

    #[tokio::test]
    async fn reader_migration_rolls_back_and_retries_on_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let old = populate_legacy_database(dir.path(), 7).await;
        // Force the last statement of v8 to fail after all three tables have been created.
        sqlx::query("CREATE INDEX reader_books_by_rule ON files(path)")
            .execute(&old)
            .await
            .unwrap();
        let error = open(dir.path()).await.unwrap_err();
        assert!(
            error.contains("reader_books_by_rule already exists"),
            "{error}"
        );
        assert_legacy_data(&old).await;
        assert_ledger(&old, 7).await;
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name GLOB 'reader_*'",
        )
        .fetch_all(&old)
        .await
        .unwrap();
        assert!(tables.is_empty(), "{tables:?}");

        sqlx::query("DROP INDEX reader_books_by_rule")
            .execute(&old)
            .await
            .unwrap();
        old.close().await;
        let upgraded = open(dir.path()).await.unwrap();
        assert_ledger(&upgraded, 18).await;
        assert_legacy_data(&upgraded).await;
        upgraded.close().await;
    }

    #[tokio::test]
    async fn migration_v10_preserves_custom_comic_extensions_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let db = populate_legacy_database(dir.path(), 7).await;
        sqlx::query(
            "UPDATE schemas SET accepted_extensions = '[\"cbz\",\"zip\",\"pdf\",\"cb7\"]' WHERE id = 'comic'",
        )
        .execute(&db)
        .await
        .unwrap();
        db.close().await;

        let upgraded = open_through(dir.path(), 13).await.unwrap();
        assert_ledger(&upgraded, 13).await;
        let comic_exts: String =
            sqlx::query_scalar("SELECT accepted_extensions FROM schemas WHERE id='comic'")
                .fetch_one(&upgraded)
                .await
                .unwrap();
        assert_eq!(comic_exts, r#"["cbz","zip","pdf","cb7","cbt","tar"]"#);
        upgraded.close().await;
    }

    #[tokio::test]
    async fn deleting_rules_clears_references_and_deleting_files_cascades_to_reader_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).await.unwrap();
        sqlx::raw_sql("
            INSERT INTO files(id,path,display_name) VALUES (1,'a.txt','A'),(2,'b.txt','B'),(3,'c.txt','C');
            INSERT INTO reader_rules(id,kind,name,mode,chapter) VALUES ('my-rule','custom','My rule','regex','Chapter');
            UPDATE reader_preferences SET default_rule='my-rule' WHERE id=1;
            INSERT INTO reader_books(file_id,paragraph_byte,restart_byte,rule_id)
                VALUES (1,10,15,'my-rule'),(2,50,50,'my-rule'),(3,0,0,'auto');
            DELETE FROM reader_rules WHERE id='my-rule';
        ").execute(&db).await.unwrap();
        let default: Option<String> =
            sqlx::query_scalar("SELECT default_rule FROM reader_preferences WHERE id=1")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(default, None);
        let books: Vec<(i64, i64, i64, Option<String>)> = sqlx::query_as(
            "SELECT file_id,paragraph_byte,restart_byte,rule_id FROM reader_books ORDER BY file_id",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(
            books,
            [
                (1, 10, 15, None),
                (2, 50, 50, None),
                (3, 0, 0, Some("auto".into()))
            ]
        );

        sqlx::query("DELETE FROM files WHERE id=1")
            .execute(&db)
            .await
            .unwrap();
        let remaining: Vec<i64> =
            sqlx::query_scalar("SELECT file_id FROM reader_books ORDER BY file_id")
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(remaining, [2, 3]);
        db.close().await;
    }

    #[tokio::test]
    async fn deleting_files_cascades_to_manga_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO files(id,path,display_name) VALUES (1,'a.cbz','A'),(2,'b.cbz','B');
             INSERT INTO manga_books(file_id,page_index,page_count,page_mode,direction,first_page_single)
                 VALUES (1,5,20,'double','rtl',1),(2,3,12,'single','ltr',0);
             DELETE FROM files WHERE id=1;",
        )
        .execute(&db)
        .await
        .unwrap();
        let remaining: Vec<(i64, i64)> =
            sqlx::query_as("SELECT file_id, page_index FROM manga_books ORDER BY file_id")
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(remaining, [(2, 3)]);
        db.close().await;
    }

    #[tokio::test]
    async fn failed_replacement_preserves_existing_file_and_database_backup() {
        use crate::{
            Library, commands::file::search_lucky_status::file_replace,
            database::recovery::DatabaseRecovery,
        };
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        assert!(
            Library::open(dir.path().to_owned(), |_, _| {})
                .await
                .is_err()
        );
        let storage = dir.path().join("storage");
        std::fs::create_dir(&storage).unwrap();
        std::fs::write(storage.join("old.txt"), b"original").unwrap();
        let candidate = dir.path().join("incoming.txt");
        std::fs::write(&candidate, b"replacement").unwrap();
        sqlx::query("UPDATE app_settings SET value=? WHERE key='storage_path'")
            .bind(storage.to_str().unwrap())
            .execute(&lib.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO files(id,path,display_name,in_storage,is_favorite) VALUES(77,'old.txt','Old',1,1)").execute(&lib.pool).await.unwrap();
        let result = file_replace(
            lib.clone(),
            77,
            candidate.to_string_lossy().into_owned(),
            "invalid".into(),
            Some(-1),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await;
        assert_eq!(result.err().as_deref(), Some("CATEGORY_NOT_FOUND"));
        assert_eq!(std::fs::read(storage.join("old.txt")).unwrap(), b"original");
        assert!(candidate.is_file());
        let backup = DatabaseRecovery::create_backup(&lib).await.unwrap();
        let snapshot = SqlitePoolOptions::new()
            .connect_with(SqliteConnectOptions::new().filename(backup).read_only(true))
            .await
            .unwrap();
        let favorite: bool = sqlx::query_scalar("SELECT is_favorite FROM files WHERE id=77")
            .fetch_one(&snapshot)
            .await
            .unwrap();
        assert!(favorite);
    }

    /// The ledger `main` writes: a library opened by either build keeps
    /// opening in the other only while every applied migration's SQL is
    /// byte-identical.
    #[test]
    fn migration_checksums_match_main() {
        use sha2::{Digest, Sha384};
        const MAIN: [&str; 8] = [
            "E6DA0E47BB56EA628D419AB453B823D44220E6E7DE067DF1ECCF21A4588001F73A1EC334C26201372A3855D317BA6367",
            "C5B810D7A498A21C85059BAC6DDC162AAA4394DED388EECD6E7A070E5DF4C628650F8CA7E609E4AE69FEB96292EBE024",
            "70CEA11FCEBA2BDB02E42319184E8147267F1EFA0C7F8F10D28D95EE0C0E8B9A657D4B61275324FE8C6EDF17BA34EF71",
            "8899942B12BC2D2D10C0478AB5E30484C6595DB4272D367B9992CD031D2D0B920BB72A4726765561A54EFF04B963ECEA",
            "56D3A963DA0CF1FF18734A3D807BB4CDEDD38AD14C8C050BB7A72DEB3354082AD12F3C91D3368DFB88E2C22653196D0C",
            "A8496DA36544243EEF23D34F0C10C20D8A68A19FAC140608A65D3DF3C431096BAB860CA9A84C505D5896FBB0E3A7F5BF",
            "E666EB2749E0E34882AE85DC33F16A964FC6ABDCD4087C9FD94785CEDA61B37B19DE96326750293907EF8861062EFA33",
            "02AEDC34B04EA954FBBF80EDDFAF6A181F20B0CFE2311598A9B9B4B03CC7CC93B7FC563D0A7515E33D6E444B055DE19E",
        ];
        let ours: Vec<String> = super::get_migrations()
            .iter()
            .map(|m| {
                Sha384::digest(m.sql.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect()
            })
            .collect();
        assert_eq!(ours.len(), 18);
        assert_eq!(&ours[..MAIN.len()], &MAIN[..]);
    }

    #[tokio::test]
    async fn migration_v13_folds_categories_into_one_per_kind() {
        let dir = tempfile::tempdir().unwrap();
        let db = open_through(dir.path(), 12).await.unwrap();
        sqlx::raw_sql(
            r#"
            INSERT INTO schemas (id, name, accepted_extensions, pipeline_template)
                VALUES ('manga', 'Manga', '["cbz"]', 'comic');
            INSERT INTO categories (id, name, schema_slug, folder_name, view_config) VALUES
                (1, 'Galgame', 'novel', 'books', '{"sort":{"by":"created","desc":true},"open_app":"Reeden"}'),
                (2, 'Comic', 'Novel', 'more', '{"open_app":"TextEdit"}'),
                (3, 'Manga', 'manga', 'manga', NULL);
            INSERT INTO files (id, path, display_name, category_id) VALUES
                (10, 'books/a.txt', 'A', 1),
                (11, 'more/b.txt', 'B', 2),
                (12, 'manga/c.cbz', 'C', 3),
                (13, 'd.txt', 'D', NULL);
            INSERT INTO metadata (file_id, key, value, data_type) VALUES (12, 'rating', '5', 'number');
            INSERT INTO prompts (name, content, is_default, step, schema_slug)
                VALUES ('Manga names', 'rules', 1, 'filename', 'manga');
            "#,
        )
        .execute(&db)
        .await
        .unwrap();
        db.close().await;

        let db = open(dir.path()).await.unwrap();
        assert_ledger(&db, 18).await;
        let categories: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
            "SELECT id, name, schema_slug, view_config FROM categories ORDER BY schema_slug",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(categories.len(), 3, "{categories:?}");
        assert_eq!(
            categories[0],
            (3, "Manga".into(), "comic".into(), None),
            "a custom schema's category folds into its template's kind"
        );
        // The seeded galgame category steps around the name a surviving
        // category holds; a merged category's name is free again.
        assert_eq!(
            (categories[1].1.as_str(), categories[1].2.as_str()),
            ("Galgame (galgame)", "galgame")
        );
        assert_eq!(
            categories[2],
            (
                1,
                "Galgame".into(),
                "novel".into(),
                Some(r#"{"sort":{"by":"created","desc":true}}"#.into())
            )
        );
        let files: Vec<(i64, String, Option<i64>)> =
            sqlx::query_as("SELECT id, path, category_id FROM files ORDER BY id")
                .fetch_all(&db)
                .await
                .unwrap();
        assert_eq!(
            files,
            [
                (10, "books/a.txt".into(), Some(1)),
                (11, "more/b.txt".into(), Some(1)),
                (12, "manga/c.cbz".into(), Some(3)),
                (13, "d.txt".into(), None),
            ]
        );
        let rating: String =
            sqlx::query_scalar("SELECT value FROM metadata WHERE file_id = 12 AND key = 'rating'")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(rating, "5");
        let moved: (String, bool) = sqlx::query_as(
            "SELECT schema_slug, is_default FROM prompts WHERE name = 'Manga names'",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(moved, ("comic".into(), false));
        let active: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM prompts WHERE schema_slug = 'comic' AND step = 'filename' AND is_default = 1",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(active, 1);
        let duplicate =
            sqlx::query("INSERT INTO categories (name, schema_slug) VALUES ('X', 'novel')")
                .execute(&db)
                .await;
        assert!(duplicate.is_err(), "one category per kind");
        db.close().await;
    }

    #[tokio::test]
    async fn migration_v15_keys_legacy_prompts_by_category_and_drops_their_old_columns() {
        let dir = tempfile::tempdir().unwrap();
        let db = open_through(dir.path(), 14).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO prompts (name, content, category, is_default, mime_group, step, schema_slug) VALUES
                ('Old archive names', 'rules', 'archive_filename', 1, 'archive', 'filename', NULL),
                ('Old text names', 'rules', 'filename', 0, 'text', 'filename', NULL);",
        )
        .execute(&db)
        .await
        .unwrap();
        db.close().await;

        let db = open(dir.path()).await.unwrap();
        assert_ledger(&db, 18).await;
        let legacy: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT name, schema_slug, is_default FROM prompts WHERE name LIKE 'Old %' ORDER BY name",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(
            legacy,
            [
                ("Old archive names".into(), "comic".into(), false),
                ("Old text names".into(), "novel".into(), false),
            ]
        );
        let unslugged: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM prompts WHERE schema_slug IS NULL")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(unslugged, 0);
        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('prompts')")
                .fetch_all(&db)
                .await
                .unwrap();
        assert!(
            !columns.iter().any(|c| c == "mime_group" || c == "category"),
            "{columns:?}"
        );
        db.close().await;
    }

    #[tokio::test]
    async fn migration_v12_supports_builtin_overrides_and_rejects_auto() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).await.unwrap();
        sqlx::query(
            "INSERT INTO reader_rule_overrides (rule_id, name, mode, chapter, volume)
             VALUES ('common', 'My Chinese', 'regex', '^第.+章', '^第.+卷')",
        )
        .execute(&db)
        .await
        .unwrap();

        let err = sqlx::query(
            "INSERT INTO reader_rule_overrides (rule_id, name, mode, chapter, volume)
             VALUES ('auto', 'Auto', 'regex', '^Chapter', NULL)",
        )
        .execute(&db)
        .await
        .unwrap_err();
        assert!(err.to_string().contains("CHECK constraint"), "{err}");

        let rules_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reader_rules WHERE kind='builtin'")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(rules_count, 7);
        let prefs_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reader_preferences")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(prefs_count, 1);
        let books_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reader_books")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(books_count, 0);
        db.close().await;
    }

    #[tokio::test]
    async fn deleting_file_cascades_to_upload_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let db = open(dir.path()).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO files(id, path, display_name) VALUES (1, 'a.zip', 'A');
             INSERT INTO remote_upload_checkpoints(
                 file_id, source_size, source_mtime, is_split, slice_size, part_size,
                 current_part_index, current_object_name, current_temp_file,
                 current_ciphertext_size, current_block_list_json
             ) VALUES (1, 100, 123, 0, 4194304, 3221225472, 0, 'obj', 'tmp.bbx', 135, '[\"abc\"]');
             DELETE FROM files WHERE id = 1;",
        )
        .execute(&db)
        .await
        .unwrap();
        let remaining: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM remote_upload_checkpoints")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(remaining, 0);
        db.close().await;
    }

    #[tokio::test]
    async fn migration_v16_persists_duplicate_dismissals_and_cascades() {
        let dir = tempfile::tempdir().unwrap();
        let old = open_through(dir.path(), 15).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO files(id, path, display_name) VALUES
                (1, 'a.cbz', 'A'),
                (2, 'b.cbz', 'B'),
                (3, 'c.cbz', 'C');",
        )
        .execute(&old)
        .await
        .unwrap();
        old.close().await;

        let db = open(dir.path()).await.unwrap();
        assert_ledger(&db, 18).await;

        let reversed =
            sqlx::query("INSERT INTO duplicate_dismissals(file_a, file_b) VALUES (2, 1)")
                .execute(&db)
                .await
                .unwrap_err();
        assert!(
            reversed.to_string().contains("CHECK constraint"),
            "{reversed}"
        );

        let same = sqlx::query("INSERT INTO duplicate_dismissals(file_a, file_b) VALUES (1, 1)")
            .execute(&db)
            .await
            .unwrap_err();
        assert!(same.to_string().contains("CHECK constraint"), "{same}");

        sqlx::query("INSERT INTO duplicate_dismissals(file_a, file_b) VALUES (1, 2), (2, 3)")
            .execute(&db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM files WHERE id = 2")
            .execute(&db)
            .await
            .unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM duplicate_dismissals")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
        db.close().await;
    }

    #[tokio::test]
    async fn migration_v17_creates_fingerprint_caches_and_triggers_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let old = open_through(dir.path(), 16).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO files(id, path, display_name) VALUES (1, 'a.cbz', 'A'), (2, 'b.cbz', 'B');
             INSERT INTO covers(file_id, data, mime_type) VALUES (1, X'0102', 'image/jpeg');",
        )
        .execute(&old)
        .await
        .unwrap();
        old.close().await;

        let db = open(dir.path()).await.unwrap();
        assert_ledger(&db, 18).await;

        let insert_fp = "INSERT INTO cover_fingerprints (file_id, version, cover_sha256, dhash_h, dhash_v, aspect_milli, color_sig, is_low_contrast, is_grayscale)
                         VALUES (1, 1, 'abc', 10, 20, 750, X'000102', 0, 0)";
        sqlx::query(insert_fp).execute(&db).await.unwrap();

        // Trigger 1: INSERT OR REPLACE INTO covers clears cover_fingerprints for file_id.
        sqlx::query("INSERT OR REPLACE INTO covers (file_id, data, mime_type) VALUES (1, X'0304', 'image/jpeg')")
            .execute(&db)
            .await
            .unwrap();
        let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cover_fingerprints WHERE file_id = 1")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(cnt, 0);

        // Trigger 2: UPDATE covers SET data clears cover_fingerprints for file_id.
        sqlx::query(insert_fp).execute(&db).await.unwrap();
        sqlx::query("UPDATE covers SET data = X'0506' WHERE file_id = 1")
            .execute(&db)
            .await
            .unwrap();
        let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cover_fingerprints WHERE file_id = 1")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(cnt, 0);

        // Trigger 3: DELETE FROM covers clears cover_fingerprints for file_id.
        sqlx::query(insert_fp).execute(&db).await.unwrap();
        sqlx::query("DELETE FROM covers WHERE file_id = 1")
            .execute(&db)
            .await
            .unwrap();
        let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cover_fingerprints WHERE file_id = 1")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(cnt, 0);

        // Deleting a file cascades to both cover_fingerprints and file_fingerprints.
        sqlx::query(insert_fp).execute(&db).await.unwrap();
        sqlx::query(
            "INSERT INTO file_fingerprints (file_id, version, file_size, mtime_secs, plaintext_sha256)
             VALUES (1, 1, 1234, 5678, 'deadbeef')",
        )
        .execute(&db)
        .await
        .unwrap();
        sqlx::query("DELETE FROM files WHERE id = 1")
            .execute(&db)
            .await
            .unwrap();
        let cover_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cover_fingerprints")
            .fetch_one(&db)
            .await
            .unwrap();
        let file_left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM file_fingerprints")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(cover_left, 0);
        assert_eq!(file_left, 0);
        db.close().await;
    }

    #[tokio::test]
    async fn migration_v18_adds_mtime_nanos_to_file_fingerprints() {
        let dir = tempfile::tempdir().unwrap();
        let old = open_through(dir.path(), 17).await.unwrap();
        sqlx::raw_sql(
            "INSERT INTO files(id, path, display_name) VALUES (1, 'a.cbz', 'A'), (2, 'b.cbz', 'B');
             INSERT INTO file_fingerprints (file_id, version, file_size, mtime_secs, plaintext_sha256)
                 VALUES (1, 1, 100, 1700000000, 'abc');",
        )
        .execute(&old)
        .await
        .unwrap();
        old.close().await;

        let db = open(dir.path()).await.unwrap();
        assert_ledger(&db, 18).await;

        let existing_nanos: i64 =
            sqlx::query_scalar("SELECT mtime_nanos FROM file_fingerprints WHERE file_id = 1")
                .fetch_one(&db)
                .await
                .unwrap();
        assert_eq!(existing_nanos, 0);

        sqlx::query(
            "INSERT INTO file_fingerprints (file_id, version, file_size, mtime_secs, mtime_nanos, plaintext_sha256)
             VALUES (2, 2, 200, 1700000000, 123456789, 'def')",
        )
        .execute(&db)
        .await
        .unwrap();
        let inserted: (i64, i64) = sqlx::query_as(
            "SELECT mtime_secs, mtime_nanos FROM file_fingerprints WHERE file_id = 2",
        )
        .fetch_one(&db)
        .await
        .unwrap();
        assert_eq!(inserted, (1_700_000_000, 123_456_789));
        db.close().await;
    }
}
