use super::*;
use crate::Library;
use crate::commands::{
    author::author_create,
    category::category_for_slug,
    file::{
        create_replace::{FileCreateParams, file_create},
        delete_move::file_delete,
        search_lucky_status::file_replace,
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
        FileCreateParams {
            path: src.to_string_lossy().into_owned(),
            display_name: display_name.to_owned(),
            category_id,
            author_ids: (!author_ids.is_empty()).then_some(author_ids),
            progress: progress.map(str::to_owned),
            ..Default::default()
        },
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

fn make_test_cover_jpeg(seed: u8, with_banner: bool) -> Vec<u8> {
    use image::{Rgb, RgbImage};
    let (w, h) = (120u32, 160u32);
    let mut img = RgbImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let fy = y as f32 / h as f32;
            let (mut r, mut g, mut b) = match seed % 4 {
                0 => (
                    (230.0 * (1.0 - fx) + 20.0) as u8,
                    (210.0 * fy + 30.0) as u8,
                    (180.0 * (fx * 3.14).sin().abs()) as u8,
                ),
                1 => (
                    (40.0 + 190.0 * fx * fy) as u8,
                    (235.0 * (1.0 - fy)) as u8,
                    (220.0 * (1.0 - fx)) as u8,
                ),
                2 => (
                    (220.0 * (fx * 6.0).cos().abs()) as u8,
                    (40.0 + 180.0 * (1.0 - fx)) as u8,
                    (240.0 * fy) as u8,
                ),
                _ => (
                    (30.0 + 200.0 * (fy * 5.0).sin().abs()) as u8,
                    (220.0 * fx) as u8,
                    (230.0 * (1.0 - fy)) as u8,
                ),
            };
            let cx = ((seed as f32 * 0.23) % 0.6) + 0.2;
            let cy = ((seed as f32 * 0.37) % 0.6) + 0.2;
            let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            if dist < 0.22 {
                r = 250u8.saturating_sub(r / 3);
                g = 240u8.saturating_sub(g / 2);
                b = 30;
            }
            if ((x + u32::from(seed) * 13) / 24 + (y + u32::from(seed) * 7) / 24) % 2 == 0 {
                r = r.saturating_add(18);
            } else {
                b = b.saturating_add(20);
            }
            if with_banner && y > (h * 4 / 5) && y < (h * 9 / 10) && x > (w / 5) && x < (w * 4 / 5) {
                r = 250;
                g = 250;
                b = 250;
            }
            img.put_pixel(x, y, Rgb([r, g, b]));
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85);
    img.write_with_encoder(enc).unwrap();
    out.into_inner()
}

async fn insert_remote_comic(
    lib: &Library,
    cat_id: i64,
    author_id: i64,
    remote_key: &str,
    display_name: &str,
    progress: Option<&str>,
    remote_size: i64,
    cover_bytes: Option<Vec<u8>>,
) -> i64 {
    let id = sqlx::query(
        "INSERT INTO files (
             path, display_name, category_id, progress, storage_kind, remote_provider,
             remote_container, remote_size, remote_md5, file_status
         ) VALUES (?, ?, ?, ?, 'remote', 'baidu_netdisk', 'bbx1', ?, ?, 'available')",
    )
    .bind(remote_key)
    .bind(display_name)
    .bind(cat_id)
    .bind(progress)
    .bind(remote_size)
    .bind(format!("md5-{remote_key}"))
    .execute(&lib.pool)
    .await
    .unwrap()
    .last_insert_rowid();

    sqlx::query("INSERT INTO file_authors (file_id, author_id) VALUES (?, ?)")
        .bind(id)
        .bind(author_id)
        .execute(&lib.pool)
        .await
        .unwrap();

    if let Some(bytes) = cover_bytes {
        crate::commands::cover::cover_set(lib.clone(), id, bytes, None)
            .await
            .unwrap();
    }
    id
}

