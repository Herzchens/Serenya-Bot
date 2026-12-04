//! The songbird implementation of [`Voice`].

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serenity::model::id::GuildId;
use songbird::driver::Bitrate;
use songbird::input::Input;
use songbird::tracks::{Track, TrackHandle};
use songbird::{Call, Songbird};
use tokio::sync::Mutex;

use super::{Playing, Voice};

pub struct SongbirdVoice {
    manager: Arc<Songbird>,
    guild: GuildId,
}

impl SongbirdVoice {
    pub fn new(manager: Arc<Songbird>, guild: GuildId) -> Self {
        Self { manager, guild }
    }

    fn call(&self) -> Option<Arc<Mutex<Call>>> {
        self.manager.get(self.guild)
    }
}

struct Handle(Option<TrackHandle>);

impl Playing for Handle {
    fn set_paused(&self, paused: bool) {
        let Some(track) = &self.0 else {
            return;
        };
        let result = if paused { track.pause() } else { track.play() };
        // The track already ended; its pipeline reports that itself.
        if let Err(error) = result {
            tracing::debug!(%error, "track no longer controllable");
        }
    }
}

impl Voice for SongbirdVoice {
    fn play(&self, input: Input, paused: bool, bitrate: u32) -> BoxFuture<'_, Box<dyn Playing>> {
        Box::pin(async move {
            let Some(call) = self.call() else {
                // Dropping the input stops its pipeline.
                return Box::new(Handle(None)) as Box<dyn Playing>;
            };
            let mut call = call.lock().await;
            call.set_bitrate(Bitrate::Bits(i32::try_from(bitrate).unwrap_or(i32::MAX)));
            let track = Track::from(input);
            let track = if paused { track.pause() } else { track };
            Box::new(Handle(Some(call.play_only(track))))
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(call) = self.call() {
                call.lock().await.stop();
            }
        })
    }

    fn disconnect(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.call().is_some()
                && let Err(error) = self.manager.remove(self.guild).await
            {
                tracing::warn!(%error, "cannot leave voice");
            }
        })
    }
}
