use super::*;
#[cfg(test)]
mod filename_tests {
    use super::*;

    #[test]
    fn test_build_novel_filename_full() {
        let result = build_novel_filename("三体", Some("完结"), &["刘慈欣".to_string()], ".txt");
        assert_eq!(result, "三体 完结 刘慈欣.txt");
    }

    #[test]
    fn test_build_novel_filename_no_progress() {
        let result = build_novel_filename("三体", None, &["刘慈欣".to_string()], ".txt");
        assert_eq!(result, "三体 刘慈欣.txt");
    }

    #[test]
    fn test_build_novel_filename_no_authors() {
        let result = build_novel_filename("三体", Some("完结"), &[], ".txt");
        assert_eq!(result, "三体 完结.txt");
    }

    #[test]
    fn test_build_novel_filename_multiple_authors() {
        let result =
            build_novel_filename("三体", None, &["A".to_string(), "B".to_string()], ".txt");
        assert_eq!(result, "三体 A, B.txt");
    }

    #[test]
    fn test_build_novel_filename_empty_progress() {
        let result = build_novel_filename("三体", Some(""), &["刘慈欣".to_string()], ".txt");
        assert_eq!(result, "三体 刘慈欣.txt");
    }

    #[test]
    fn test_sanitize_filename_invalid_chars() {
        assert_eq!(
            sanitize_filename("a/b\\c:d*e?f\"g<h>i|j.txt"),
            "abcdefghij.txt"
        );
    }

    #[test]
    fn test_sanitize_filename_preserves_valid() {
        assert_eq!(
            sanitize_filename("三体 完结 刘慈欣.txt"),
            "三体 完结 刘慈欣.txt"
        );
    }

    fn fts_expr(raw: &str) -> Option<String> {
        match prepare_search_filter(raw)? {
            SearchFilter::Fts(s) => Some(s),
            SearchFilter::Like(_) => None,
        }
    }

    fn like_pattern(raw: &str) -> Option<String> {
        match prepare_search_filter(raw)? {
            SearchFilter::Like(s) => Some(s),
            SearchFilter::Fts(_) => None,
        }
    }

    #[test]
    fn search_filter_single_token_quoted_for_fts() {
        // Trigram tokenizer matches substrings inside indexed text, so the
        // quoted whole-token form is enough — no `*` prefix marker needed.
        // CJK stays exact (no Latin-style typo expansion).
        assert_eq!(fts_expr("三体老师").as_deref(), Some("\"三体老师\""));
    }

    #[test]
    fn search_filter_multiple_tokens_anded_with_quotes() {
        assert_eq!(
            fts_expr("三体老师 刘慈欣").as_deref(),
            Some("\"三体老师\" AND \"刘慈欣\"")
        );
    }

    #[test]
    fn search_filter_strips_fts5_operators() {
        let expr = fts_expr("hello(world):today").expect("fts");
        // Operators become whitespace splits; each Latin token ≥4 chars is
        // wrapped in a fuzzy OR-group that still includes the exact term.
        assert!(expr.contains("\"hello\""));
        assert!(expr.contains("\"world\""));
        assert!(expr.contains("\"today\""));
        assert!(expr.contains(" OR "));
    }

    #[test]
    fn search_filter_short_query_falls_back_to_like() {
        // Below the trigram window — must use LIKE with the raw pattern.
        assert_eq!(like_pattern("体").as_deref(), Some("%体%"));
        assert_eq!(like_pattern("三体").as_deref(), Some("%三体%"));
    }

    #[test]
    fn search_filter_short_query_escapes_like_wildcards() {
        // SQL wildcards in user input must be escaped so a literal `%` or
        // `_` can't expand the match. We escape with `\` and bind `ESCAPE '\\'`.
        assert_eq!(like_pattern("a%").as_deref(), Some("%a\\%%"));
        assert_eq!(like_pattern("a_").as_deref(), Some("%a\\_%"));
        assert_eq!(like_pattern("\\a").as_deref(), Some("%\\\\a%"));
    }