#[tokio::test]
async fn comic_same_title_different_covers_and_round_progress_do_not_false_positive() {
    let (_p, _s, _sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let artist = author_create(lib.clone(), "干し雪茶 (雪星こころ、星茶)".into())
        .await
        .unwrap();

    let mb = 1024 * 1024i64;
    insert_remote_comic(
        &lib,
        comic.id,
        artist.id,
        "biblio/182ed9d9",
        "アドマイヤベガ",
        None,
        88_700_000,
        Some(make_test_cover_jpeg(0, false)),
    )
    .await;
    insert_remote_comic(
        &lib,
        comic.id,
        artist.id,
        "biblio/38f39442",
        "アドマイヤベガ",
        None,
        33 * mb,
        Some(make_test_cover_jpeg(1, false)),
    )
    .await;
    insert_remote_comic(
        &lib,
        comic.id,
        artist.id,
        "biblio/a8df7af5",
        "アドマイヤベガ",
        Some("第4R"),
        46 * mb,
        Some(make_test_cover_jpeg(2, false)),
    )
    .await;
    insert_remote_comic(
        &lib,
        comic.id,
        artist.id,
        "biblio/e499e132",
        "アドマイヤベガ",
        Some("null"),
        23 * mb,
        Some(make_test_cover_jpeg(3, false)),
    )
    .await;

    let scan = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert!(
        scan.groups.is_empty(),
        "distinct doujinshi with different covers/round progress must not group: {:?}",
        scan.groups
    );
}

#[tokio::test]
async fn comic_complete_progress_distinguishes_different_covers_and_matches_same_cover() {
    let (_p, _s, _sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let artist = author_create(lib.clone(), "BlueBrand (藤丸)".into())
        .await
        .unwrap();

    // Case 1: without covers, "null" vs "完結" downgrades to NeedsReview with progress reason.
    let f1 = insert_remote_comic(
        &lib,
        comic.id,
        artist.id,
        "biblio/11323329",
        "8月の灯",
        Some("null"),
        21_600_000,
        None,
    )
    .await;
    let f2 = insert_remote_comic(
        &lib,
        comic.id,
        artist.id,
        "biblio/62752087",
        "8月の灯",
        Some("完結"),
        26_300_000,
        None,
    )
    .await;

    let scan_no_covers = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan_no_covers.groups.len(), 1);
    assert_eq!(scan_no_covers.groups[0].tier, DuplicateTier::NeedsReview);
    assert!(
        scan_no_covers.groups[0]
            .reasons
            .iter()
            .any(|r| r.contains("Different progress (完結)")),
        "reasons: {:?}",
        scan_no_covers.groups[0].reasons
    );

    // Case 2: with distinct covers, excluded (0 groups).
    crate::commands::cover::cover_set(lib.clone(), f1, make_test_cover_jpeg(0, false), None)
        .await
        .unwrap();
    crate::commands::cover::cover_set(lib.clone(), f2, make_test_cover_jpeg(2, false), None)
        .await
        .unwrap();
    let scan_diff_covers = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert!(
        scan_diff_covers.groups.is_empty(),
        "different covers must exclude complete-vs-null pair: {:?}",
        scan_diff_covers.groups
    );

    // Case 3: with matching covers -> DifferentEditions + Matching cover + progress.
    crate::commands::cover::cover_set(lib.clone(), f2, make_test_cover_jpeg(0, true), None)
        .await
        .unwrap();
    let scan_same_covers = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan_same_covers.groups.len(), 1);
    assert_eq!(
        scan_same_covers.groups[0].tier,
        DuplicateTier::DifferentEditions
    );
    assert!(
        scan_same_covers.groups[0]
            .reasons
            .iter()
            .any(|r| r == "Matching cover" || r == "Similar cover"),
        "reasons: {:?}",
        scan_same_covers.groups[0].reasons
    );
    assert!(
        scan_same_covers.groups[0]
            .reasons
            .iter()
            .any(|r| r.contains("Different progress (完結)"))
    );
}

