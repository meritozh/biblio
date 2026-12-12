use super::*;
use crate::Library;
use crate::commands::{
    author::author_create,
    category::category_for_slug,
    file::{
        create_replace::file_create, delete_move::file_delete, search_lucky_status::file_replace,
    },
    metadata::metadata_set,
    settings::settings_set,
};
use std::path::Path;

async fn setup_library() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir, Library) {
    let profile = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let lib = Library::open(profile.path().to_owned(), |_, _| {})
        .await
        .unwrap();
    settings_set(
        lib.clone(),
        "storage_path".into(),
        storage.path().to_string_lossy().into_owned(),
    )
    .await
    .unwrap();
    (profile, storage, sources, lib)
}

async fn create_local_file(
    lib: &Library,
    sources: &Path,
    src_name: &str,
    bytes: &[u8],
    display_name: &str,
    category_id: Option<i64>,
    author_ids: Vec<i64>,
    progress: Option<&str>,
) -> i64 {
    let src = sources.join(src_name);
    if let Some(parent) = src.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&src, bytes).unwrap();
    file_create(
        lib.clone(),
        src.to_string_lossy().into_owned(),
        display_name.to_owned(),
        category_id,
        None,
        if author_ids.is_empty() {
            None
        } else {
            Some(author_ids)
        },
        None,
        progress.map(str::to_owned),
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap()
    .id
}