    #[test]
    fn search_filter_empty_or_punctuation_returns_none() {
        assert!(prepare_search_filter("").is_none());
        assert!(prepare_search_filter("   ").is_none());
        assert!(prepare_search_filter("\"\"()").is_none());
    }

    #[test]
    fn search_filter_latin_typo_expands_with_or_group() {
        let expr = fts_expr("kafaka").expect("fts");
        // Exact term plus a deletion/transposition neighbor that recovers
        // the intended spelling (`kafka` via deleting the extra `a`).
        assert!(expr.starts_with('('));
        assert!(expr.contains("\"kafaka\""));
        assert!(expr.contains("\"kafka\""));
        assert!(expr.contains(" OR "));
    }

    #[test]
    fn search_filter_short_latin_stays_exact() {
        // 3-char Latin is trigram-eligible but below the fuzzy threshold.
        assert_eq!(fts_expr("cat").as_deref(), Some("\"cat\""));
    }

    #[test]
    fn search_filter_fuzzy_tokens_still_and_across_words() {
        let expr = fts_expr("kafaka murakami").expect("fts");
        let groups: Vec<&str> = expr.split(") AND (").collect();
        assert_eq!(groups.len(), 2, "expected two AND-ed OR groups: {expr}");
        assert!(expr.contains("\"kafaka\""));
        assert!(expr.contains("\"murakami\""));
    }
}

#[cfg(test)]
mod reverse_index_tests {
    use crate::commands::test_helpers::setup_db;

    // Note: tests for `list_files_by_tag_impl` and `list_files_by_author_impl`
    // were removed when those helpers were deleted during the tag/author
    // route revamp (the routes now query through the general `file_list`
    // path with seeded conditions). The smoke test stays so the module
    // doesn't become empty.

    #[tokio::test]
    async fn setup_db_smoke_test() {
        let pool = setup_db().await;
        let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM files")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
    }
}

#[cfg(test)]
mod filter_sql_tests {
    use super::*;

    #[test]
    fn favorite_filter_true_uses_boolean_column() {
        let conditions = vec![FilterCondition {
            field: "favorite".to_string(),
            op: "is".to_string(),
            value: Some(Value::Bool(true)),
            ..Default::default()
        }];

        let (sql, binds) = build_filter_sql(&conditions, "f");

        assert_eq!(sql, " AND f.is_favorite = 1");
        assert!(binds.is_empty());
    }

    #[test]
    fn favorite_filter_false_uses_boolean_column() {
        let conditions = vec![FilterCondition {
            field: "favorite".to_string(),
            op: "is".to_string(),
            value: Some(Value::Bool(false)),
            ..Default::default()
        }];

        let (sql, binds) = build_filter_sql(&conditions, "");

        assert_eq!(sql, " AND is_favorite = 0");
        assert!(binds.is_empty());
    }

    #[test]
    fn custom_filter_binds_key_and_value() {
        let conditions = vec![FilterCondition {
            field: "custom".to_string(),
            op: "is".to_string(),
            key: Some("publisher".to_string()),
            text: Some("ACME".to_string()),
            ..Default::default()
        }];

        let (sql, binds) = build_filter_sql(&conditions, "");

        assert_eq!(
            sql,
            " AND EXISTS (SELECT 1 FROM metadata m WHERE m.file_id = id AND m.key = ? AND m.value = ?)"
        );
        assert_eq!(binds, vec!["publisher".to_string(), "ACME".to_string()]);
    }

    #[test]
    fn custom_filter_contains_escapes_like_meta() {
        let conditions = vec![FilterCondition {
            field: "custom".to_string(),
            op: "contains".to_string(),
            key: Some("publisher".to_string()),
            text: Some("50%".to_string()),
            ..Default::default()
        }];

        let (sql, binds) = build_filter_sql(&conditions, "f");

        assert_eq!(
            sql,
            " AND EXISTS (SELECT 1 FROM metadata m WHERE m.file_id = f.id AND m.key = ? AND LOWER(m.value) LIKE ? ESCAPE '\\')"
        );
        assert_eq!(binds, vec!["publisher".to_string(), "%50\\%%".to_string()]);
    }

