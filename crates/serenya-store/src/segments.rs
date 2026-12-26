//! What SponsorBlock said about YouTube videos, kept for a while.

use rusqlite::{OptionalExtension, params};

use crate::db::Store;
use crate::error::Result;
use crate::types::now_unix;

/// Videos remembered, at some hundred bytes each. The oldest answers go first.
const KEPT: i64 = 20_000;

/// An answer and when it was given, in Unix seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownSegments {
    pub found: String,
    pub asked_at: i64,
}

impl Store {
    pub async fn segments(&self, video: String) -> Result<Option<KnownSegments>> {
        self.read(move |tx| {
            let mut statement =
                tx.prepare_cached("SELECT found, asked_at FROM segments WHERE video_id = ?1")?;
            let row = statement.query_row([video], |row| {
                Ok(KnownSegments {
                    found: row.get(0)?,
                    asked_at: row.get(1)?,
                })
            });
            Ok(row.optional()?)
        })
        .await
    }

    /// Replaces what was known about `video`.
    pub async fn keep_segments(&self, video: String, found: String) -> Result<()> {
        self.keep_segments_of(video, found, now_unix(), KEPT).await
    }

    async fn keep_segments_of(
        &self,
        video: String,
        found: String,
        asked_at: i64,
        kept: i64,
    ) -> Result<()> {
        self.write_soon(move |tx| {
            tx.execute(
                "INSERT OR REPLACE INTO segments (video_id, found, asked_at) VALUES (?1, ?2, ?3)",
                params![video, found, asked_at],
            )?;
            tx.execute(
                "DELETE FROM segments WHERE video_id IN (
                     SELECT video_id FROM segments ORDER BY asked_at DESC LIMIT -1 OFFSET ?1)",
                [kept],
            )?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::StoreLimits;

    #[tokio::test]
    async fn answers_are_replaced_and_the_oldest_forgotten() {
        let store = Store::open_in_memory(StoreLimits::default()).await.unwrap();
        for (video, found, at) in [("a", "1", 1), ("b", "2", 2), ("a", "3", 3), ("c", "4", 4)] {
            let kept = store.keep_segments_of(video.into(), found.into(), at, 2);
            kept.await.unwrap();
        }
        let known = async |video: &str| store.segments(video.into()).await.unwrap();
        let answer = |found: &str, asked_at| {
            Some(KnownSegments {
                found: found.into(),
                asked_at,
            })
        };
        assert_eq!(known("a").await, answer("3", 3));
        assert_eq!(known("b").await, None);
        assert_eq!(known("c").await, answer("4", 4));
        store.keep_segments("b".into(), "5".into()).await.unwrap();
        assert!(known("b").await.unwrap().asked_at > 1_700_000_000);
    }
}
