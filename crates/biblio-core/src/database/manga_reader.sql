CREATE TABLE manga_preferences (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    external_app TEXT CHECK (external_app IS NULL OR length(trim(external_app)) > 0),
    page_mode TEXT NOT NULL DEFAULT 'double' CHECK (page_mode IN ('single', 'double', 'vertical')),
    direction TEXT NOT NULL DEFAULT 'rtl' CHECK (direction IN ('rtl', 'ltr')),
    fit_mode TEXT NOT NULL DEFAULT 'contain' CHECK (fit_mode IN ('contain', 'width', 'height', 'original')),
    first_page_single INTEGER NOT NULL DEFAULT 1 CHECK (first_page_single IN (0, 1)),
    page_gap INTEGER NOT NULL DEFAULT 0 CHECK (page_gap BETWEEN 0 AND 48),
    background TEXT NOT NULL DEFAULT 'theme' CHECK (background IN ('theme', 'black', 'paper'))
);

INSERT INTO manga_preferences (id) VALUES (1);

CREATE TABLE manga_books (
    file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    page_index INTEGER NOT NULL DEFAULT 0 CHECK (page_index >= 0),
    page_count INTEGER NOT NULL DEFAULT 0 CHECK (page_count >= 0),
    source_stamp TEXT,
    page_mode TEXT CHECK (page_mode IN ('single', 'double', 'vertical')),
    direction TEXT CHECK (direction IN ('rtl', 'ltr')),
    first_page_single INTEGER CHECK (first_page_single IN (0, 1)),
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
