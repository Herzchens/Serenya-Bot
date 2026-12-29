//! Versioned migrations tracked in `PRAGMA user_version`.

use rusqlite::{Connection, TransactionBehavior};

use crate::error::{Error, Result};

/// Entry columns shared by playlists and history.
macro_rules! entry_columns {
    () => {
        "provider TEXT NOT NULL,
         provider_item_id TEXT NOT NULL,
         url TEXT NOT NULL,
         title TEXT NOT NULL,
         artists TEXT NOT NULL,
         album TEXT,
         duration_ms INTEGER,
         isrc TEXT,
         match_mode TEXT NOT NULL"
    };
}

const V1: &str = concat!(
    "CREATE TABLE guild_settings (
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
         ui_language TEXT,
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
         position INTEGER NOT NULL,",
    entry_columns!(),
    ",
         PRIMARY KEY (playlist_id, position)
     ) STRICT;

     CREATE TABLE history (
         id INTEGER PRIMARY KEY AUTOINCREMENT,
         user_id INTEGER NOT NULL,
         played_at INTEGER NOT NULL,",
    entry_columns!(),
    "
     ) STRICT;
     CREATE INDEX history_user ON history (user_id, id);

     CREATE TABLE legacy_imports (item TEXT PRIMARY KEY) STRICT;"
);

/// What only the import of 1.x data used, and a preference nothing ever read.
const V2: &str = "DROP TABLE legacy_imports;
     ALTER TABLE user_settings DROP COLUMN ui_language;";

/// Spotify's terms rule out keeping what describes a track; the link stays.
const V3: &str = "UPDATE playlist_entries
         SET title = '', artists = '[]', album = NULL, duration_ms = NULL, isrc = NULL
         WHERE provider = 'spotify';
     UPDATE history
         SET title = '', artists = '[]', album = NULL, duration_ms = NULL, isrc = NULL
         WHERE provider = 'spotify';";

/// Where each account returns to in servers with 24/7 mode.
const V4: &str = "CREATE TABLE stays (
         application_id INTEGER NOT NULL,
         guild_id INTEGER NOT NULL,
         channel_id INTEGER NOT NULL,
         text_channel_id INTEGER NOT NULL,
         PRIMARY KEY (application_id, guild_id)
     ) STRICT, WITHOUT ROWID;";

/// 24/7 mode belongs to one account in one server. What was on for a server
/// stays on for the accounts known to stay there. Where none is, the old column
/// keeps it for the first account that looks.
const V5: &str = "CREATE TABLE stay_modes (
         application_id INTEGER NOT NULL,
         guild_id INTEGER NOT NULL,
         PRIMARY KEY (application_id, guild_id)
     ) STRICT, WITHOUT ROWID;
     INSERT INTO stay_modes (application_id, guild_id)
         SELECT application_id, guild_id FROM stays JOIN guild_settings USING (guild_id)
         WHERE stay_247 = 1;
     UPDATE guild_settings SET stay_247 = 0
         WHERE guild_id IN (SELECT guild_id FROM stay_modes);";

/// Everyone chooses what language the bot answers them in.
const V6: &str = "ALTER TABLE user_settings ADD COLUMN display_language TEXT;";

/// Which parts of YouTube videos are not music, as SponsorBlock last said, and
/// whether a server leaves them out.
const V7: &str = "CREATE TABLE segments (
         video_id TEXT PRIMARY KEY,
         found TEXT NOT NULL,
         asked_at INTEGER NOT NULL
     ) STRICT, WITHOUT ROWID;
     CREATE INDEX segments_age ON segments (asked_at);
     ALTER TABLE guild_settings ADD COLUMN skip_segments INTEGER NOT NULL DEFAULT 1;";

/// Whether a server is told now and then what else the bot can do.
const V8: &str = "ALTER TABLE guild_settings ADD COLUMN hints INTEGER NOT NULL DEFAULT 1;";

/// Whether an entry is only a part of the song it names.
const V9: &str = "ALTER TABLE history ADD COLUMN excerpt INTEGER NOT NULL DEFAULT 0;
     ALTER TABLE playlist_entries ADD COLUMN excerpt INTEGER NOT NULL DEFAULT 0;";

/// The broadcast an account goes on with where it stays.
const V10: &str = "ALTER TABLE stays ADD COLUMN station TEXT;";

/// How loud an account plays where it stays, in percent.
const V11: &str = "ALTER TABLE stays ADD COLUMN volume INTEGER NOT NULL DEFAULT 100;";

/// Append only. Released entries must never change.
pub(crate) const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5, V6, V7, V8, V9, V10, V11];

pub(crate) fn check_version(conn: &Connection, supported: usize) -> Result<usize> {
    let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let version =
        usize::try_from(found).map_err(|_| Error::Corrupt("negative schema version".into()))?;
    if version > supported {
        return Err(Error::SchemaTooNew {
            found,
            supported: supported as i64,
        });
    }
    Ok(version)
}

