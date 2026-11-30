use super::*;

#[test]
fn pending_source_counts_follow_the_selection_before_directory_expansion() -> Result<(), String> {
    use biblio_core::commands::file::listing::file_list;
    use nsh_testing::DialogAnswer;
    use std::{
        fs,
        sync::{Arc, Mutex, mpsc},
    };

    for directory in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let config = shelf(dir.path(), Vec::new());
        let folder = dir.path().join("Folder");
        fs::create_dir(&folder).unwrap();
        let source_root = if directory { &folder } else { dir.path() };
        let sources: Vec<_> = ["First.txt", "Second.txt", "Third.txt"]
            .into_iter()
            .map(|name| {
                let path = source_root.join(name);
                fs::write(&path, format!("Original bytes of {name}")).unwrap();
                path
            })
            .collect();

        let selected = sources.clone();
        let expected = if directory { 1 } else { 3 };
        let (checking, started) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let hold = Mutex::new(hold);
        let mut app = headless(
            root_with_import_options(
                &config,
                ImportOptions {
                    pick_sources: Some(Arc::new(move |folders| {
                        assert!(!folders);
                        Some(selected.clone())
                    })),
                    before_completion: Some(Arc::new(move |paths| {
                        checking.send(paths.len()).unwrap();
                        let _ = hold.lock().unwrap().recv_timeout(WAIT + WAIT);
                    })),
                    ..Default::default()
                },
            )
            .unwrap(),
        );

        app.wait_for("id:navigation >> label:Shelf")?;
        app.press("id:navigation >> label:Shelf")?;
        app.press_key("mod+i")?;
        app.wait_for("label:Choose files")?;
        if directory {
            drop_path(&mut app, "label:Choose files", &folder)?;
        } else {
            app.press("label:Choose files")?;
        }
        assert_eq!(started.recv_timeout(WAIT).unwrap(), expected);
        let label = if directory { "1 source" } else { "3 sources" };
        let scanning = format!("{label} scanning");
        app.wait_for(&scanning)?;
        app.on_dialog(move |dialog| {
            assert_eq!(dialog.title.as_deref(), Some("Discard this import batch?"));
            assert_eq!(
                dialog.message.as_deref(),
                Some(
                    format!("0 files can still be stopped. {label} still scanning will stop.")
                        .as_str()
                )
            );
            DialogAnswer::Press(if directory { "Cancel" } else { "Discard batch" }.into())
        });
        app.press("label:Discard batch…")?;
        if !directory {
            app.wait_for("Batch discarded")?;
        }
        release.send(()).unwrap();
        app.wait_for_gone(&scanning, WAIT)?;
        if directory {
            app.wait_for("label:Import 3 files")?;
            for name in ["First", "Second", "Third"] {
                app.wait_for(&format!("label:{name}.txt · Ready for review"))?;
            }
        }
        drop(app);
        wait_for_profile_closed(&config)?;
        seed(&config, |db| async move {
            let records =
                file_list(db, None, None, None, None, None, None, None, None, None).await?;
            assert!(records.files.is_empty());
            Ok(())
        });
        for path in sources {
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                format!(
                    "Original bytes of {}",
                    path.file_name().unwrap().to_string_lossy()
                )
            );
        }
    }
    Ok(())
}
