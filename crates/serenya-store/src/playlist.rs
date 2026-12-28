//! Stored playlists, including each user's favorites list.

use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;

use rand::seq::SliceRandom;
use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Row, Transaction, params, params_from_iter};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::db::{Store, StoreLimits};
use crate::entry::{COLUMNS, Entry, Recording};
use crate::error::{Error, LimitKind, Result};
use crate::types::{Page, db_i64, db_id, db_u64, now_unix, page_bounds};

const FAVORITES_NAME: &str = "Favorites";

/// Immutable playlist identifier (a UUID).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlaylistId(Uuid);

impl fmt::Display for PlaylistId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for PlaylistId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        Uuid::parse_str(s.trim())
            .map(Self)
            .map_err(|_| Error::invalid("not a playlist id"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Owner only.
    #[default]
    Private,
    /// Anyone who knows the id.
    Unlisted,
    /// Listed, and accessible by id or name.
    Public,
}

impl Visibility {
    pub const fn key(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Unlisted => "unlisted",
            Self::Public => "public",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistKind {
    Normal,
    Favorites,
}

/// How a command names a playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaylistRef {
    Id(PlaylistId),
    /// Case-insensitive; never matches a favorites list.
    Name {
        owner: u64,
        name: String,
    },
}

impl From<PlaylistId> for PlaylistRef {
    fn from(id: PlaylistId) -> Self {
        Self::Id(id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playlist {
    pub id: PlaylistId,
    pub owner_id: u64,
    pub name: String,
    pub visibility: Visibility,
    pub kind: PlaylistKind,
    /// Increases with every change; guards positional mutations.
    pub revision: u64,
    /// Unix seconds.
    pub created_at: i64,
    pub updated_at: i64,
    pub entry_count: usize,
}

/// Case-insensitive, Unicode-normalised uniqueness key.
fn name_key(name: &str) -> String {
    name.trim().nfc().collect::<String>().to_lowercase()
}

pub(crate) fn clean_name(name: &str, limits: &StoreLimits) -> Result<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > limits.playlist_name_max
        || name.chars().any(char::is_control)
    {
        return Err(Error::invalid(format!(
            "playlist name must be 1..={} printable characters",
            limits.playlist_name_max
        )));
    }
    Ok(name.to_owned())
}

pub(crate) fn validate_entries(entries: &[Entry]) -> Result<()> {
    entries.iter().try_for_each(Entry::validate)
}

fn check_entry_limit(count: usize, limits: &StoreLimits) -> Result<()> {
    if count > limits.max_playlist_entries {
        return Err(Error::LimitExceeded {
            kind: LimitKind::PlaylistEntries,
            max: limits.max_playlist_entries,
        });
    }
    Ok(())
}

const SELECT: &str = "SELECT id, owner_id, name, visibility, kind, revision, created_at, \
    updated_at, (SELECT count(*) FROM playlist_entries e WHERE e.playlist_id = p.id) \
    FROM playlists p";

fn from_row(row: &Row<'_>) -> Result<Playlist> {
    let id: String = row.get(0)?;
    let visibility = match row.get::<_, String>(3)?.as_str() {
        "private" => Visibility::Private,
        "unlisted" => Visibility::Unlisted,
        "public" => Visibility::Public,
        _ => return Err(Error::Corrupt("playlist visibility".into())),
    };
    let kind = match row.get::<_, String>(4)?.as_str() {
        "normal" => PlaylistKind::Normal,
        "favorites" => PlaylistKind::Favorites,
        _ => return Err(Error::Corrupt("playlist kind".into())),
    };
    Ok(Playlist {
        id: id
            .parse()
            .map_err(|_| Error::Corrupt("playlist id".into()))?,
        owner_id: row.get::<_, i64>(1)?.cast_unsigned(),
        name: row.get(2)?,
        visibility,
        kind,
        revision: db_u64(row.get(5)?, "revision")?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        entry_count: usize::try_from(row.get::<_, i64>(8)?)
            .map_err(|_| Error::Corrupt("entry count".into()))?,
    })
}

fn find(
    tx: &Transaction<'_>,
    condition: &str,
    values: impl rusqlite::Params,
) -> Result<Option<Playlist>> {
    tx.query_row(&format!("{SELECT} WHERE {condition}"), values, |row| {
        Ok(from_row(row))
    })
    .optional()?
    .transpose()
}

fn by_id(tx: &Transaction<'_>, id: PlaylistId) -> Result<Option<Playlist>> {
    find(tx, "id = ?1", [id.to_string()])
}

fn by_name(tx: &Transaction<'_>, owner: u64, name: &str) -> Result<Option<Playlist>> {
    find(
        tx,
        "owner_id = ?1 AND name_key = ?2 AND kind = 'normal'",
        params![db_id(owner), name_key(name)],
    )
}

fn require(tx: &Transaction<'_>, id: PlaylistId) -> Result<Playlist> {
    by_id(tx, id)?.ok_or(Error::NotFound("playlist"))
}

/// Access check for reading. Missing and hidden are indistinguishable.
fn visible(tx: &Transaction<'_>, viewer: u64, reference: &PlaylistRef) -> Result<Playlist> {
    let (found, by_identifier) = match reference {
        PlaylistRef::Id(id) => (by_id(tx, *id)?, true),
        PlaylistRef::Name { owner, name } => (by_name(tx, *owner, name)?, false),
    };
    found
        .filter(|p| {
            p.owner_id == viewer
                || match p.visibility {
                    Visibility::Public => true,
                    Visibility::Unlisted => by_identifier,
                    Visibility::Private => false,
                }
        })
        .ok_or(Error::NotFound("playlist"))
}

/// Access check for changing.
fn owned(tx: &Transaction<'_>, actor: u64, id: PlaylistId) -> Result<Playlist> {
    let playlist = visible(tx, actor, &PlaylistRef::Id(id))?;
    if playlist.owner_id != actor {
        return Err(Error::Forbidden);
    }
    Ok(playlist)
}

/// [`owned`], for operations that favorites do not allow.
fn manageable(tx: &Transaction<'_>, actor: u64, id: PlaylistId) -> Result<Playlist> {
    let playlist = owned(tx, actor, id)?;
    if playlist.kind == PlaylistKind::Favorites {
        return Err(Error::FavoritesProtected);
    }
    Ok(playlist)
}

fn owned_at(tx: &Transaction<'_>, actor: u64, id: PlaylistId, revision: u64) -> Result<Playlist> {
    let playlist = owned(tx, actor, id)?;
    if playlist.revision != revision {
        return Err(Error::Conflict {
            current_revision: playlist.revision,
        });
    }
    Ok(playlist)
}

fn entries(
    tx: &Transaction<'_>,
    id: PlaylistId,
    offset: usize,
    limit: Option<usize>,
) -> Result<Vec<Entry>> {
    let mut statement = tx.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM playlist_entries WHERE playlist_id = ?1
         ORDER BY position LIMIT ?2 OFFSET ?3"
    ))?;
    // SQLite treats a negative LIMIT as unlimited.
    let limit = limit.map_or(Ok(-1), |l| db_i64(l as u64, "limit"))?;
    let mut rows = statement.query(params![
        id.to_string(),
        limit,
        db_i64(offset as u64, "offset")?
    ])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(Entry::from_row(row, 0)?);
    }
    Ok(out)
}

/// Inserts `new` after position `after`.
fn insert_entries(tx: &Transaction<'_>, id: PlaylistId, after: usize, new: &[Entry]) -> Result<()> {
    let mut statement = tx.prepare_cached(&format!(
        "INSERT INTO playlist_entries (playlist_id, position, {COLUMNS})
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
    ))?;
    let id = id.to_string();
    for (index, entry) in new.iter().enumerate() {
        let position = db_i64((after + index + 1) as u64, "position")?;
        let mut values: Vec<Value> = vec![id.clone().into(), position.into()];
        values.extend(entry.column_values()?);
        statement.execute(params_from_iter(values))?;
    }
    Ok(())
}

fn replace_entries(tx: &Transaction<'_>, id: PlaylistId, new: &[Entry]) -> Result<()> {
    tx.execute(
        "DELETE FROM playlist_entries WHERE playlist_id = ?1",
        [id.to_string()],
    )?;
    insert_entries(tx, id, 0, new)
}

/// Bumps the revision and returns the updated row.
fn touch(tx: &Transaction<'_>, id: PlaylistId) -> Result<Playlist> {
    tx.execute(
        "UPDATE playlists SET revision = revision + 1, updated_at = ?2 WHERE id = ?1",
        params![id.to_string(), now_unix()],
    )?;
    require(tx, id)
}

pub(crate) fn name_taken(tx: &Transaction<'_>, owner: u64, name: &str) -> Result<bool> {
    Ok(by_name(tx, owner, name)?.is_some())
}

pub(crate) fn normal_count(tx: &Transaction<'_>, owner: u64) -> Result<usize> {
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM playlists WHERE owner_id = ?1 AND kind = 'normal'",
        [db_id(owner)],
        |row| row.get(0),
    )?;
    usize::try_from(count).map_err(|_| Error::Corrupt("playlist count".into()))
}

