//! The library's categories, defined in code.
//!
//! A category is a [`Spec`]: what it imports, the fields its files carry,
//! the LLM prompt steps it has, how a picked folder imports, which reader
//! opens its files, and the import pipeline it runs. Each part is a
//! reusable value, so a new category is a new `Spec` composed from them
//! and an entry in [`ALL`]. The `categories` table holds one row per spec
//! (keyed by `schema_slug`), which anchors `files.category_id` and
//! remembers the category's last view; `ensure_rows` adds the row of a
//! spec a library does not have yet.

use std::path::Path;

use crate::pipeline::nodes;
use crate::pipeline::runner::PipelineBuilder;

/// One category.
pub struct Spec {
    /// Stored in `categories.schema_slug` and `prompts.schema_slug`.
    pub slug: &'static str,
    pub label: &'static str,
    /// The folder under the storage path new imports go to.
    pub folder: &'static str,
    /// Lowercased extensions (no dot) that route a dropped or picked file
    /// to this category, in priority order across [`ALL`].
    pub extensions: &'static [&'static str],
    /// Further extensions an import into this category accepts, which do
    /// not route to it on their own.
    pub also_accepts: &'static [&'static str],
    /// How a picked or dropped folder imports.
    pub folders: Folders,
    /// The fields of its files, in form order.
    pub fields: &'static [Field],
    /// Its LLM prompt slots and other review steps, in order.
    pub steps: &'static [Step],
    /// Which built-in reader opens its archives.
    pub reader: Reader,
    /// The view it opens in until the user picks another.
    pub view: View,
    /// How the interface draws it.
    pub look: Look,
    pub(crate) pipeline: fn() -> PipelineBuilder,
}

impl Spec {
    /// Whether `path` is an input this category imports.
    pub fn accepts(&self, path: &Path) -> bool {
        if path.is_dir() {
            return self.folders != Folders::Walk;
        }
        let ext = extension(path);
        self.extensions.contains(&ext.as_str()) || self.also_accepts.contains(&ext.as_str())
    }

    /// Whether its files carry `step`.
    pub fn has_step(&self, step: &str) -> bool {
        self.steps.iter().any(|s| s.key == step)
    }

    /// The steps that take an LLM prompt.
    pub fn prompt_steps(&self) -> impl Iterator<Item = &'static Step> {
        self.steps.iter().filter(|s| s.prompt)
    }

    pub(crate) fn pipeline(&self) -> PipelineBuilder {
        (self.pipeline)()
    }
}

impl PartialEq for Spec {
    fn eq(&self, other: &Self) -> bool {
        self.slug == other.slug
    }
}

impl std::fmt::Debug for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Spec").field(&self.slug).finish()
    }
}

/// How a picked or dropped folder imports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Folders {
    /// The folder is walked for files; folders do not import themselves.
    Walk,
    /// The folder is walked; a folder holding only images imports as one
    /// item, zipped with its images on commit.
    ImageLeaves,
    /// The folder is one item, zipped whole on commit.
    Whole,
}

/// The built-in reader a category's archives open in. TXT files always
/// open in the text reader and `.cbz`/`.cbr`/`.cb7`/`.cbt` files in the
/// manga reader, whatever their category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// No built-in reader: the system's default app.
    External,
    /// `.zip`/`.rar`/`.7z`/`.tar` archives open in the manga reader.
    Manga,
}

/// How the interface draws a category. The names refer to `biblio-ui`'s
/// resources: a Lucide icon in `resources/icons/` and a color token in
/// `resources/theme.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// The icon of its sidebar row.
    pub icon: &'static str,
    /// Its accent color: sidebar icon, card imprint, favorite star.
    pub accent: &'static str,
    /// How its file and collection cards draw a cover.
    pub cover: CoverStyle,
}

/// How a card draws a file's cover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverStyle {
    /// A typeset title page with an inner hairline frame, from the title
    /// and authors alone.
    Typeset,
    /// The file's cover artwork.
    Artwork,
}