#[tokio::test]
async fn cross_language_cover_matching_finds_translations_and_respects_installments() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let gotouge = author_create(lib.clone(), "吾峠呼世晴".into()).await.unwrap();

    // Cross-language title pair sharing cover & author -> DifferentEditions.
    let jp = create_local_file(
        &lib,
        sources.path(),
        "kny_jp.cbz",
        b"kny-jp",
        "鬼滅の刃",
        Some(comic.id),
        vec![gotouge.id],
        None,
    )
    .await;
    let cn = create_local_file(
        &lib,
        sources.path(),
        "kny_cn.cbz",
        b"kny-cn",
        "鬼灭之刃",
        Some(comic.id),
        vec![gotouge.id],
        None,
    )
    .await;
    crate::commands::cover::cover_set(lib.clone(), jp, make_test_cover_jpeg(0, false), None)
        .await
        .unwrap();
    crate::commands::cover::cover_set(lib.clone(), cn, make_test_cover_jpeg(0, true), None)
        .await
        .unwrap();

    // Conflicting volumes sharing a cover must still be excluded.
    let v1 = create_local_file(
        &lib,
        sources.path(),
        "kny_v1.cbz",
        b"kny-v1",
        "鬼滅の刃 Vol.1",
        Some(comic.id),
        vec![gotouge.id],
        None,
    )
    .await;
    let v2 = create_local_file(
        &lib,
        sources.path(),
        "kny_v2.cbz",
        b"kny-v2",
        "鬼滅の刃 Vol.2",
        Some(comic.id),
        vec![gotouge.id],
        None,
    )
    .await;
    let vol_cover = make_test_cover_jpeg(1, false);
    crate::commands::cover::cover_set(lib.clone(), v1, vol_cover.clone(), None)
        .await
        .unwrap();
    crate::commands::cover::cover_set(lib.clone(), v2, vol_cover, None)
        .await
        .unwrap();

    // Boilerplate cover reused across 4 unrelated titles -> suppressed.
    let boilerplate = make_test_cover_jpeg(3, false);
    for (idx, name) in ["Unrelated A", "Unrelated B", "Unrelated C", "Unrelated D"]
        .into_iter()
        .enumerate()
    {
        let fid = create_local_file(
            &lib,
            sources.path(),
            &format!("bp_{idx}.cbz"),
            format!("bp-{idx}").as_bytes(),
            name,
            Some(comic.id),
            vec![gotouge.id],
            None,
        )
        .await;
        crate::commands::cover::cover_set(lib.clone(), fid, boilerplate.clone(), None)
            .await
            .unwrap();
    }

    let scan = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan.groups.len(), 1, "unexpected groups: {:?}", scan.groups);
    assert_eq!(scan.groups[0].tier, DuplicateTier::DifferentEditions);
    assert_eq!(
        scan.groups[0]
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([jp, cn])
    );
    assert!(
        scan.groups[0]
            .reasons
            .iter()
            .any(|r| r == "Matching cover")
    );
}

#[tokio::test]
async fn fuzzy_title_matching_requires_corroboration_and_rejects_digit_differences() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let author = author_create(lib.clone(), "Magica Circle".into()).await.unwrap();

    // Fuzzy pair with same author -> matches.
    let f1 = create_local_file(
        &lib,
        sources.path(),
        "madoka1.cbz",
        b"madoka-1",
        "魔法少女まどか☆マギカ",
        Some(comic.id),
        vec![author.id],
        None,
    )
    .await;
    let f2 = create_local_file(
        &lib,
        sources.path(),
        "madoka2.cbz",
        b"madoka-2",
        "魔法少女まどかマギカ",
        Some(comic.id),
        vec![author.id],
        None,
    )
    .await;

    // Fuzzy pair WITHOUT author or cover -> excluded.
    create_local_file(
        &lib,
        sources.path(),
        "uncorr1.cbz",
        b"uncorr-1",
        "Steins;Gate Zero",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "uncorr2.cbz",
        b"uncorr-2",
        "Steins Gate Zero",
        Some(comic.id),
        vec![],
        None,
    )
    .await;

    // Digit differences must be rejected even with same author.
    create_local_file(
        &lib,
        sources.path(),
        "c2023.cbz",
        b"c2023",
        "Comiket 2023 Anthology",
        Some(comic.id),
        vec![author.id],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "c2024.cbz",
        b"c2024",
        "Comiket 2024 Anthology",
        Some(comic.id),
        vec![author.id],
        None,
    )
    .await;

    // Fuzzy comic pair with same author but different covers -> excluded.
    let dc1 = create_local_file(
        &lib,
        sources.path(),
        "dc1.cbz",
        b"dc-1",
        "あずまんが大王★特装",
        Some(comic.id),
        vec![author.id],
        None,
    )
    .await;
    let dc2 = create_local_file(
        &lib,
        sources.path(),
        "dc2.cbz",
        b"dc-2",
        "あずまんが大王特装",
        Some(comic.id),
        vec![author.id],
        None,
    )
    .await;
    crate::commands::cover::cover_set(lib.clone(), dc1, make_test_cover_jpeg(0, false), None)
        .await
        .unwrap();
    crate::commands::cover::cover_set(lib.clone(), dc2, make_test_cover_jpeg(2, false), None)
        .await
        .unwrap();

    let scan = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan.groups.len(), 1, "unexpected groups: {:?}", scan.groups);
    assert_eq!(
        scan.groups[0]
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([f1, f2])
    );
    assert!(scan.groups[0].reasons.iter().any(|r| r == "Similar title"));
}