fn insert_row(
    tx: &Transaction<'_>,
    owner: u64,
    name: &str,
    kind: &str,
    (created_at, updated_at): (i64, i64),
) -> Result<PlaylistId> {
    let id = PlaylistId(Uuid::new_v4());
    tx.execute(
        "INSERT INTO playlists
             (id, owner_id, name, name_key, visibility, kind, revision, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'private', ?5, 1, ?6, ?7)",
        params![
            id.to_string(),
            db_id(owner),
            name,
            name_key(name),
            kind,
            created_at,
            updated_at
        ],
    )?;
    Ok(id)
}

/// Creates a private playlist, enforcing name uniqueness, count and size
/// limits. `name` and `new` must already be validated.
pub(crate) fn create(
    tx: &Transaction<'_>,
    limits: &StoreLimits,
    owner: u64,
    name: &str,
    new: &[Entry],
    times: (i64, i64),
) -> Result<Playlist> {
    check_entry_limit(new.len(), limits)?;
    if name_taken(tx, owner, name)? {
        return Err(Error::NameTaken);
    }
    if normal_count(tx, owner)? >= limits.max_playlists_per_user {
        return Err(Error::LimitExceeded {
            kind: LimitKind::PlaylistsPerUser,
            max: limits.max_playlists_per_user,
        });
    }
    let id = insert_row(tx, owner, name, "normal", times)?;
    insert_entries(tx, id, 0, new)?;
    require(tx, id)
}