/// A file list view, in the strings `categories.view_config` stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    /// `name`, `created`, `updated` or `field:<key>`.
    pub sort_by: &'static str,
    pub sort_desc: bool,
    /// `flat`, `author` or `name_prefix`.
    pub mode: &'static str,
}

/// All files by name, A to Z.
pub const BY_NAME: View = View {
    sort_by: "name",
    sort_desc: false,
    mode: "flat",
};

/// An LLM prompt slot or another review step of a category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// Stored in `prompts.step`.
    pub key: &'static str,
    pub label: &'static str,
    /// Whether the step takes an LLM prompt.
    pub prompt: bool,
    /// What runs with its prompt, for the Prompts page.
    pub help: &'static str,
}

/// A field of a category's files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    /// Shown on the file card under the title.
    pub on_card: bool,
}

/// What a field is: one of the catalog's own columns or relations, with a
/// dedicated widget, or a value stored in the `metadata` table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Builtin(Builtin),
    Value {
        ty: ValueType,
        sortable: bool,
        filterable: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    DisplayName,
    Category,
    Authors,
    Tags,
    Progress,
    Cover,
    Volume,
}

/// The type of a `metadata` value field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    Text,
    Number,
    Rating,
    Date,
    Bool,
    Enum(&'static [&'static str]),
}

impl ValueType {
    /// The `metadata.data_type` it is stored as.
    pub fn data_type(self) -> &'static str {
        match self {
            ValueType::Number | ValueType::Rating => "number",
            ValueType::Date => "date",
            ValueType::Bool => "boolean",
            ValueType::Text | ValueType::Enum(_) => "text",
        }
    }
}

/// The fields categories compose.
pub mod field {
    use super::{Builtin, Field, FieldKind};

    const fn builtin(key: &'static str, label: &'static str, b: Builtin, on_card: bool) -> Field {
        Field {
            key,
            label,
            kind: FieldKind::Builtin(b),
            on_card,
        }
    }

    pub const DISPLAY_NAME: Field =
        builtin("display_name", "Display Name", Builtin::DisplayName, false);
    pub const CATEGORY: Field = builtin("category", "Category", Builtin::Category, false);
    pub const AUTHORS: Field = builtin("authors", "Authors", Builtin::Authors, true);
    pub const TAGS: Field = builtin("tags", "Tags", Builtin::Tags, false);
    pub const PROGRESS: Field = builtin("progress", "Progress", Builtin::Progress, false);
    pub const COVER: Field = builtin("cover", "Cover", Builtin::Cover, false);
    pub const VOLUME: Field = builtin("volume", "Volume", Builtin::Volume, false);
}

/// The steps categories compose.
pub mod step {
    use super::Step;

    const fn prompt(key: &'static str, label: &'static str, help: &'static str) -> Step {
        Step {
            key,
            label,
            prompt: true,
            help,
        }
    }

    /// Display name, authors and progress from a file's name.
    pub const FILENAME: Step = prompt(
        "filename",
        "Filename extraction",
        "Filename extraction has no runtime context — this prompt is used verbatim.",
    );
    /// [`FILENAME`] for comic archives.
    pub const ARCHIVE_FILENAME: Step = prompt(
        "filename",
        "Filename extraction",
        "Used for comic archive filenames (.zip / .cbz / .rar / .cbr). No runtime context appended.",
    );
    /// [`FILENAME`] for game archives and folders: the title for the VNDB search.
    pub const GAME_FILENAME: Step = prompt(
        "filename",
        "Filename extraction",
        "Used for game archive and folder names; the title seeds the VNDB search. No runtime context appended.",
    );
    /// Tags from samples of a novel's text.
    pub const CONTENT: Step = prompt(
        "content",
        "Content analysis",
        "The tags of your library are automatically appended at runtime.",
    );
    /// Ranks an archive's images as cover candidates.
    pub const COVER_PICK: Step = prompt(
        "cover_pick",
        "Cover detection",
        "Used to rank candidate cover filenames inside a comic archive. No runtime context appended.",
    );
    /// The work's title from an image folder's name.
    pub const FILENAME_FOLDER: Step = prompt(
        "filename_folder",
        "Folder filename extraction",
        "Used for comic folder names. Author is taken from the parent folder separately, so this prompt does not extract authors. No runtime context appended.",
    );
    /// The import review's VNDB match panel (no prompt).
    pub const VNDB: Step = Step {
        key: "vndb",
        label: "VNDB metadata lookup",
        prompt: false,
        help: "",
    };
}