#[tokio::test]
async fn novel_text_containment_detects_shorter_inside_longer_and_caches_fingerprints() {
    let (_p, _s, sources, lib) = setup_library().await;
    let novel = category_for_slug(lib.clone(), "novel".into()).await.unwrap();
    let writer = author_create(lib.clone(), "Writer San".into()).await.unwrap();

    let mut ch_short = String::from("书名：星辰传说\n作者：Writer San\n================\n\n");
    let mut ch_long = String::new();
    for ch in 1..=140 {
        let line = format!(
            "第{ch}章 天元大陆风云起少年踏剑破苍穹万古星辰照山河九天玄雷震四方\n"
        );
        ch_short.push_str(&line);
        ch_long.push_str(&line);
    }
    for ch in 141..=450 {
        ch_long.push_str(&format!(
            "第{ch}章 续章星海无垠仙路漫漫风云再起大道争锋剑意纵横万里云霄之上\n"
        ));
    }
    let mut unrelated = String::new();
    for ch in 1..=200 {
        unrelated.push_str(&format!(
            "第{ch}章 银河舰队跃迁引擎轰鸣机甲战士穿梭陨石带守望遥远蓝星故土\n"
        ));
    }

    let n_short = create_local_file(
        &lib,
        sources.path(),
        "short_novel.txt",
        ch_short.as_bytes(),
        "星辰传说 1-140章",
        Some(novel.id),
        vec![writer.id],
        None,
    )
    .await;
    let n_long = create_local_file(
        &lib,
        sources.path(),
        "long_novel.txt",
        ch_long.as_bytes(),
        "星海全本珍藏",
        Some(novel.id),
        vec![writer.id],
        None,
    )
    .await;
    let n_unrel = create_local_file(
        &lib,
        sources.path(),
        "other_novel.txt",
        unrelated.as_bytes(),
        "完全无关的星际战舰",
        Some(novel.id),
        vec![writer.id],
        None,
    )
    .await;

    let scan = file_duplicate_groups(lib.clone(), Some(novel.id))
        .await
        .unwrap();
    assert_eq!(scan.groups.len(), 1, "unexpected groups: {:?}", scan.groups);
    assert_eq!(scan.groups[0].tier, DuplicateTier::DifferentEditions);
    assert_eq!(
        scan.groups[0]
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([n_short, n_long])
    );
    assert!(
        scan.groups[0]
            .reasons
            .iter()
            .any(|r| r.contains("Novel text overlap")),
        "reasons: {:?}",
        scan.groups[0].reasons
    );
    assert!(!scan.groups[0].files.iter().any(|f| f.file.id == n_unrel));

    let cached_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM file_fingerprints WHERE text_norm_len IS NOT NULL AND text_shingles IS NOT NULL",
    )
    .fetch_one(&lib.pool)
    .await
    .unwrap();
    assert_eq!(cached_cnt, 3);
}

