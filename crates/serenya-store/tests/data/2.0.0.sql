-- A database as Serenya 2.0.0 leaves it. Every later 2.x must open it.

CREATE TABLE guild_settings (
    guild_id INTEGER PRIMARY KEY,
    prefix TEXT,
    announce INTEGER NOT NULL DEFAULT 1,
    vote_ratio_percent INTEGER,
    allowed_text_channels TEXT NOT NULL DEFAULT '[]',
    queue_limit INTEGER,
    idle_timeout_seconds INTEGER,
    empty_hold_seconds INTEGER,
    default_quality TEXT,
    default_autoplay INTEGER NOT NULL DEFAULT 0,
    stay_247 INTEGER NOT NULL DEFAULT 0,
    songs_played INTEGER NOT NULL DEFAULT 0,
    listening_seconds INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE TABLE user_settings (
    user_id INTEGER PRIMARY KEY,
    vocal_language TEXT,
    provider TEXT,
    match_mode TEXT NOT NULL,
    filter_profile TEXT,
    history_enabled INTEGER NOT NULL,
    lyrics_format TEXT NOT NULL,
    quality TEXT,
    autoplay INTEGER
) STRICT;

CREATE TABLE playlists (
    id TEXT PRIMARY KEY,
    owner_id INTEGER NOT NULL,
    name TEXT NOT NULL,
    name_key TEXT NOT NULL,
    visibility TEXT NOT NULL CHECK (visibility IN ('private', 'unlisted', 'public')),
    kind TEXT NOT NULL CHECK (kind IN ('normal', 'favorites')),
    revision INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE UNIQUE INDEX playlists_owner_name ON playlists (owner_id, name_key)
    WHERE kind = 'normal';

CREATE UNIQUE INDEX playlists_favorites ON playlists (owner_id)
    WHERE kind = 'favorites';

CREATE INDEX playlists_owner ON playlists (owner_id);

CREATE TABLE playlist_entries (
    playlist_id TEXT NOT NULL REFERENCES playlists (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,provider TEXT NOT NULL,
    provider_item_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    artists TEXT NOT NULL,
    album TEXT,
    duration_ms INTEGER,
    isrc TEXT,
    match_mode TEXT NOT NULL,
    PRIMARY KEY (playlist_id, position)
) STRICT;

CREATE TABLE history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    played_at INTEGER NOT NULL,provider TEXT NOT NULL,
    provider_item_id TEXT NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    artists TEXT NOT NULL,
    album TEXT,
    duration_ms INTEGER,
    isrc TEXT,
    match_mode TEXT NOT NULL
) STRICT;

CREATE INDEX history_user ON history (user_id, id);

CREATE TABLE stays (
    application_id INTEGER NOT NULL,
    guild_id INTEGER NOT NULL,
    channel_id INTEGER NOT NULL,
    text_channel_id INTEGER NOT NULL,
    PRIMARY KEY (application_id, guild_id)
) STRICT, WITHOUT ROWID;

INSERT INTO guild_settings
    (guild_id, prefix, announce, allowed_text_channels, queue_limit, stay_247, songs_played)
    VALUES (1, 's.', 0, '[11,12]', 50, 1, 9);
INSERT INTO user_settings
    (user_id, vocal_language, provider, match_mode, filter_profile, history_enabled,
     lyrics_format, quality, autoplay)
    VALUES (5, 'ja', 'youtube', 'exact', '{}', 1, 'plain', 'premium', 1);
INSERT INTO playlists VALUES
    ('0b7f4c1e-52a8-4d0f-9a35-1c7a6b0d9e21', 5, 'Mine', 'mine', 'private', 'normal', 3, 1, 2);
INSERT INTO playlist_entries VALUES
    ('0b7f4c1e-52a8-4d0f-9a35-1c7a6b0d9e21', 0, 'deezer', 'b', 'https://www.deezer.com/track/b',
     'T', '["A"]', NULL, 1000, 'I', 'exact'),
    ('0b7f4c1e-52a8-4d0f-9a35-1c7a6b0d9e21', 1, 'spotify', 'a',
     'https://open.spotify.com/track/a', '', '[]', NULL, NULL, NULL, 'exact');
INSERT INTO history
    (user_id, played_at, provider, provider_item_id, url, title, artists, match_mode)
    VALUES (5, 1, 'deezer', 'b', 'https://www.deezer.com/track/b', 'T', '["A"]', 'exact');
INSERT INTO stays VALUES (7, 1, 10, 20);
PRAGMA user_version = 4;
