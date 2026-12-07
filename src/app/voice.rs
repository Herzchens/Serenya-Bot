//! What happens to the bot's voice connection outside of commands.

use super::App;
use crate::session::actor::SessionHandle;
use crate::session::state::Departure;

impl App {
    /// The session of `guild` and the channel it believes it is in.
    async fn connected(&self, guild: u64) -> Option<(SessionHandle, u64)> {
        let session = self.session(guild).await?;
        let channel = session.run(|s, _| s.channel).await.ok()??;
        Some((session, channel))
    }

    /// Someone entered or left a voice channel of `guild`.
    pub async fn listeners_changed(&self, guild: u64) {
        let Some((session, channel)) = self.connected(guild).await else {
            return;
        };
        let presence = self.platform.listeners(guild, channel);
        // A closed session has nobody left to inform.
        let _ = session
            .run(move |state, position| state.on_presence(presence, position))
            .await;
    }

    /// The voice driver gave up on the connection in `guild`.
    pub async fn voice_lost(&self, guild: u64) {
        if let Some(session) = self.session(guild).await {
            // A closed session has nobody left to inform.
            let _ = session.run(|state, _| state.on_voice_lost()).await;
        }
    }

    /// The bot was removed from `guild`: nothing of its session can go on.
    pub async fn guild_removed(&self, guild: u64) {
        if let Some(session) = self.session(guild).await {
            tracing::info!(
                guild_id = guild,
                "removed from a server; ending its session"
            );
            session.close().await;
            self.platform.voice(guild).disconnect().await;
        }
    }

    /// Discord reports that the bot left voice in `guild`.
    pub fn bot_left(&self, guild: u64) {
        if let Some(left) = self.rejoining().get(&guild) {
            // Kept as a permit if `reconnect` is not waiting yet.
            left.notify_one();
        }
    }

    /// The bot itself is now in `channel`, or in none.
    pub async fn bot_voice(&self, guild: u64, channel: Option<u64>) {
        let Some((session, current)) = self.connected(guild).await else {
            return;
        };
        match channel {
            Some(channel) if channel == current => {}
            // Moved by an administrator; follow.
            Some(channel) => {
                let _ = session.run(move |state, _| state.on_moved(channel)).await;
                self.listeners_changed(guild).await;
            }
            // `reconnect` leaves on purpose.
            None if self.rejoining().contains_key(&guild) => {}
            None => {
                let _ = session
                    .run(|state, _| state.on_disconnected(Departure::Removed))
                    .await;
                self.platform.voice(guild).disconnect().await;
            }
        }
    }

    pub async fn server_muted(&self, guild: u64, muted: bool) {
        if let Some(session) = self.session(guild).await {
            let _ = session
                .run(move |state, _| state.on_server_mute(muted))
                .await;
        }
    }

    /// Ends every session and leaves voice, before the process exits.
    pub async fn shutdown(&self) {
        let mut told = false;
        for (guild, session) in self.sessions().await {
            // A closed session has nobody left to inform.
            told |= session
                .run(|state, _| state.on_shutdown())
                .await
                .unwrap_or(false);
            session.close().await;
            self.platform.voice(guild).disconnect().await;
        }
        if told {
            // Posting does not report back; give it a moment before exiting.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}