pub const NOVEL: Spec = Spec {
    slug: "novel",
    label: "Novel",
    folder: "novel",
    extensions: &["txt"],
    also_accepts: &[],
    folders: Folders::Walk,
    fields: &[
        field::DISPLAY_NAME,
        field::CATEGORY,
        field::AUTHORS,
        field::TAGS,
        field::PROGRESS,
    ],
    steps: &[step::FILENAME, step::CONTENT],
    reader: Reader::External,
    view: BY_NAME,
    look: Look {
        icon: "book-open",
        accent: "novel",
        cover: CoverStyle::Typeset,
    },
    pipeline: nodes::novel_pipeline,
};

pub const COMIC: Spec = Spec {
    slug: "comic",
    label: "Comic",
    folder: "comic",
    extensions: &["cbz", "zip", "cbr", "rar", "cb7", "cbt", "tar"],
    also_accepts: &["7z"],
    folders: Folders::ImageLeaves,
    fields: &[
        field::DISPLAY_NAME,
        field::CATEGORY,
        field::AUTHORS,
        field::COVER,
    ],
    steps: &[
        step::ARCHIVE_FILENAME,
        step::COVER_PICK,
        step::FILENAME_FOLDER,
    ],
    reader: Reader::Manga,
    view: BY_NAME,
    look: Look {
        icon: "layers",
        accent: "comic",
        cover: CoverStyle::Artwork,
    },
    pipeline: nodes::comic_pipeline,
};

pub const GALGAME: Spec = Spec {
    slug: "galgame",
    label: "Galgame",
    folder: "galgame",
    extensions: &["zip", "7z", "rar"],
    also_accepts: &[],
    folders: Folders::Whole,
    fields: &[
        field::DISPLAY_NAME,
        field::CATEGORY,
        field::AUTHORS,
        field::COVER,
    ],
    steps: &[step::GAME_FILENAME, step::VNDB],
    reader: Reader::External,
    view: BY_NAME,
    look: Look {
        icon: "sparkles",
        accent: "galgame",
        cover: CoverStyle::Artwork,
    },
    pipeline: nodes::galgame_pipeline,
};

/// Every category, in sidebar order.
pub const ALL: &[&Spec] = &[&NOVEL, &COMIC, &GALGAME];

/// The category stored as `slug`.
pub fn by_slug(slug: &str) -> Option<&'static Spec> {
    let slug = slug.trim();
    ALL.iter()
        .copied()
        .find(|s| s.slug.eq_ignore_ascii_case(slug))
}

/// The category stored as `slug`, or the novel one for a slug this build
/// does not know.
pub fn for_slug(slug: &str) -> &'static Spec {
    by_slug(slug).unwrap_or(&NOVEL)
}

/// The category a file or folder routes to on its own: the first whose
/// extensions hold the file's, or the first that imports folders.
pub fn for_path(path: &Path) -> Option<&'static Spec> {
    if path.is_dir() {
        return ALL.iter().copied().find(|s| s.folders != Folders::Walk);
    }
    let ext = extension(path);
    ALL.iter()
        .copied()
        .find(|s| s.extensions.contains(&ext.as_str()))
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

