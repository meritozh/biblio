use super::*;
use crate::commands::file::create_replace::file_get;
use std::path::Path;

#[tokio::test]
async fn generated_novel_title_uses_the_source_suffix_once() {
    let mut fixture = Fixture::new().await;
    let category = fixture.category("Books", "novel").await;
    settings::settings_set(fixture.app.clone(), "import_mode".into(), "copy".into())
        .await
        .unwrap();

    let original = fixture.write(
        "Indigo Orchard.txt",
        b"The indigo orchard grew silver pears.",
    );
    let other = fixture.write(
        "Amber Lighthouse.txt",
        b"The lighthouse carried a copper bell.",
    );
    let batch = fixture
        .add(category, vec![original.clone(), other.clone()])
        .await;
    let view = fixture.finished(batch, 2).await;
    let mut draft = view.items[1].draft.as_deref().unwrap().clone();
    draft.display_name = "Amber Lighthouse Revised.txt".into();
    fixture
        .imports
        .action(batch, BatchAction::Edit(view.items[1].attempt.item, draft))
        .await
        .unwrap();
    let ids = submit_ordinary(&mut fixture, batch).await;
    assert_book(
        &fixture,
        ids[0],
        "Indigo Orchard.txt",
        "Indigo Orchard.txt",
        &original,
    )
    .await;
    assert_book(
        &fixture,
        ids[1],
        "Amber Lighthouse Revised.txt",
        "Amber Lighthouse Revised.txt.txt",
        &other,
    )
    .await;

    let mut model = fixture.model().await;
    let analyzed = fixture.write("Jade Garden.TXT", b"The jade garden had a paper gate.");
    let batch = fixture.add(category, vec![analyzed.clone()]).await;
    request(&mut model, "Jade Garden.TXT")
        .await
        .answer(json!({"display_name": "Jade Garden.TXT"}));
    fixture.finished(batch, 1).await;
    let analyzed_id = submit_ordinary(&mut fixture, batch).await[0];
    assert_book(
        &fixture,
        analyzed_id,
        "Jade Garden.TXT",
        "Jade Garden.TXT.txt",
        &analyzed,
    )
    .await;
    assert_book(
        &fixture,
        ids[0],
        "Indigo Orchard.txt",
        "Indigo Orchard.txt",
        &original,
    )
    .await;
}

async fn submit_ordinary(fixture: &mut Fixture, batch: BatchId) -> Vec<i64> {
    let confirmation = fixture
        .imports
        .prepare(batch, SubmitScope::Ordinary)
        .await
        .unwrap();
    fixture.imports.submit(confirmation).await.unwrap();
    let imports = fixture.imports.clone();
    if !imports.snapshot(batch).unwrap().finished {
        fixture
            .events_until(|_, _| imports.snapshot(batch).unwrap().finished)
            .await;
    }
    imports
        .snapshot(batch)
        .unwrap()
        .items
        .iter()
        .map(|row| match &row.state {
            AnalysisState::Imported(receipt) => receipt.file_id,
            state => panic!("Expected an imported book, got {state:?}"),
        })
        .collect()
}

async fn assert_book(fixture: &Fixture, id: i64, title: &str, filename: &str, source: &Path) {
    let book = file_get(fixture.app.clone(), id).await.unwrap();
    assert_eq!(book.display_name, title);
    let path = fixture.root.path().join("storage").join(book.path);
    assert_eq!(path.file_name().unwrap(), filename);
    assert_eq!(fs::read(&path).unwrap(), fs::read(source).unwrap());
}