#[tokio::test]
async fn local_plaintext_sha256_cache_reuses_and_invalidates_on_change() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();

    let payload = b"IDENTICAL-PLAINTEXT-BYTES-V1";
    let f1 = create_local_file(
        &lib,
        sources.path(),
        "sha1.cbz",
        payload,
        "First Alpha",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    let f2 = create_local_file(
        &lib,
        sources.path(),
        "sha2.cbz",
        payload,
        "Second Beta",
        Some(comic.id),
        vec![],
        None,
    )
    .await;

    let scan1 = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan1.groups.len(), 1);
    assert_eq!(scan1.groups[0].tier, DuplicateTier::IdenticalFiles);

    let cached_rows: Vec<(i64, String)> = sqlx::query_as(
        "SELECT file_id, plaintext_sha256 FROM file_fingerprints WHERE file_id IN (?, ?) AND plaintext_sha256 IS NOT NULL ORDER BY file_id",
    )
    .bind(f1)
    .bind(f2)
    .fetch_all(&lib.pool)
    .await
    .unwrap();
    assert_eq!(cached_rows.len(), 2);
    assert_eq!(cached_rows[0].1, cached_rows[1].1);

    // Overwrite file 1 on disk with different bytes and bump mtime forward cleanly so
    // the next scan invalidates the old cached digest.
    let rel_path: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ?")
        .bind(f1)
        .fetch_one(&lib.pool)
        .await
        .unwrap();
    let roots = crate::commands::settings::load_path_roots(&lib.pool)
        .await
        .unwrap();
    let abs_f1 = crate::path_resolve::to_absolute("local", &rel_path, &roots.storage_path, &roots.app_root);
    let new_payload = b"DIFFERENT-PLAINTEXT-BYTES-V2";
    assert_eq!(new_payload.len(), payload.len());
    std::fs::write(&abs_f1, new_payload).unwrap();
    let f_handle = std::fs::File::options().write(true).open(&abs_f1).unwrap();
    f_handle
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10))
        .unwrap();

    let scan2 = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert!(scan2.groups.is_empty(), "modified file must not stay IdenticalFiles: {:?}", scan2.groups);

    let updated_sha: String = sqlx::query_scalar(
        "SELECT plaintext_sha256 FROM file_fingerprints WHERE file_id = ?",
    )
    .bind(f1)
    .fetch_one(&lib.pool)
    .await
    .unwrap();
    assert_ne!(updated_sha, cached_rows[0].1);
}

#[tokio::test]
async fn secondary_filename_bare_numbers_exclude_same_stem_volumes() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let artist = author_create(lib.clone(), "Same Artist".into()).await.unwrap();

    create_local_file(
        &lib,
        sources.path(),
        "Series 01.cbz",
        b"series-01-bytes",
        "Series",
        Some(comic.id),
        vec![artist.id],
        None,
    )
    .await;
    create_local_file(
        &lib,
        sources.path(),
        "Series 02.cbz",
        b"series-02-bytes",
        "Series",
        Some(comic.id),
        vec![artist.id],
        None,
    )
    .await;

    let scan = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert!(
        scan.groups.is_empty(),
        "conflicting bare numbers on same-stem filenames must exclude: {:?}",
        scan.groups
    );
}

#[tokio::test]
async fn omnibus_coverage_is_off_by_default_and_anchored_star_when_enabled() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let artist = author_create(lib.clone(), "Gamma Artist".into()).await.unwrap();

    let ch1 = create_local_file(
        &lib,
        sources.path(),
        "gamma1.cbz",
        b"gamma-1",
        "Gamma 第01話",
        Some(comic.id),
        vec![artist.id],
        None,
    )
    .await;
    let ch2 = create_local_file(
        &lib,
        sources.path(),
        "gamma2.cbz",
        b"gamma-2",
        "Gamma 第02話",
        Some(comic.id),
        vec![artist.id],
        None,
    )
    .await;
    let omni = create_local_file(
        &lib,
        sources.path(),
        "gamma_omni.cbz",
        b"gamma-omni",
        "Gamma 総集編",
        Some(comic.id),
        vec![artist.id],
        None,
    )
    .await;

    let scan_default = file_duplicate_groups_with_options(
        lib.clone(),
        DuplicateScanOptions {
            category_id: Some(comic.id),
            include_omnibus: false,
        },
    )
    .await
    .unwrap();
    assert!(scan_default.groups.is_empty());

    let scan_omni = file_duplicate_groups_with_options(
        lib.clone(),
        DuplicateScanOptions {
            category_id: Some(comic.id),
            include_omnibus: true,
        },
    )
    .await
    .unwrap();
    assert_eq!(scan_omni.groups.len(), 1);
    assert_eq!(scan_omni.groups[0].tier, DuplicateTier::DifferentEditions);
    assert_eq!(scan_omni.groups[0].anchor_file_id, Some(omni));
    assert_eq!(
        scan_omni.groups[0]
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([omni, ch1, ch2])
    );
}