#[tokio::test]
async fn isolates_categories_including_null_and_matches_two_char_and_nfd_cjk() {
    let (_p, _s, sources, lib) = setup_library().await;
    let novel = category_for_slug(lib.clone(), "novel".into()).await.unwrap();
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let galgame = category_for_slug(lib.clone(), "galgame".into())
        .await
        .unwrap();

    // Same 2-char CJK title in different categories must not mix, while NFD vs NFC in same category matches.
    let n1 = create_local_file(
        &lib,
        sources.path(),
        "n1.txt",
        b"novel-1",
        "三体",
        Some(novel.id),
        vec![],
        None,
    )
    .await;
    let c1 = create_local_file(
        &lib,
        sources.path(),
        "c1.cbz",
        b"comic-1",
        "三体",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    let g1 = create_local_file(
        &lib,
        sources.path(),
        "g1.zip",
        b"gal-1",
        "三体",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    sqlx::query("INSERT INTO files (path, display_name, category_id) VALUES ('legacy/st.txt', '三体', NULL)")
        .execute(&lib.pool)
        .await
        .unwrap();

    let scan_cross = file_duplicate_groups(lib.clone(), None).await.unwrap();
    assert!(
        scan_cross.groups.is_empty(),
        "cross-category/NULL titles should not group: {:?}",
        scan_cross.groups
    );

    // Add another NFD-composed comic title in comic category -> pairs with c1 only, while two-char CJK also works.
    let n2 = create_local_file(
        &lib,
        sources.path(),
        "n2.txt",
        b"novel-2",
        "三体",
        Some(novel.id),
        vec![],
        None,
    )
    .await;
    let d1 = create_local_file(
        &lib,
        sources.path(),
        "d1.cbz",
        b"dakuten-a",
        "フ\u{3099}ラント\u{3099}",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    let d2 = create_local_file(
        &lib,
        sources.path(),
        "d2.cbz",
        b"dakuten-b",
        "ブランド",
        Some(comic.id),
        vec![],
        None,
    )
    .await;

    let _ = (c1, g1);
    let scan = file_duplicate_groups(lib.clone(), None).await.unwrap();
    assert_eq!(scan.groups.len(), 2);
    assert!(scan.groups.iter().any(|g| {
        g.tier == DuplicateTier::LikelySameWork
            && g.files.iter().map(|f| f.file.id).collect::<Vec<_>>() == vec![n1, n2]
    }));
    assert!(scan.groups.iter().any(|g| {
        g.tier == DuplicateTier::LikelySameWork
            && g.files.iter().map(|f| f.file.id).collect::<Vec<_>>() == vec![d1, d2]
    }));
}

#[tokio::test]
async fn distinguishes_editions_vs_series_installments_and_progress() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let novel = category_for_slug(lib.clone(), "novel".into()).await.unwrap();
    let galgame = category_for_slug(lib.clone(), "galgame".into())
        .await
        .unwrap();
    let artist = author_create(lib.clone(), "Artist A".into()).await.unwrap();

    // Series installments that must NEVER group.
    for (i, name) in [
        "Alpha Part 1",
        "Alpha Part 2",
        "Beta Vol.1 Ch.3",
        "Beta Vol.2 Ch.3",
        "Beta Vol.1 Ch.3.5",
        "Gamma 第01話",
        "Gamma 総集編",
    ]
    .iter()
    .enumerate()
    {
        create_local_file(
            &lib,
            sources.path(),
            &format!("series_{i}.cbz"),
            format!("series-{i}").as_bytes(),
            name,
            Some(comic.id),
            vec![artist.id],
            None,
        )
        .await;
    }

    // Disjoint novel chapters must NEVER group.
    create_local_file(
        &lib,
        sources.path(),
        "dis1.txt",
        b"disjoint-1",
        "Disjoint Saga 1-100章",
        Some(novel.id),
        vec![],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "dis2.txt",
        b"disjoint-2",
        "Disjoint Saga 101-200章",
        Some(novel.id),
        vec![],
        None,
    )
    .await;

    // Galgame FD / After Story excluded, while [体験版] and Remake classify as DifferentEditions.
    let g_base = create_local_file(
        &lib,
        sources.path(),
        "g_base.zip",
        b"g-base",
        "Moon Story",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    let g_trial = create_local_file(
        &lib,
        sources.path(),
        "g_trial.zip",
        b"g-trial",
        "Moon Story [体験版]",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    let g_remake = create_local_file(
        &lib,
        sources.path(),
        "g_remake.zip",
        b"g-remake",
        "Moon Story Remake",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "g_fd.zip",
        b"g-fd",
        "Moon Story FD",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "g_after.zip",
        b"g-after",
        "Moon Story After Story",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;

    // Comic different editions.
    let c_dl = create_local_file(
        &lib,
        sources.path(),
        "c_dl.cbz",
        b"c-dl",
        "Bravo [DL版]",
        Some(comic.id),
        vec![artist.id],
        None,
    )
    .await;
    let c_tank = create_local_file(
        &lib,
        sources.path(),
        "c_tank.cbz",
        b"c-tank",
        "Bravo [单行本]",
        Some(comic.id),
        vec![artist.id],
        None,
    )
    .await;

    // Novel cumulative progress.
    let n_p1 = create_local_file(
        &lib,
        sources.path(),
        "n_p1.txt",
        b"n-p1",
        "Cumulative Novel",
        Some(novel.id),
        vec![],
        Some("1-244章"),
    )
    .await;
    let n_p2 = create_local_file(
        &lib,
        sources.path(),
        "n_p2.txt",
        b"n-p2",
        "Cumulative Novel",
        Some(novel.id),
        vec![],
        Some("1-300章"),
    )
    .await;

    let scan = file_duplicate_groups(lib.clone(), None).await.unwrap();
    assert_eq!(scan.groups.len(), 3, "unexpected groups: {:?}", scan.groups);
    for g in &scan.groups {
        assert_eq!(g.tier, DuplicateTier::DifferentEditions);
    }

    let moon = scan
        .groups
        .iter()
        .find(|g| g.label == "Moon Story")
        .unwrap();
    let moon_ids: BTreeSet<i64> = moon.files.iter().map(|f| f.file.id).collect();
    assert_eq!(moon_ids, BTreeSet::from([g_base, g_trial, g_remake]));

    let bravo = scan.groups.iter().find(|g| g.label == "Bravo").unwrap();
    let bravo_ids: BTreeSet<i64> = bravo.files.iter().map(|f| f.file.id).collect();
    assert_eq!(bravo_ids, BTreeSet::from([c_dl, c_tank]));

    let cum = scan
        .groups
        .iter()
        .find(|g| g.label == "Cumulative Novel")
        .unwrap();
    let cum_ids: BTreeSet<i64> = cum.files.iter().map(|f| f.file.id).collect();
    assert_eq!(cum_ids, BTreeSet::from([n_p1, n_p2]));
}

#[tokio::test]
async fn secondary_filename_installments_exclude_while_storage_copy_suffix_corroborates() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let anon = author_create(lib.clone(), "佚名".into()).await.unwrap();
    let author_a = author_create(lib.clone(), "Author One".into())
        .await
        .unwrap();
    let author_b = author_create(lib.clone(), "Author Two".into())
        .await
        .unwrap();

    // Same cleaned display_name, conflicting explicit volumes in original filenames -> excluded!
    create_local_file(
        &lib,
        sources.path(),
        "Hero Vol.1.cbz",
        b"hero-v1",
        "Hero",
        Some(comic.id),
        vec![anon.id],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "Hero Vol.2.cbz",
        b"hero-v2",
        "Hero",
        Some(comic.id),
        vec![anon.id],
        None,
    )
    .await;

    // Storage copy suffix `(1)` with same credible author -> matches as LikelySameWork (not NeedsReview)
    // and secondary filename `(1)` does NOT trigger installment conflict.
    let copy_a = create_local_file(
        &lib,
        sources.path(),
        "CopyWork.cbz",
        b"copy-work-v1",
        "CopyWork",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;
    let copy_b = create_local_file(
        &lib,
        sources.path(),
        "CopyWork (1).cbz",
        b"copy-work-v2",
        "CopyWork (1)",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;

    // Generic title with different credible authors -> NeedsReview; 佚名 ignored as non-credible.
    let g_a = create_local_file(
        &lib,
        sources.path(),
        "gen_a.cbz",
        b"generic-a",
        "Memories",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;
    let g_b = create_local_file(
        &lib,
        sources.path(),
        "gen_b.cbz",
        b"generic-b",
        "Memories",
        Some(comic.id),
        vec![author_b.id],
        None,
    )
    .await;

    // Matching display-title installment where only one original filename carries it
    // (e.g. `Series Vol.1.cbz` vs `download.cbz`) must NOT be treated as a conflict.
    let sv_named = create_local_file(
        &lib,
        sources.path(),
        "Series Vol.1.cbz",
        b"series-vol-1-named",
        "Series Vol.1",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;
    let sv_generic = create_local_file(
        &lib,
        sources.path(),
        "download.cbz",
        b"series-vol-1-download",
        "Series Vol.1",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;

    // Bare-number display title where one filename restates the explicit unit must also match.
    let sb_named = create_local_file(
        &lib,
        sources.path(),
        "BareSeries Vol.1.cbz",
        b"bare-series-named",
        "BareSeries 1",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;
    let sb_generic = create_local_file(
        &lib,
        sources.path(),
        "archive.cbz",
        b"bare-series-generic",
        "BareSeries 1",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;

    // Conflicting chapter markers inside original filenames with identical display_name must still exclude.
    create_local_file(
        &lib,
        sources.path(),
        "SplitArc Vol.1 Ch.1.cbz",
        b"split-arc-ch1",
        "SplitArc Vol.1",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "SplitArc Vol.1 Ch.2.cbz",
        b"split-arc-ch2",
        "SplitArc Vol.1",
        Some(comic.id),
        vec![author_a.id],
        None,
    )
    .await;

    let scan = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan.groups.len(), 4, "unexpected: {:?}", scan.groups);

    let series_group = scan
        .groups
        .iter()
        .find(|g| g.label.starts_with("Series"))
        .unwrap();
    assert_eq!(series_group.tier, DuplicateTier::LikelySameWork);
    assert_eq!(
        series_group
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([sv_named, sv_generic])
    );

    let bare_group = scan
        .groups
        .iter()
        .find(|g| g.label.starts_with("BareSeries"))
        .unwrap();
    assert_eq!(bare_group.tier, DuplicateTier::LikelySameWork);
    assert_eq!(
        bare_group
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([sb_named, sb_generic])
    );

    let copy_group = scan
        .groups
        .iter()
        .find(|g| g.label == "CopyWork")
        .unwrap();
    assert_eq!(copy_group.tier, DuplicateTier::LikelySameWork);
    assert_eq!(
        copy_group.files.iter().map(|f| f.file.id).collect::<BTreeSet<_>>(),
        BTreeSet::from([copy_a, copy_b])
    );

    let mem_group = scan
        .groups
        .iter()
        .find(|g| g.label == "Memories")
        .unwrap();
    assert_eq!(mem_group.tier, DuplicateTier::NeedsReview);
    assert!(mem_group.reasons.iter().any(|r| r == "Different authors"));
    assert_eq!(
        mem_group.files.iter().map(|f| f.file.id).collect::<BTreeSet<_>>(),
        BTreeSet::from([g_a, g_b])
    );
}

#[tokio::test]
async fn persistent_pair_dismissals_avoid_transitive_regrouping_and_reset_on_replace_or_delete() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();

    let a = create_local_file(
        &lib,
        sources.path(),
        "a.cbz",
        b"bytes-a",
        "Trio",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    let b = create_local_file(
        &lib,
        sources.path(),
        "b.cbz",
        b"bytes-b",
        "Trio",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    let c = create_local_file(
        &lib,
        sources.path(),
        "c.cbz",
        b"bytes-c",
        "Trio",
        Some(comic.id),
        vec![],
        None,
    )
    .await;

    // 1. Initial 3-clique {A, B, C}.
    let scan1 = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan1.groups.len(), 1);
    assert_eq!(scan1.groups[0].pairs.len(), 3);
    assert_eq!(scan1.groups[0].anchor_file_id, None);

    // 2. Partial dismissal of AB only -> AC and BC survive with anchor C (zero transitive AB pair!).
    let pair_ab = DuplicatePair {
        file_a: a,
        file_b: b,
    }
    .canonical()
    .unwrap();
    file_duplicate_dismiss(lib.clone(), vec![pair_ab])
        .await
        .unwrap();

    let scan_partial = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan_partial.groups.len(), 1);
    assert_eq!(scan_partial.groups[0].anchor_file_id, Some(c));
    assert_eq!(scan_partial.groups[0].pairs.len(), 2);
    assert!(!scan_partial.groups[0].pairs.contains(&pair_ab));

    // Undismiss restores the 3-clique.
    file_duplicate_undismiss(lib.clone(), vec![pair_ab])
        .await
        .unwrap();
    let scan_restored = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan_restored.groups[0].pairs.len(), 3);

    // 3. Dismiss all 3 pairs of {A, B, C}, then add D -> anchored group D with [AD, BD, CD].
    file_duplicate_dismiss(lib.clone(), scan_restored.groups[0].pairs.clone())
        .await
        .unwrap();
    let d = create_local_file(
        &lib,
        sources.path(),
        "d.cbz",
        b"bytes-d",
        "Trio",
        Some(comic.id),
        vec![],
        None,
    )
    .await;

    let scan_with_d = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan_with_d.groups.len(), 1);
    assert_eq!(scan_with_d.groups[0].anchor_file_id, Some(d));
    assert_eq!(scan_with_d.groups[0].pairs.len(), 3);
    assert_eq!(scan_with_d.dismissed_pair_count, 3);

    // 4. Deleting D cascades its records if any, and leaves dismissed {A, B, C} hidden.
    file_delete(lib.clone(), d).await.unwrap();
    let scan_after_del = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert!(scan_after_del.groups.is_empty());

    // 5. Replacing A creates a fresh file ID A', naturally triggering reassessment against B & C.
    let new_src = sources.path().join("a_replaced.cbz");
    std::fs::write(&new_src, b"bytes-a-new").unwrap();
    let replaced = file_replace(
        lib.clone(),
        a,
        new_src.to_string_lossy().into_owned(),
        "Trio".into(),
        Some(comic.id),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    assert_ne!(replaced.id, a);

    let scan_replaced = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan_replaced.groups.len(), 1);
    assert_eq!(scan_replaced.groups[0].anchor_file_id, Some(replaced.id));
    assert_eq!(scan_replaced.groups[0].pairs.len(), 2);
}

#[tokio::test]
async fn detects_identical_bytes_remote_approximate_size_missing_disk_and_vndb_id() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let galgame = category_for_slug(lib.clone(), "galgame".into())
        .await
        .unwrap();

    // 1. Byte-identical local files even with completely different display names -> IdenticalFiles.
    let id1 = create_local_file(
        &lib,
        sources.path(),
        "dup1.cbz",
        b"SAME-RAW-BYTES-CONTENT",
        "Title One",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    let id2 = create_local_file(
        &lib,
        sources.path(),
        "dup2.cbz",
        b"SAME-RAW-BYTES-CONTENT",
        "Completely Different Name",
        Some(comic.id),
        vec![],
        None,
    )
    .await;

    // 2. Remote bbx1 vs missing local file with same display name:
    //    never downloads remote, ignores remote_md5, marks size_approximate on bbx1 and is_missing_on_disk on missing local.
    let loc_missing = create_local_file(
        &lib,
        sources.path(),
        "missing.cbz",
        b"TEMP",
        "Cloud Book",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    // Remove underlying local file to simulate missing on disk.
    let rel_path: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ?")
        .bind(loc_missing)
        .fetch_one(&lib.pool)
        .await
        .unwrap();
    let roots = crate::commands::settings::load_path_roots(&lib.pool)
        .await
        .unwrap();
    std::fs::remove_file(crate::path_resolve::to_absolute(
        "local",
        &rel_path,
        &roots.storage_path,
        &roots.app_root,
    ))
    .unwrap();

    let rem_id: i64 = sqlx::query(
        "INSERT INTO files (path, display_name, category_id, storage_kind, remote_provider, remote_container, remote_size, remote_md5, file_status)
         VALUES ('/remote/cloud.bbx', 'Cloud Book', ?, 'remote', 'baidu_netdisk', 'bbx1', 4096, 'deadbeef', 'available')",
    )
    .bind(comic.id)
    .execute(&lib.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    // 3. Cross-language Galgame via persisted vndb_id; spinoff FD must still be excluded!
    let gal_jp = create_local_file(
        &lib,
        sources.path(),
        "gal_jp.zip",
        b"gal-jp",
        "素晴らしき日々",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    let gal_cn = create_local_file(
        &lib,
        sources.path(),
        "gal_cn.zip",
        b"gal-cn",
        "美好的每一天",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    let gal_fd = create_local_file(
        &lib,
        sources.path(),
        "gal_fd.zip",
        b"gal-fd",
        "Subahibi FD",
        Some(galgame.id),
        vec![],
        None,
    )
    .await;
    for fid in [gal_jp, gal_cn, gal_fd] {
        metadata_set(
            lib.clone(),
            fid,
            VNDB_ID_METADATA_KEY.into(),
            "v3144".into(),
            Some("text".into()),
        )
        .await
        .unwrap();
    }

    let scan = file_duplicate_groups(lib.clone(), None).await.unwrap();
    assert_eq!(scan.groups.len(), 3, "groups: {:?}", scan.groups);

    // Groups sorted with IdenticalFiles first.
    assert_eq!(scan.groups[0].tier, DuplicateTier::IdenticalFiles);
    assert_eq!(
        scan.groups[0].files.iter().map(|f| f.file.id).collect::<BTreeSet<_>>(),
        BTreeSet::from([id1, id2])
    );

    let cloud_group = scan
        .groups
        .iter()
        .find(|g| g.label == "Cloud Book")
        .unwrap();
    let missing_item = cloud_group
        .files
        .iter()
        .find(|f| f.file.id == loc_missing)
        .unwrap();
    assert!(missing_item.is_missing_on_disk);
    assert_eq!(missing_item.file_size, None);
    let rem_item = cloud_group
        .files
        .iter()
        .find(|f| f.file.id == rem_id)
        .unwrap();
    assert!(!rem_item.is_missing_on_disk);
    assert!(rem_item.size_approximate);
    assert_eq!(rem_item.file_size, Some(4096));

    let vndb_group = scan
        .groups
        .iter()
        .find(|g| g.reasons.iter().any(|r| r.contains("v3144")))
        .unwrap();
    assert_eq!(vndb_group.tier, DuplicateTier::DifferentEditions);
    assert_eq!(
        vndb_group.files.iter().map(|f| f.file.id).collect::<BTreeSet<_>>(),
        BTreeSet::from([gal_jp, gal_cn])
    );
}
