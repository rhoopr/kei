-- Sync state schema 6 as created by src/sync_core/state.rs at f11812c (#1188),
-- for migration tests. Rows are added by the test.
PRAGMA user_version = 6;
CREATE TABLE kv (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
CREATE TABLE zones (
    zone TEXT PRIMARY KEY,
    position TEXT,
    listed INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE assets (
    zone TEXT NOT NULL,
    name TEXT NOT NULL,
    master TEXT,
    body TEXT NOT NULL,
    deleted INTEGER NOT NULL,
    hidden INTEGER NOT NULL,
    purged INTEGER NOT NULL DEFAULT 0,
    sparse INTEGER NOT NULL DEFAULT 0,
    link_zone TEXT,
    link_name TEXT,
    dirty INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (zone, name)
) STRICT;
CREATE INDEX assets_by_master ON assets (zone, master);
CREATE INDEX assets_by_link ON assets (link_zone, link_name);
CREATE INDEX assets_dirty ON assets (zone) WHERE dirty = 1;
CREATE INDEX assets_by_burst ON assets (zone, json_extract(body, '$.fields.burstId.value'));
CREATE INDEX assets_by_remap ON assets (json_extract(body, '$.fields.remappedRef.value.recordName'));
CREATE TABLE masters (
    zone TEXT NOT NULL,
    name TEXT NOT NULL,
    body TEXT NOT NULL,
    purged INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (zone, name)
) STRICT;
CREATE TABLE albums (
    zone TEXT NOT NULL,
    name TEXT NOT NULL,
    parent TEXT,
    title TEXT,
    is_folder INTEGER NOT NULL,
    deleted INTEGER NOT NULL,
    folder TEXT,
    PRIMARY KEY (zone, name)
) STRICT;
CREATE TABLE memberships (
    zone TEXT NOT NULL,
    relation TEXT NOT NULL,
    album TEXT NOT NULL,
    asset TEXT NOT NULL,
    present INTEGER NOT NULL,
    PRIMARY KEY (zone, relation)
) STRICT;
CREATE INDEX memberships_by_asset ON memberships (zone, asset);
CREATE INDEX memberships_by_album ON memberships (zone, album);
CREATE TABLE smart_members (
    zone TEXT NOT NULL,
    folder TEXT NOT NULL,
    asset TEXT NOT NULL,
    PRIMARY KEY (zone, folder, asset)
) STRICT;
CREATE TABLE files (
    id INTEGER PRIMARY KEY,
    zone TEXT NOT NULL,
    asset TEXT NOT NULL,
    rendition TEXT NOT NULL,
    album TEXT NOT NULL,
    slot TEXT NOT NULL DEFAULT '',
    path TEXT NOT NULL UNIQUE,
    size INTEGER NOT NULL,
    checksum TEXT NOT NULL,
    sha256 TEXT,
    state TEXT NOT NULL CHECK (state IN ('pending', 'adopt', 'done', 'failed', 'modified')),
    wanted INTEGER NOT NULL DEFAULT 1,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    retry_at INTEGER,
    pending_sha TEXT,
    pending_fields TEXT,
    source_sha TEXT,
    meta_dirty INTEGER NOT NULL DEFAULT 1,
    meta_hash TEXT,
    meta_fields TEXT,
    may_replace INTEGER NOT NULL DEFAULT 1,
    held TEXT CHECK (held IN ('not_written', 'read_only')),
    path_key TEXT NOT NULL DEFAULT '',
    UNIQUE (zone, asset, rendition, album, slot)
) STRICT;
CREATE INDEX files_by_state ON files (state) WHERE wanted = 1;
CREATE INDEX files_meta_dirty ON files (zone, id)
    WHERE meta_dirty = 1 AND state = 'done' AND wanted = 1;
CREATE TABLE imported (
    path TEXT PRIMARY KEY,
    zone TEXT NOT NULL,
    master TEXT NOT NULL,
    rendition TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT,
    checksum TEXT NOT NULL,
    source_sha TEXT,
    meta_fields TEXT,
    meta_hash TEXT,
    may_replace INTEGER NOT NULL DEFAULT 1,
    path_key TEXT NOT NULL DEFAULT ''
) STRICT;
CREATE INDEX imported_by_identity ON imported (master, rendition);
CREATE TABLE leftovers (
    path TEXT PRIMARY KEY,
    zone TEXT NOT NULL,
    rendition TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT
) STRICT;
CREATE TABLE runs (
    id INTEGER PRIMARY KEY,
    started_at INTEGER NOT NULL,
    finished_at INTEGER,
    outcome TEXT,
    downloaded INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    pending INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE INDEX files_by_path_key ON files (path_key);
CREATE INDEX imported_by_path_key ON imported (path_key);