#[tokio::test]
async fn subsecond_same_length_edits_invalidate_sha256_and_novel_text_caches() {
    use std::time::{Duration, UNIX_EPOCH};

    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let novel = category_for_slug(lib.clone(), "novel".into()).await.unwrap();
    let author = author_create(lib.clone(), "Subsec Author".into()).await.unwrap();
    let roots = crate::commands::settings::load_path_roots(&lib.pool)
        .await
        .unwrap();

    let t1 = UNIX_EPOCH + Duration::from_secs(1_700_000_000) + Duration::from_millis(100);
    let t2 = UNIX_EPOCH + Duration::from_secs(1_700_000_000) + Duration::from_millis(600);

    // Part A: Identical comic bytes edited to different same-length bytes within the same second.
    let c_payload_1 = b"SAME-LEN-SUBSEC-PAYLOAD-0001";
    let c_payload_2 = b"DIFF-LEN-SUBSEC-PAYLOAD-0002";
    assert_eq!(c_payload_1.len(), c_payload_2.len());

    let c1 = create_local_file(
        &lib,
        sources.path(),
        "subsec_c1.cbz",
        c_payload_1,
        "Subsec Alpha",
        Some(comic.id),
        vec![],
        None,
    )
    .await;
    let c2 = create_local_file(
        &lib,
        sources.path(),
        "subsec_c2.cbz",
        c_payload_1,
        "Subsec Beta",
        Some(comic.id),
        vec![],
        None,
    )
    .await;

    let rel_c1: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ?")
        .bind(c1)
        .fetch_one(&lib.pool)
        .await
        .unwrap();
    let rel_c2: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ?")
        .bind(c2)
        .fetch_one(&lib.pool)
        .await
        .unwrap();
    let abs_c1 =
        crate::path_resolve::to_absolute("local", &rel_c1, &roots.storage_path, &roots.app_root);
    let abs_c2 =
        crate::path_resolve::to_absolute("local", &rel_c2, &roots.storage_path, &roots.app_root);

    std::fs::File::options()
        .write(true)
        .open(&abs_c1)
        .unwrap()
        .set_modified(t1)
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&abs_c2)
        .unwrap()
        .set_modified(t1)
        .unwrap();

    let scan_c1 = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert_eq!(scan_c1.groups.len(), 1);
    assert_eq!(scan_c1.groups[0].tier, DuplicateTier::IdenticalFiles);

    let (old_sha, secs1, nanos1): (String, i64, i64) = sqlx::query_as(
        "SELECT plaintext_sha256, mtime_secs, mtime_nanos FROM file_fingerprints WHERE file_id = ?",
    )
    .bind(c1)
    .fetch_one(&lib.pool)
    .await
    .unwrap();
    assert_eq!((secs1, nanos1), (1_700_000_000, 100_000_000));

    std::fs::write(&abs_c1, c_payload_2).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&abs_c1)
        .unwrap()
        .set_modified(t2)
        .unwrap();

    let scan_c2 = file_duplicate_groups(lib.clone(), Some(comic.id))
        .await
        .unwrap();
    assert!(
        scan_c2.groups.is_empty(),
        "same-second same-length rewrite must invalidate SHA-256 cache: {:?}",
        scan_c2.groups
    );
    let (new_sha, secs2, nanos2): (String, i64, i64) = sqlx::query_as(
        "SELECT plaintext_sha256, mtime_secs, mtime_nanos FROM file_fingerprints WHERE file_id = ?",
    )
    .bind(c1)
    .fetch_one(&lib.pool)
    .await
    .unwrap();
    assert_ne!(new_sha, old_sha);
    assert_eq!((secs2, nanos2), (1_700_000_000, 600_000_000));

    // Part B: Novel text fingerprint invalidates on same-length rewrite within the same second.
    let novel_a: String = (1..=140)
        .map(|ch| {
            format!("第{ch:03}章 天元大陆风云起少年踏剑破苍穹万古星辰照山河\n")
        })
        .collect();
    let novel_b: String = (1..=140)
        .map(|ch| {
            format!("第{ch:03}回 银河深处星舰巡航量子护盾闪寒光统帅凝望尘埃\n")
        })
        .collect();
    assert_eq!(novel_a.len(), novel_b.len());

    let n1 = create_local_file(
        &lib,
        sources.path(),
        "subsec_n1.txt",
        novel_a.as_bytes(),
        "小说甲",
        Some(novel.id),
        vec![author.id],
        None,
    )
    .await;
    // Append one extra line on n2 so Pass 1 SHA-256 differs and Pass 2e handles matching.
    let novel_a_longer = format!("{novel_a}附加尾声篇章终结留白待续未来征途再启航\n");
    let n2 = create_local_file(
        &lib,
        sources.path(),
        "subsec_n2.txt",
        novel_a_longer.as_bytes(),
        "小说乙",
        Some(novel.id),
        vec![author.id],
        None,
    )
    .await;

    let rel_n1: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ?")
        .bind(n1)
        .fetch_one(&lib.pool)
        .await
        .unwrap();
    let abs_n1 =
        crate::path_resolve::to_absolute("local", &rel_n1, &roots.storage_path, &roots.app_root);
    std::fs::File::options()
        .write(true)
        .open(&abs_n1)
        .unwrap()
        .set_modified(t1)
        .unwrap();
    let _ = n2;

    let scan_n1 = file_duplicate_groups(lib.clone(), Some(novel.id))
        .await
        .unwrap();
    assert_eq!(scan_n1.groups.len(), 1);
    assert!(
        scan_n1.groups[0]
            .reasons
            .iter()
            .any(|r| r.contains("Novel text overlap"))
    );

    let (old_shingles, n_secs1, n_nanos1): (Vec<u8>, i64, i64) = sqlx::query_as(
        "SELECT text_shingles, mtime_secs, mtime_nanos FROM file_fingerprints WHERE file_id = ?",
    )
    .bind(n1)
    .fetch_one(&lib.pool)
    .await
    .unwrap();
    assert_eq!((n_secs1, n_nanos1), (1_700_000_000, 100_000_000));

    std::fs::write(&abs_n1, novel_b.as_bytes()).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&abs_n1)
        .unwrap()
        .set_modified(t2)
        .unwrap();

    let scan_n2 = file_duplicate_groups(lib.clone(), Some(novel.id))
        .await
        .unwrap();
    assert!(
        scan_n2.groups.is_empty(),
        "same-second same-length novel rewrite must invalidate text shingle cache: {:?}",
        scan_n2.groups
    );

    let (new_shingles, n_secs2, n_nanos2): (Vec<u8>, i64, i64) = sqlx::query_as(
        "SELECT text_shingles, mtime_secs, mtime_nanos FROM file_fingerprints WHERE file_id = ?",
    )
    .bind(n1)
    .fetch_one(&lib.pool)
    .await
    .unwrap();
    assert_ne!(new_shingles, old_shingles);
    assert_eq!((n_secs2, n_nanos2), (1_700_000_000, 600_000_000));
}

