//! Lucide icons (ISC, `resources/icons/LICENSE`), the set v0.10.0 used.

macro_rules! icons {
    ($($name:ident => $file:literal,)*) => {
        /// An icon of the app's set.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Icon { $($name,)* }

        impl Icon {
            /// The SVG document, stroked with `currentColor`.
            pub fn svg(self) -> &'static str {
                match self { $(Icon::$name => include_str!(concat!("../../resources/icons/", $file, ".svg")),)* }
            }

            /// The icon of a file name in `resources/icons/` (`book-open`).
            pub fn named(name: &str) -> Option<Icon> {
                match name { $($file => Some(Icon::$name),)* _ => None }
            }
        }
    };
}

icons! {
    AlertCircle => "alert-circle",
    AlertTriangle => "alert-triangle",
    ArrowDown => "arrow-down",
    ArrowLeft => "arrow-left",
    ArrowRight => "arrow-right",
    ArrowUp => "arrow-up",
    BookOpen => "book-open",
    Bookmark => "bookmark",
    Bug => "bug",
    Check => "check",
    CheckCircle2 => "check-circle-2",
    ChevronDown => "chevron-down",
    ChevronRight => "chevron-right",
    ChevronUp => "chevron-up",
    Circle => "circle",
    Clock => "clock",
    Cloud => "cloud",
    Copy => "copy",
    Dices => "dices",
    Download => "download",
    Eraser => "eraser",
    ExternalLink => "external-link",
    Eye => "eye",
    EyeOff => "eye-off",
    FileText => "file-text",
    FileX => "file-x",
    Files => "files",
    Filter => "filter",
    Folder => "folder",
    FolderArchive => "folder-archive",
    FolderCog => "folder-cog",
    FolderOpen => "folder-open",
    GripVertical => "grip-vertical",
    HardDrive => "hard-drive",
    Image => "image",
    Info => "info",
    KeyRound => "key-round",
    Layers => "layers",
    LayoutGrid => "layout-grid",
    Library => "library",
    List => "list",
    Loader2 => "loader-2",
    Lock => "lock",
    LogOut => "log-out",
    MessageSquare => "message-square",
    Minus => "minus",
    Monitor => "monitor",
    Moon => "moon",
    MoreHorizontal => "more-horizontal",
    Palette => "palette",
    Pencil => "pencil",
    Play => "play",
    Plus => "plus",
    RefreshCw => "refresh-cw",
    Search => "search",
    Settings => "settings",
    Settings2 => "settings-2",
    Shapes => "shapes",
    ShieldCheck => "shield-check",
    Sparkles => "sparkles",
    Star => "star",
    StarOff => "star-off",
    Sun => "sun",
    Tag => "tag",
    Trash2 => "trash-2",
    Type => "type",
    Upload => "upload",
    User => "user",
    UserPlus => "user-plus",
    UserX => "user-x",
    X => "x",
    XCircle => "x-circle",
}