    #[test]
    fn custom_filter_without_key_is_noop() {
        let conditions = vec![FilterCondition {
            field: "custom".to_string(),
            op: "is".to_string(),
            text: Some("x".to_string()),
            ..Default::default()
        }];

        let (sql, binds) = build_filter_sql(&conditions, "");

        assert_eq!(sql, "");
        assert!(binds.is_empty());
    }

    #[test]
    fn authors_includes_any_builds_in_clause() {
        let conditions = vec![FilterCondition {
            field: "authors".to_string(),
            op: "includes_any".to_string(),
            author_ids: Some(vec![3, 7]),
            ..Default::default()
        }];

        let (sql, binds) = build_filter_sql(&conditions, "f");

        assert_eq!(
            sql,
            " AND EXISTS (SELECT 1 FROM file_authors WHERE file_id = f.id AND author_id IN (3, 7))"
        );
        assert!(binds.is_empty());
    }
}

#[cfg(test)]
mod unified_list_tests {
    use super::listing::file_list;
    use super::search_lucky_status::file_search;
    use crate::Library;

    async fn library_with(names: &[&str]) -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        for (i, name) in names.iter().enumerate() {
            sqlx::query("INSERT INTO files (path, display_name) VALUES (?, ?)")
                .bind(format!("novel/{i}.txt"))
                .bind(name)
                .execute(&lib.pool)
                .await
                .unwrap();
        }
        (dir, lib)
    }

    #[tokio::test]
    async fn list_hydrates_empty_single_and_multiple_relations_across_chunks() {
        let (_dir, lib) = library_with(&[]).await;
        sqlx::raw_sql(
            "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<501)
             INSERT INTO files(id, path, display_name) SELECT i, i || '.txt', 'book' FROM ids;
             INSERT INTO tags(id, name) VALUES (1, 'Z'), (2, 'A');
             INSERT INTO authors(id, name) VALUES (1, 'Y'), (2, 'B');
             INSERT INTO file_tags(file_id, tag_id) VALUES (500, 2), (501, 2), (501, 1);
             INSERT INTO file_authors(file_id, author_id) VALUES (500, 1), (501, 2), (501, 1);",
        )
        .execute(&lib.pool)
        .await
        .unwrap();
        let files = super::listing::file_list_by_ids(lib, (1..=501).collect())
            .await
            .unwrap();
        assert_eq!(files.len(), 501);
        for file in files {
            let (tags, authors) = match file.id {
                500 => (vec!["A"], vec!["Y"]),
                501 => (vec!["Z", "A"], vec!["Y", "B"]),
                _ => (vec![], vec![]),
            };
            assert_eq!(
                file.tags
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>(),
                tags
            );
            assert_eq!(
                file.authors
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>(),
                authors
            );
        }
    }

    #[tokio::test]
    async fn status_checks_commit_only_selected_changes_and_roll_back_on_error() {
        use super::search_lucky_status::file_check_status;

        let (_dir, lib) = library_with(&["gone", "remote", "excluded"]).await;
        sqlx::raw_sql(
            "UPDATE files SET storage_kind = 'remote', file_status = 'missing' WHERE id = 2;
             CREATE TRIGGER fail_second BEFORE UPDATE OF file_status ON files
             WHEN EXISTS (SELECT 1 FROM files WHERE (id = 1 AND file_status = 'missing')
                                               OR (id = 2 AND file_status = 'available'))
             BEGIN SELECT RAISE(ABORT, 'second change'); END;",
        )
        .execute(&lib.pool)
        .await
        .unwrap();
        let selected = Some(vec![1, 2]);
        let error = file_check_status(lib.clone(), selected.clone())
            .await
            .err()
            .unwrap();
        assert!(error.contains("second change"), "{error}");
        sqlx::query("DROP TRIGGER fail_second")
            .execute(&lib.pool)
            .await
            .unwrap();

        let updates = file_check_status(lib.clone(), selected.clone())
            .await
            .unwrap()
            .updated;
        assert_eq!(updates.len(), 2);
        assert!(updates.iter().any(|u| u.id == 1 && u.status == "missing"));
        assert!(updates.iter().any(|u| u.id == 2 && u.status == "available"));
        assert!(
            file_check_status(lib.clone(), selected)
                .await
                .unwrap()
                .updated
                .is_empty()
        );
        let remaining = file_check_status(lib, None).await.unwrap().updated;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, 3);
    }

    async fn names(lib: &Library, query: Option<&str>) -> Vec<String> {
        let mut names: Vec<String> = file_list(
            lib.clone(),
            None,
            None,
            None,
            None,
            None,
            None,
            query.map(str::to_owned),
            None,
            None,
        )
        .await
        .unwrap()
        .files
        .into_iter()
        .map(|f| f.display_name)
        .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn file_list_takes_an_optional_free_text_query() {
        let (_dir, lib) = library_with(&[
            "The Trial by Kafka",
            "Norwegian Wood",
            "三体",
            "Kafka Shore",
        ])
        .await;
        assert_eq!(names(&lib, None).await.len(), 4);
        assert_eq!(names(&lib, Some("   ")).await.len(), 4);
        // A query that sanitizes to nothing is an empty page, not everything.
        assert!(names(&lib, Some("\"()")).await.is_empty());
        // Typo expansion through the FTS path.
        assert_eq!(
            names(&lib, Some("kafaka")).await,
            ["Kafka Shore", "The Trial by Kafka"]
        );
        // Multi-word stays AND-ed across fuzzy groups.
        assert_eq!(
            names(&lib, Some("kafaka trail")).await,
            ["The Trial by Kafka"]
        );
        // CJK below the trigram window goes through LIKE, exact.
        assert_eq!(names(&lib, Some("三体")).await, ["三体"]);
        assert!(names(&lib, Some("三本")).await.is_empty());

        let alias = file_search(
            lib.clone(),
            "norwegain".into(),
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
        assert_eq!(alias.total, 1);
        assert_eq!(alias.files[0].display_name, "Norwegian Wood");
    }
}

mod rename_to_metadata_tests {
    use super::rename_file_to_match_metadata;
    use crate::Library;

    async fn stored_path(lib: &Library) -> String {
        sqlx::query_scalar("SELECT path FROM files WHERE id = 1")
            .fetch_one(&lib.pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_file_already_at_its_name_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("storage");
        std::fs::create_dir_all(storage.join("Novels")).unwrap();
        std::fs::write(storage.join("Novels/Dune.txt"), b"text").unwrap();
        let lib = Library::open(dir.path().join("profile"), |_, _| {})
            .await
            .unwrap();
        sqlx::query("UPDATE app_settings SET value = ? WHERE key = 'storage_path'")
            .bind(storage.to_str().unwrap())
            .execute(&lib.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO files (id, path, display_name, in_storage) VALUES (1, 'Novels/Dune.txt', 'Dune', 1)",
        )
        .execute(&lib.pool)
        .await
        .unwrap();

        for _ in 0..2 {
            rename_file_to_match_metadata(&lib.pool, 1).await.unwrap();
            assert_eq!(stored_path(&lib).await, "Novels/Dune.txt");
            assert!(storage.join("Novels/Dune.txt").exists());
            assert!(!storage.join("Novels/Dune (1).txt").exists());
        }

        // A new title still renames the file.
        sqlx::query("UPDATE files SET display_name = 'Dune Messiah' WHERE id = 1")
            .execute(&lib.pool)
            .await
            .unwrap();
        rename_file_to_match_metadata(&lib.pool, 1).await.unwrap();
        assert_eq!(stored_path(&lib).await, "Novels/Dune Messiah.txt");
        assert!(storage.join("Novels/Dune Messiah.txt").exists());
    }
}