#[tokio::test]
async fn novel_partial_containment_reclassifies_same_title_likely_same_work_to_different_editions() {
    let (_p, _s, sources, lib) = setup_library().await;
    let novel = category_for_slug(lib.clone(), "novel".into()).await.unwrap();
    let author = author_create(lib.clone(), "Same Novel Author".into())
        .await
        .unwrap();

    let mut short_text = String::new();
    let mut long_text = String::new();
    for ch in 1..=140 {
        let line = format!(
            "第{ch}章 天元大陆风云起少年踏剑破苍穹万古星辰照山河九天玄雷震四方\n"
        );
        short_text.push_str(&line);
        long_text.push_str(&line);
    }
    for ch in 141..=450 {
        long_text.push_str(&format!(
            "第{ch}章 续章星海无垠仙路漫漫风云再起大道争锋剑意纵横万里云霄之上\n"
        ));
    }

    // Same display_name, same author, no progress, no edition markers -> Pass 2a creates LikelySameWork,
    // and Pass 2e must reclassify it to DifferentEditions because shorter is contained in longer.
    let short_id = create_local_file(
        &lib,
        sources.path(),
        "partial_short.txt",
        short_text.as_bytes(),
        "星辰传说",
        Some(novel.id),
        vec![author.id],
        None,
    )
    .await;
    let long_id = create_local_file(
        &lib,
        sources.path(),
        "partial_long.txt",
        long_text.as_bytes(),
        "星辰传说",
        Some(novel.id),
        vec![author.id],
        None,
    )
    .await;

    // Identical byte copies in the same category must remain IdenticalFiles.
    let exact_text = b"IDENTICAL-EXACT-NOVEL-COPY-CONTENT-FOR-PRESERVATION-CHECK";
    let identical_a = create_local_file(
        &lib,
        sources.path(),
        "exact_novel_1.txt",
        exact_text,
        "完全一致副本",
        Some(novel.id),
        vec![author.id],
        None,
    )
    .await;
    let identical_b = create_local_file(
        &lib,
        sources.path(),
        "exact_novel_2.txt",
        exact_text,
        "完全一致副本",
        Some(novel.id),
        vec![author.id],
        None,
    )
    .await;

    let scan = file_duplicate_groups(lib.clone(), Some(novel.id))
        .await
        .unwrap();
    assert_eq!(scan.groups.len(), 2, "unexpected groups: {:?}", scan.groups);

    assert_eq!(scan.groups[0].tier, DuplicateTier::IdenticalFiles);
    assert_eq!(
        scan.groups[0]
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([identical_a, identical_b])
    );

    assert_eq!(scan.groups[1].tier, DuplicateTier::DifferentEditions);
    assert_eq!(
        scan.groups[1]
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([short_id, long_id])
    );
    assert!(
        scan.groups[1]
            .reasons
            .iter()
            .any(|r| r.contains("shorter version contained in longer")),
        "reasons: {:?}",
        scan.groups[1].reasons
    );
}

