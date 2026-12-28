//! Private, bounded listening history.

use rusqlite::types::Value;
use rusqlite::{OptionalExtension, Transaction, params, params_from_iter};

use crate::db::Store;
use crate::entry::{COLUMNS, Entry};
use crate::error::{Error, Result};
use crate::types::{Page, db_i64, db_id, now_unix, page_bounds};
use crate::user;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryItem {
    /// Stays the same while newer entries change the position.
    pub id: i64,
    /// 1 is the most recent.
    pub position: usize,
    /// Unix seconds.
    pub played_at: i64,
    pub entry: Entry,
}

fn count(tx: &Transaction<'_>, user_id: u64) -> Result<usize> {
    let total: i64 = tx.query_row(
        "SELECT count(*) FROM history WHERE user_id = ?1",
        [db_id(user_id)],
        |row| row.get(0),
    )?;
    usize::try_from(total).map_err(|_| Error::Corrupt("history size".into()))
}

fn items(
    tx: &Transaction<'_>,
    user_id: u64,
    offset: usize,
    limit: usize,
) -> Result<Vec<HistoryItem>> {
    let mut statement = tx.prepare_cached(&format!(
        "SELECT id, played_at, {COLUMNS} FROM history WHERE user_id = ?1
         ORDER BY id DESC LIMIT ?2 OFFSET ?3"
    ))?;
    let mut rows = statement.query(params![
        db_id(user_id),
        db_i64(limit as u64, "page size")?,
        db_i64(offset as u64, "offset")?,
    ])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        out.push(HistoryItem {
            position: offset + out.len() + 1,
            id: row.get(0)?,
            played_at: row.get(1)?,
            entry: Entry::from_row(row, 2)?,
        });
    }
    Ok(out)
}

impl Store {
    /// Records a requested track that actually played and prunes the oldest
    /// entries over the cap. Returns `false` when the user disabled history.
    pub async fn add_history(&self, user_id: u64, entry: Entry) -> Result<bool> {
        entry.validate()?;
        let cap = db_i64(self.limits.history_per_user as u64, "history cap")?;
        self.write_soon(move |tx| {
            if user::load(tx, user_id)?.is_some_and(|s| !s.history_enabled) {
                return Ok(false);
            }
            let mut values: Vec<Value> = vec![db_id(user_id).into(), now_unix().into()];
            values.extend(entry.column_values()?);
            tx.execute(
                &format!(
                    "INSERT INTO history (user_id, played_at, {COLUMNS})
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
                ),
                params_from_iter(values),
            )?;
            tx.execute(
                "DELETE FROM history WHERE user_id = ?1 AND id <= (
                     SELECT id FROM history WHERE user_id = ?1
                     ORDER BY id DESC LIMIT 1 OFFSET ?2)",
                params![db_id(user_id), cap],
            )?;
            Ok(true)
        })
        .await
    }

    /// Newest first; `page` is 1-based.
    pub async fn history_page(
        &self,
        user_id: u64,
        page: usize,
        per_page: usize,
    ) -> Result<Page<HistoryItem>> {
        self.read(move |tx| {
            let total_items = count(tx, user_id)?;
            let (offset, total_pages) = page_bounds(total_items, page, per_page)?;
            Ok(Page {
                items: items(tx, user_id, offset, per_page)?,
                page,
                per_page,
                total_items,
                total_pages,
            })
        })
        .await
    }

    /// The entry at `position` (1 = newest).
    pub async fn history_get(&self, user_id: u64, position: usize) -> Result<HistoryItem> {
        self.read(move |tx| {
            let len = count(tx, user_id)?;
            let invalid = || Error::InvalidPosition { position, len };
            if position == 0 || position > len {
                return Err(invalid());
            }
            items(tx, user_id, position - 1, 1)?
                .pop()
                .ok_or_else(invalid)
        })
        .await
    }

    /// The entry `id` of the history of `user_id`, wherever it stands by now.
    pub async fn history_entry(&self, user_id: u64, id: i64) -> Result<Option<Entry>> {
        self.read(move |tx| {
            tx.prepare_cached(&format!(
                "SELECT {COLUMNS} FROM history WHERE user_id = ?1 AND id = ?2"
            ))?
            .query_row(params![db_id(user_id), id], |row| {
                Ok(Entry::from_row(row, 0))
            })
            .optional()?
            .transpose()
        })
        .await
    }

    /// Returns the number of removed entries.
    pub async fn clear_history(&self, user_id: u64) -> Result<usize> {
        self.write(move |tx| {
            Ok(tx.execute("DELETE FROM history WHERE user_id = ?1", [db_id(user_id)])?)
        })
        .await
    }
}