/// The spec of the `categories` row `id`.
pub(crate) async fn of_row(pool: &sqlx::SqlitePool, id: i64) -> Result<&'static Spec, String> {
    let slug: Option<String> =
        sqlx::query_scalar("SELECT schema_slug FROM categories WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;
    slug.map(|s| for_slug(&s))
        .ok_or_else(|| "CATEGORY_NOT_FOUND".to_string())
}

/// Adds the `categories` row of every spec the library has none for.
pub(crate) async fn ensure_rows(pool: &sqlx::SqlitePool) -> Result<(), String> {
    for spec in ALL {
        sqlx::query(
            "INSERT INTO categories (name, schema_slug)
             SELECT CASE WHEN EXISTS (SELECT 1 FROM categories WHERE name = ?1)
                         THEN ?1 || ' (' || ?2 || ')' ELSE ?1 END, ?2
              WHERE NOT EXISTS (SELECT 1 FROM categories WHERE schema_slug = ?2)",
        )
        .bind(spec.label)
        .bind(spec.slug)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn routes_files_by_extension_in_order() {
        let route = |name: &str| for_path(&PathBuf::from(name)).map(|s| s.slug);
        assert_eq!(route("a/B.TXT"), Some("novel"));
        for ext in ["cbz", "zip", "cbr", "rar", "cb7", "cbt", "tar"] {
            assert_eq!(route(&format!("vol.{ext}")), Some("comic"), "{ext}");
        }
        // zip and rar route to comic first; 7z only to galgame.
        assert_eq!(route("game.7z"), Some("galgame"));
        assert_eq!(route("map.pdf"), None);
        assert_eq!(route("README"), None);
    }

    #[test]
    fn a_category_accepts_its_extensions_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!NOVEL.accepts(dir.path()));
        assert!(COMIC.accepts(dir.path()));
        assert!(GALGAME.accepts(dir.path()));
        assert_eq!(for_path(dir.path()), Some(&COMIC));

        let seven_z = PathBuf::from("game.7z");
        assert!(COMIC.accepts(&seven_z));
        assert!(GALGAME.accepts(&seven_z));
        assert!(!NOVEL.accepts(&seven_z));
        assert!(NOVEL.accepts(&PathBuf::from("a.TXT")));
        assert!(!COMIC.accepts(&PathBuf::from("a.txt")));
    }

    #[test]
    fn looks_up_slugs_with_the_novel_fallback() {
        assert_eq!(by_slug(" Comic "), Some(&COMIC));
        assert_eq!(by_slug("podcast"), None);
        assert_eq!(for_slug("podcast"), &NOVEL);
        let slugs: Vec<_> = ALL.iter().map(|s| s.slug).collect();
        assert_eq!(slugs, ["novel", "comic", "galgame"]);
    }

    #[test]
    fn prompt_steps_skip_the_vndb_lookup() {
        let keys = |s: &Spec| s.prompt_steps().map(|s| s.key).collect::<Vec<_>>();
        assert_eq!(keys(&NOVEL), ["filename", "content"]);
        assert_eq!(keys(&COMIC), ["filename", "cover_pick", "filename_folder"]);
        assert_eq!(keys(&GALGAME), ["filename"]);
        assert!(GALGAME.has_step("vndb"));
        assert!(!COMIC.has_step("vndb"));
    }

    #[tokio::test]
    async fn ensure_rows_adds_only_missing_categories() {
        let pool = crate::commands::test_helpers::setup_db().await;
        sqlx::query("INSERT INTO categories (id, name, schema_slug) VALUES (7, 'Comic', 'novel')")
            .execute(&pool)
            .await
            .unwrap();
        ensure_rows(&pool).await.unwrap();
        ensure_rows(&pool).await.unwrap();
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT schema_slug, name FROM categories ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            rows,
            [
                ("novel".into(), "Comic".into()),
                ("comic".into(), "Comic (comic)".into()),
                ("galgame".into(), "Galgame".into()),
            ]
        );
    }
}
