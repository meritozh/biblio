ALTER TABLE files ADD COLUMN manual_import_id TEXT;
CREATE UNIQUE INDEX files_by_manual_import_id ON files(manual_import_id)
    WHERE manual_import_id IS NOT NULL;

-- Paths and identities are frozen by the writer. Catalog IDs are snapshots so
-- deleting a file or category cannot erase evidence needed to recover a source.
CREATE TABLE manual_import_attempts (
    attempt TEXT PRIMARY KEY NOT NULL,
    confirmation_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    source_path TEXT NOT NULL,
    source_read_path TEXT NOT NULL,
    source_key TEXT NOT NULL,
    source_identity TEXT NOT NULL,
    source_volume_identity TEXT NOT NULL,
    category_id INTEGER NOT NULL,
    category_name TEXT NOT NULL,
    schema_snapshot TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('copy', 'move')),
    storage_root TEXT NOT NULL,
    target_directory TEXT NOT NULL,
    target_volume_identity TEXT NOT NULL,
    target_directory_identity TEXT NOT NULL,
    authorization_id TEXT NOT NULL,
    work_directory TEXT NOT NULL,
    work_directory_identity TEXT,
    staged_path TEXT NOT NULL,
    staged_identity TEXT,
    final_path TEXT,
    final_identity TEXT,
    artifact_size INTEGER,
    artifact_sha256 TEXT,
    phase TEXT NOT NULL,
    file_id INTEGER,
    old_file_id INTEGER,
    old_edit_digest TEXT,
    old_object_snapshot TEXT,
    replacement_phase TEXT,
    warning TEXT
);

CREATE INDEX manual_import_attempts_by_old_file ON manual_import_attempts(old_file_id)
    WHERE old_file_id IS NOT NULL;

CREATE TABLE manual_import_members (
    attempt TEXT NOT NULL REFERENCES manual_import_attempts(attempt) ON DELETE CASCADE,
    relative_path TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('file', 'directory')),
    source_identity TEXT NOT NULL,
    parent_identity TEXT NOT NULL,
    size INTEGER,
    sha256 TEXT,
    cleanup_state TEXT NOT NULL,
    isolation_path TEXT,
    cleanup_detail TEXT,
    PRIMARY KEY (attempt, relative_path)
);

-- Remote receipts stay queryable by old file ID after the import attempt ends.
CREATE TABLE manual_import_remote_receipts (
    attempt TEXT NOT NULL,
    object_index INTEGER NOT NULL CHECK (object_index >= 0),
    old_file_id INTEGER NOT NULL,
    provider TEXT NOT NULL,
    account TEXT NOT NULL,
    remote_root TEXT NOT NULL,
    remote_container TEXT,
    object_name TEXT NOT NULL,
    object_identity TEXT NOT NULL,
    plaintext_size INTEGER,
    total_plaintext_size INTEGER,
    dispatch_state TEXT NOT NULL,
    receipt TEXT,
    PRIMARY KEY (attempt, object_index)
);

CREATE INDEX manual_import_remote_receipts_by_old_file
    ON manual_import_remote_receipts(old_file_id);

CREATE TABLE duplicate_source_disposals (
    operation TEXT PRIMARY KEY NOT NULL,
    category_id INTEGER NOT NULL,
    category_name TEXT NOT NULL,
    storage_root TEXT NOT NULL,
    target_directory TEXT NOT NULL,
    target_volume_identity TEXT NOT NULL,
    target_directory_identity TEXT NOT NULL,
    source_path TEXT NOT NULL,
    source_identity TEXT NOT NULL,
    source_parent_identity TEXT NOT NULL,
    source_volume_identity TEXT NOT NULL,
    isolation_path TEXT NOT NULL,
    old_file_id INTEGER NOT NULL,
    old_edit_digest TEXT NOT NULL,
    authorization_id TEXT NOT NULL,
    phase TEXT NOT NULL,
    platform_receipt TEXT
);

CREATE TABLE category_directory_renames (
    operation TEXT PRIMARY KEY NOT NULL,
    category_id INTEGER NOT NULL,
    old_name TEXT NOT NULL,
    new_name TEXT NOT NULL,
    old_path TEXT NOT NULL,
    new_path TEXT NOT NULL,
    volume_identity TEXT NOT NULL,
    directory_identity TEXT NOT NULL,
    authorization_id TEXT NOT NULL,
    phase TEXT NOT NULL
);

CREATE INDEX category_directory_renames_by_category
    ON category_directory_renames(category_id);