/// Applies all pending migrations and the version number in one transaction, so
/// a failure leaves the database as it was.
pub(crate) fn migrate(conn: &mut Connection, migrations: &[&str]) -> Result<()> {
    if check_version(conn, migrations.len())? == migrations.len() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    // Read again under the write lock in case another process migrates too.
    let version = check_version(&tx, migrations.len())?;
    for sql in &migrations[version..] {
        tx.execute_batch(sql)?;
    }
    tx.pragma_update(None, "user_version", migrations.len() as i64)?;
    tx.commit()?;
    if version < migrations.len() {
        tracing::info!(
            from = version,
            to = migrations.len(),
            "database schema migrated"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap()
    }

    fn has_table(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    }

    #[test]
    fn fresh_database_reaches_the_latest_version_and_is_stable() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, MIGRATIONS).unwrap();
        migrate(&mut conn, MIGRATIONS).unwrap();
        assert_eq!(version(&conn), MIGRATIONS.len() as i64);
        for table in [
            "guild_settings",
            "user_settings",
            "playlists",
            "playlist_entries",
            "history",
            "stays",
            "stay_modes",
            "segments",
        ] {
            assert!(has_table(&conn, table), "{table}");
        }
    }

    #[test]
    fn upgrade_keeps_existing_rows() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1]).unwrap();
        conn.execute_batch(
            "INSERT INTO legacy_imports (item) VALUES ('guild:1');
             INSERT INTO user_settings
                 (user_id, ui_language, vocal_language, match_mode, history_enabled, lyrics_format)
                 VALUES (7, 'vi', 'ja', 'exact', 1, 'plain');
             INSERT INTO history
                 (user_id, played_at, provider, provider_item_id, url, title, artists, isrc,
                  match_mode)
                 VALUES (7, 1, 'spotify', 'a', 'https://open.spotify.com/track/a', 'T', '[\"A\"]',
                         'I', 'exact'),
                        (7, 2, 'deezer', 'b', 'https://www.deezer.com/track/b', 'T', '[\"A\"]',
                         'I', 'exact');",
        )
        .unwrap();

        migrate(&mut conn, MIGRATIONS).unwrap();

        assert_eq!(version(&conn), MIGRATIONS.len() as i64);
        assert!(!has_table(&conn, "legacy_imports"));
        let kept: (i64, String) = conn
            .query_row(
                "SELECT user_id, vocal_language FROM user_settings",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(kept, (7, "ja".into()));
        let described = |provider: &str| -> (String, String, Option<String>) {
            conn.query_row(
                "SELECT title, artists, isrc FROM history WHERE provider = ?1",
                [provider],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
        };
        assert_eq!(described("spotify"), ("".into(), "[]".into(), None));
        assert_eq!(
            described("deezer"),
            ("T".into(), r#"["A"]"#.into(), Some("I".into()))
        );
        assert!(
            conn.prepare("SELECT ui_language FROM user_settings")
                .is_err()
        );
    }

    #[test]
    fn a_24_7_server_becomes_that_of_the_accounts_that_stay_there() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1, V2, V3, V4]).unwrap();
        conn.execute_batch(
            "INSERT INTO guild_settings (guild_id, stay_247) VALUES (1, 1), (2, 1), (3, 0);
             INSERT INTO stays VALUES (7, 1, 10, 20), (8, 1, 11, 20), (7, 3, 12, 20);",
        )
        .unwrap();
        migrate(&mut conn, MIGRATIONS).unwrap();
        let all = |sql: &str| -> Vec<(i64, i64)> {
            let mut statement = conn.prepare(sql).unwrap();
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)));
            rows.unwrap().map(Result::unwrap).collect()
        };
        assert_eq!(all("SELECT * FROM stay_modes"), [(7, 1), (8, 1)]);
        // Nobody is known to stay in the second.
        assert_eq!(
            all("SELECT guild_id, stay_247 FROM guild_settings ORDER BY 1"),
            [(1, 0), (2, 1), (3, 0)]
        );
    }

    #[test]
    fn failed_migration_leaves_the_previous_version_intact() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1]).unwrap();

        let broken = [V1, "CREATE TABLE half (x); THIS IS NOT SQL;"];
        assert!(migrate(&mut conn, &broken).is_err());

        assert_eq!(version(&conn), 1);
        assert!(!has_table(&conn, "half"));
    }

    #[test]
    fn an_update_that_fails_half_way_leaves_the_version_it_came_from() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn, &[V1]).unwrap();

        let broken = [V1, "CREATE TABLE first (x);", "THIS IS NOT SQL;"];
        assert!(migrate(&mut conn, &broken).is_err());

        assert_eq!(version(&conn), 1);
        assert!(!has_table(&conn, "first"));
    }

    #[test]
    fn newer_schema_is_refused() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        assert!(matches!(
            migrate(&mut conn, MIGRATIONS),
            Err(Error::SchemaTooNew { found: 99, .. })
        ));
        assert!(!has_table(&conn, "playlists"));
    }
}