/// Zero-based index of a 1-based position.
fn index_of(position: usize, len: usize) -> Result<usize> {
    if position == 0 || position > len {
        return Err(Error::InvalidPosition { position, len });
    }
    Ok(position - 1)
}

impl Store {
    /// Creates a private playlist, optionally with initial entries.
    pub async fn create_playlist(
        &self,
        owner: u64,
        name: &str,
        initial: Vec<Entry>,
    ) -> Result<Playlist> {
        let limits = self.limits;
        let name = clean_name(name, &limits)?;
        validate_entries(&initial)?;
        self.write(move |tx| {
            let now = now_unix();
            create(tx, &limits, owner, &name, &initial, (now, now))
        })
        .await
    }

    /// The user's favorites list, created on first use. It does not count
    /// toward the playlist limit and stays private.
    pub async fn favorites(&self, owner: u64) -> Result<Playlist> {
        self.write(move |tx| {
            let condition = "owner_id = ?1 AND kind = 'favorites'";
            if let Some(found) = find(tx, condition, [db_id(owner)])? {
                return Ok(found);
            }
            let now = now_unix();
            let id = insert_row(tx, owner, FAVORITES_NAME, "favorites", (now, now))?;
            require(tx, id)
        })
        .await
    }

    /// Normal playlists of `owner` that `viewer` may see listed, by name.
    pub async fn list_playlists(&self, viewer: u64, owner: u64) -> Result<Vec<Playlist>> {
        self.read(move |tx| {
            let mut statement = tx.prepare(&format!(
                "{SELECT} WHERE owner_id = ?1 AND kind = 'normal'
                     AND (?2 OR visibility = 'public')
                 ORDER BY name_key"
            ))?;
            let mut rows = statement.query(params![db_id(owner), viewer == owner])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(from_row(row)?);
            }
            Ok(out)
        })
        .await
    }

    pub async fn get_playlist(&self, viewer: u64, reference: PlaylistRef) -> Result<Playlist> {
        self.read(move |tx| visible(tx, viewer, &reference)).await
    }

    /// The playlist and all of its entries from one snapshot.
    pub async fn load_playlist(
        &self,
        viewer: u64,
        reference: PlaylistRef,
    ) -> Result<(Playlist, Vec<Entry>)> {
        self.read(move |tx| {
            let playlist = visible(tx, viewer, &reference)?;
            let all = entries(tx, playlist.id, 0, None)?;
            Ok((playlist, all))
        })
        .await
    }

    /// One page of entries; `page` is 1-based.
    pub async fn playlist_page(
        &self,
        viewer: u64,
        reference: PlaylistRef,
        page: usize,
        per_page: usize,
    ) -> Result<(Playlist, Page<Entry>)> {
        self.read(move |tx| {
            let playlist = visible(tx, viewer, &reference)?;
            let (offset, total_pages) = page_bounds(playlist.entry_count, page, per_page)?;
            let page = Page {
                items: entries(tx, playlist.id, offset, Some(per_page))?,
                page,
                per_page,
                total_items: playlist.entry_count,
                total_pages,
            };
            Ok((playlist, page))
        })
        .await
    }

    pub async fn delete_playlist(&self, actor: u64, id: PlaylistId) -> Result<()> {
        self.write(move |tx| {
            manageable(tx, actor, id)?;
            tx.execute("DELETE FROM playlists WHERE id = ?1", [id.to_string()])?;
            Ok(())
        })
        .await
    }

    pub async fn rename_playlist(
        &self,
        actor: u64,
        id: PlaylistId,
        name: &str,
    ) -> Result<Playlist> {
        let name = clean_name(name, &self.limits)?;
        self.write(move |tx| {
            manageable(tx, actor, id)?;
            if by_name(tx, actor, &name)?.is_some_and(|other| other.id != id) {
                return Err(Error::NameTaken);
            }
            tx.execute(
                "UPDATE playlists SET name = ?2, name_key = ?3 WHERE id = ?1",
                params![id.to_string(), name, name_key(&name)],
            )?;
            touch(tx, id)
        })
        .await
    }

    pub async fn set_playlist_visibility(
        &self,
        actor: u64,
        id: PlaylistId,
        visibility: Visibility,
    ) -> Result<Playlist> {
        self.write(move |tx| {
            manageable(tx, actor, id)?;
            tx.execute(
                "UPDATE playlists SET visibility = ?2 WHERE id = ?1",
                params![id.to_string(), visibility.key()],
            )?;
            touch(tx, id)
        })
        .await
    }

    /// Appends entries; all or nothing.
    pub async fn add_entries(
        &self,
        actor: u64,
        id: PlaylistId,
        new: Vec<Entry>,
    ) -> Result<Playlist> {
        if new.is_empty() {
            return Err(Error::invalid("no entries to add"));
        }
        validate_entries(&new)?;
        let limits = self.limits;
        self.write(move |tx| {
            let playlist = owned(tx, actor, id)?;
            check_entry_limit(playlist.entry_count.saturating_add(new.len()), &limits)?;
            insert_entries(tx, id, playlist.entry_count, &new)?;
            touch(tx, id)
        })
        .await
    }

    /// Removes 1-based positions; every position is validated before any
    /// change. Duplicates are ignored. Returns the number removed.
    pub async fn remove_entries(
        &self,
        actor: u64,
        id: PlaylistId,
        expected_revision: u64,
        positions: Vec<usize>,
    ) -> Result<(Playlist, usize)> {
        let positions: BTreeSet<usize> = positions.into_iter().collect();
        if positions.is_empty() {
            return Err(Error::invalid("no positions to remove"));
        }
        self.write(move |tx| {
            let playlist = owned_at(tx, actor, id, expected_revision)?;
            for &position in &positions {
                index_of(position, playlist.entry_count)?;
            }
            let kept: Vec<Entry> = entries(tx, id, 0, None)?
                .into_iter()
                .enumerate()
                .filter(|(index, _)| !positions.contains(&(index + 1)))
                .map(|(_, entry)| entry)
                .collect();
            replace_entries(tx, id, &kept)?;
            Ok((touch(tx, id)?, positions.len()))
        })
        .await
    }

    /// Moves the entry at `from` so that it ends up at `to` (both 1-based).
    pub async fn move_entry(
        &self,
        actor: u64,
        id: PlaylistId,
        expected_revision: u64,
        from: usize,
        to: usize,
    ) -> Result<Playlist> {
        self.write(move |tx| {
            let playlist = owned_at(tx, actor, id, expected_revision)?;
            let from = index_of(from, playlist.entry_count)?;
            let to = index_of(to, playlist.entry_count)?;
            let mut all = entries(tx, id, 0, None)?;
            let moved = all.remove(from);
            all.insert(to, moved);
            replace_entries(tx, id, &all)?;
            touch(tx, id)
        })
        .await
    }

    pub async fn swap_entries(
        &self,
        actor: u64,
        id: PlaylistId,
        expected_revision: u64,
        first: usize,
        second: usize,
    ) -> Result<Playlist> {
        self.write(move |tx| {
            let playlist = owned_at(tx, actor, id, expected_revision)?;
            let first = index_of(first, playlist.entry_count)?;
            let second = index_of(second, playlist.entry_count)?;
            let mut all = entries(tx, id, 0, None)?;
            all.swap(first, second);
            replace_entries(tx, id, &all)?;
            touch(tx, id)
        })
        .await
    }

    /// Shuffles the stored order (unbiased Fisher-Yates).
    pub async fn shuffle_playlist(&self, actor: u64, id: PlaylistId) -> Result<Playlist> {
        self.write(move |tx| {
            owned(tx, actor, id)?;
            let mut all = entries(tx, id, 0, None)?;
            all.shuffle(&mut rand::rng());
            replace_entries(tx, id, &all)?;
            touch(tx, id)
        })
        .await
    }

    /// Removes each entry that is the [same recording](Entry::same_recording) as
    /// an earlier one. The comparison runs off the database thread; a concurrent change yields
    /// [`Error::Conflict`].
    pub async fn deduplicate_playlist(
        &self,
        actor: u64,
        id: PlaylistId,
    ) -> Result<(Playlist, usize)> {
        let (playlist, all) = self
            .read(move |tx| {
                let playlist = owned(tx, actor, id)?;
                let all = entries(tx, id, 0, None)?;
                Ok((playlist, all))
            })
            .await?;
        let total = all.len();
        let kept = tokio::task::spawn_blocking(move || {
            let mut recordings: Vec<Recording> = Vec::with_capacity(all.len());
            let mut kept = all;
            kept.retain(|entry| {
                let recording = Recording::new(entry);
                let new = !recordings.iter().any(|first| first.is_same(&recording));
                if new {
                    recordings.push(recording);
                }
                new
            });
            kept
        })
        .await
        .map_err(|_| Error::invalid("deduplication was interrupted"))?;
        let removed = total - kept.len();
        if removed == 0 {
            return Ok((playlist, 0));
        }
        self.write(move |tx| {
            owned_at(tx, actor, id, playlist.revision)?;
            replace_entries(tx, id, &kept)?;
            Ok((touch(tx, id)?, removed))
        })
        .await
    }

    /// Copies a visible playlist into a new private playlist of `actor`. The
    /// name defaults to the source name.
    pub async fn clone_playlist(
        &self,
        actor: u64,
        source: PlaylistRef,
        name: Option<&str>,
    ) -> Result<Playlist> {
        let limits = self.limits;
        let name = name.map(|n| clean_name(n, &limits)).transpose()?;
        self.write(move |tx| {
            let original = visible(tx, actor, &source)?;
            let copied = entries(tx, original.id, 0, None)?;
            let name = name.unwrap_or(original.name);
            let now = now_unix();
            create(tx, &limits, actor, &name, &copied, (now, now))
        })
        .await
    }
}