#[tokio::test]
async fn progressive_scan_skips_cover_and_text_hashing_for_non_candidates() {
    let (_p, _s, sources, lib) = setup_library().await;
    let comic = category_for_slug(lib.clone(), "comic".into()).await.unwrap();
    let novel = category_for_slug(lib.clone(), "novel".into()).await.unwrap();

    // 5 non-candidate comics with distinct titles & authors, each with a stored cover.
    for i in 0..5u8 {
        let auth = author_create(lib.clone(), format!("NonCand Artist {i}"))
            .await
            .unwrap();
        let cid = create_local_file(
            &lib,
            sources.path(),
            &format!("nc_comic_{i}.cbz"),
            format!("non-candidate-comic-bytes-{i}-{}", "x".repeat(i as usize * 7)).as_bytes(),
            &format!("Unique NonCandidate Comic {i}"),
            Some(comic.id),
            vec![auth.id],
            None,
        )
        .await;
        crate::commands::cover::cover_set(lib.clone(), cid, make_test_cover_jpeg(i, false), None)
            .await
            .unwrap();
    }

    // 3 non-candidate local novels with distinct titles, authors, and file sizes.
    for i in 0..3usize {
        let auth = author_create(lib.clone(), format!("Novel Author {i}"))
            .await
            .unwrap();
        let body = format!("第{i}部 独立长篇文本章节内容{}\n", "甲乙丙丁戊".repeat(200 + i * 37));
        create_local_file(
            &lib,
            sources.path(),
            &format!("nc_novel_{i}.txt"),
            body.as_bytes(),
            &format!("Unique Novel Book {i}"),
            Some(novel.id),
            vec![auth.id],
            None,
        )
        .await;
    }

    // 1 real comic candidate pair sharing title & author with stored covers.
    let shared_artist = author_create(lib.clone(), "Cand Shared Artist".into())
        .await
        .unwrap();
    let cand_a = create_local_file(
        &lib,
        sources.path(),
        "cand_a.cbz",
        b"cand-bytes-alpha-1",
        "Candidate Comic",
        Some(comic.id),
        vec![shared_artist.id],
        None,
    )
    .await;
    let cand_b = create_local_file(
        &lib,
        sources.path(),
        "cand_b.cbz",
        b"cand-bytes-beta-distinct-size",
        "Candidate Comic",
        Some(comic.id),
        vec![shared_artist.id],
        None,
    )
    .await;
    let shared_cover = make_test_cover_jpeg(0, false);
    crate::commands::cover::cover_set(lib.clone(), cand_a, shared_cover.clone(), None)
        .await
        .unwrap();
    crate::commands::cover::cover_set(lib.clone(), cand_b, shared_cover, None)
        .await
        .unwrap();

    let scan = file_duplicate_groups(lib.clone(), None).await.unwrap();
    assert_eq!(scan.groups.len(), 1, "unexpected groups: {:?}", scan.groups);
    assert_eq!(
        scan.groups[0]
            .files
            .iter()
            .map(|f| f.file.id)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([cand_a, cand_b])
    );

    let indexed_covers: Vec<i64> =
        sqlx::query_scalar("SELECT file_id FROM cover_fingerprints ORDER BY file_id")
            .fetch_all(&lib.pool)
            .await
            .unwrap();
    let mut expected_covers = vec![cand_a, cand_b];
    expected_covers.sort_unstable();
    assert_eq!(
        indexed_covers, expected_covers,
        "non-candidate covers must never be decoded"
    );

    let indexed_files: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM file_fingerprints")
        .fetch_one(&lib.pool)
        .await
        .unwrap();
    assert_eq!(
        indexed_files, 0,
        "non-candidate files/novels must not trigger SHA-256 or text fingerprinting"
    );
}
