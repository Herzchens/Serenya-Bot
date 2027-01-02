//! What happens to the bot's voice connection outside of commands.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use futures_util::future::join_all;
use serenya_store::{Station, Stay};
use tokio::sync::Notify;

use super::App;
use crate::domain::queue::NewEntry;
use crate::session::actor::{SessionClosed, SessionHandle};
use crate::session::quality::Sample;
use crate::session::state::Departure;
use crate::tr;

/// How long a rejoin waits for Discord to report that the bot left.
const DEPARTURE_TIMEOUT: Duration = Duration::from_secs(5);

/// Channels joined at once after a start or an outage.
const JOINS: usize = 4;

/// Waits between the attempts to go back to a 24/7 channel after a start: from
/// ten seconds to ten minutes, for over an hour. A voice server that does not
/// answer is back by then, and a channel that is closed to the bot stays closed.
pub fn return_waits() -> impl Iterator<Item = Duration> {
    (0..12).map(|n| Duration::from_secs((10 << n).min(600)))
}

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

    /// The voice driver gave up on the connection in `guild`. Joins again, and
    /// returns when that worked or there is no point in going on.
    pub async fn voice_lost(&self, guild: u64) {
        if self.note_voice_lost(guild).await {
            self.repair_voice(guild).await;
        }
    }

    /// The first half of [`Self::voice_lost`], which takes no time. True when
    /// the caller is to do the second.
    pub async fn note_voice_lost(&self, guild: u64) -> bool {
        let Some(session) = self.session(guild).await else {
            return false;
        };
        // A closed session has nothing left to repair.
        matches!(session.run(|s, _| s.on_voice_lost()).await, Ok(true))
    }

    /// Joins again, unless Discord gives the bot another connection meanwhile.
    pub async fn repair_voice(&self, guild: u64) {
        let Some(session) = self.session(guild).await else {
            return;
        };
        while let Ok(Some(wait)) = session.run(|s, _| s.next_repair(Instant::now())).await {
            tokio::time::sleep(wait).await;
            let _moving = session.moving().await;
            // A command may have joined or left while this one waited.
            let lost = session
                .run(|s, _| s.channel.is_some() && s.voice_lost)
                .await;
            if matches!(lost, Ok(true)) {
                match self.rejoin_held(&session, guild).await {
                    Ok(()) => tracing::info!(guild_id = guild, "voice connection repaired"),
                    Err(error) => {
                        tracing::warn!(guild_id = guild, %error, "cannot repair the voice connection");
                    }
                }
            }
        }
    }

    /// The voice server in `guild` has answered a heartbeat, or has not.
    pub async fn voice_heartbeat(&self, guild: u64, sample: Sample) {
        if let Some(session) = self.session(guild).await {
            // A closed session has no listeners to tell.
            let _ = session.heartbeat(sample).await;
        }
    }

    /// The voice server of `guild` missed this share of the packets.
    pub async fn voice_loss(&self, guild: u64, share: f32) {
        if let Some(session) = self.session(guild).await {
            // A closed session has no listeners to tell.
            let _ = session.post(move |s, _| s.on_loss(share)).await;
        }
    }

    /// The voice driver of `guild` reached a voice server, maybe another one.
    /// Nothing is left to repair.
    pub async fn voice_restored(&self, guild: u64) {
        if let Some(session) = self.session(guild).await {
            // A closed session has no connection.
            let _ = session.run(|s, _| s.on_voice_restored()).await;
        }
    }

    /// The bot was removed from `guild`: nothing of its session can go on.
    pub async fn guild_removed(&self, guild: u64) {
        // Taken out, not only closed: the server is not coming back to it.
        let removed = self.sessions.lock().await.remove(&guild);
        self.panels().remove(&guild);
        self.joined_under().remove(&guild);
        self.forget_stay(guild).await;
        if let Some(session) = removed.filter(|s| !s.is_closed()) {
            tracing::info!(
                guild_id = guild,
                "removed from a server; ending its session"
            );
            session.close().await;
            self.forget_controls(guild);
            self.platform.voice(guild).disconnect().await;
            self.services.left.notify_one();
        }
    }

    /// Discord reports that the bot left voice in `guild`.
    pub fn bot_left(&self, guild: u64) {
        if let Some(left) = self.rejoining().get(&guild) {
            // Kept as a permit if `reconnect` is not waiting yet.
            left.notify_one();
        }
    }

    /// Whether a report that the bot left says nothing about its session: it is
    /// to join again, now or once the gateway is back.
    fn is_expected_to_leave(&self, guild: u64) -> bool {
        self.rejoining().contains_key(&guild) || self.suspended().contains(&guild)
    }

    /// The bot itself is now in `channel`, or in none.
    pub async fn bot_voice(&self, guild: u64, channel: Option<u64>) {
        let Some((session, current)) = self.connected(guild).await else {
            // It left on its own, and that is all the session was for.
            if channel.is_none() && !self.is_expected_to_leave(guild) {
                self.discard_unused(guild).await;
            }
            return;
        };
        match channel {
            Some(channel) if channel == current => {}
            // Moved by an administrator; follow.
            Some(channel) => {
                let by_hand = !session.is_moving();
                let _ = session.run(move |state, _| state.on_moved(channel)).await;
                self.listeners_changed(guild).await;
                if by_hand {
                    self.hand_over(&session, guild, current).await;
                }
                self.note_stay(guild, None).await;
            }
            // `reconnect` leaves on purpose.
            None if self.is_expected_to_leave(guild) => {}
            // The end of the old session, told late: nobody removed the bot.
            None if self.is_of_an_old_session(guild) => {
                drop(session);
                self.voice_lost(guild).await;
            }
            None => {
                let _ = session
                    .run(|state, _| state.on_disconnected(Departure::Removed))
                    .await;
                self.platform.voice(guild).disconnect().await;
                self.note_stay(guild, None).await;
                drop(session);
                self.discard_unused(guild).await;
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

    /// The gateway connection is gone. Sessions and queues stay as they are;
    /// what Discord now says about our own voice state is not a removal.
    pub async fn gateway_lost(&self) {
        for (guild, session) in self.sessions().await {
            if !matches!(session.run(|s, _| s.channel).await, Ok(Some(_))) {
                continue;
            }
            let mut suspended = self.suspended();
            if !suspended.contains(&guild) {
                suspended.push(guild);
            }
        }
    }

    /// The gateway is back: joins voice again and plays on.
    pub async fn restore_voice(&self) {
        let suspended = self.suspended().clone();
        // Leaving and joining takes a second or two, and the last of many
        // servers is not to wait for all the others.
        futures_util::stream::iter(suspended)
            .for_each_concurrent(JOINS, |guild| async move {
                let restored = match self.session(guild).await {
                    Some(session) => self.rejoin(&session, guild).await,
                    None => Ok(()),
                };
                self.suspended().retain(|known| *known != guild);
                if let Err(error) = restored {
                    tracing::warn!(guild_id = guild, %error, "cannot restore the voice connection");
                    self.voice_lost(guild).await;
                }
            })
            .await;
    }

    /// Joins voice and notes the gateway session that this belongs to.
    pub(super) async fn join_voice(&self, guild: u64, channel: u64) -> Result<(), String> {
        for _ in 0..2 {
            // Read first: a session that ends meanwhile takes the join with it.
            let under = self.gateway_sessions.load(Ordering::SeqCst);
            self.platform.join(guild, channel).await?;
            self.joined_under().insert(guild, under);
            let out = self.platform.standing(guild) == Some(None);
            if !(out && self.is_of_an_old_session(guild)) {
                return Ok(());
            }
        }
        Err(tr!("playback.join_interrupted"))
    }

    /// Tells the session that the bot has come to `channel`, where nobody is
    /// left to look after it if the session has ended on the way. False if the
    /// bot was taken out again before the session could know that it was there.
    pub(super) async fn arrived(
        &self,
        session: &SessionHandle,
        guild: u64,
        channel: u64,
        afresh: bool,
    ) -> Result<bool, SessionClosed> {
        let presence = self.platform.listeners(guild, channel);
        let told = session
            .run(move |state, position| {
                if afresh {
                    state.reset();
                }
                state.on_connected(channel);
                state.on_presence(presence, position);
            })
            .await;
        if told.is_err() {
            self.leave_if_unwanted(guild).await;
        }
        told?;
        // Whoever asked for the join is told by their answer.
        Ok(self
            .is_still_there(session, guild, channel, Departure::Left)
            .await)
    }

    /// What Discord said about the bot while it was joining found a session
    /// that was in no channel, and was lost. Looks again at where the bot is.
    async fn is_still_there(
        &self,
        session: &SessionHandle,
        guild: u64,
        channel: u64,
        departure: Departure,
    ) -> bool {
        match self.platform.standing(guild) {
            // It went with the gateway session. Whoever brings the others back
            // finds this one in its channel by now.
            Some(None) if self.is_of_an_old_session(guild) => true,
            Some(None) => {
                tracing::info!(guild_id = guild, "taken out of voice while joining");
                // A closed session is in no channel either.
                let _ = session
                    .run(move |state, _| state.on_disconnected(departure))
                    .await;
                self.platform.voice(guild).disconnect().await;
                self.note_stay(guild, None).await;
                false
            }
            Some(Some(other)) if other != channel => {
                // A closed session has nobody to follow.
                let _ = session.run(move |state, _| state.on_moved(other)).await;
                self.listeners_changed(guild).await;
                self.note_stay(guild, None).await;
                true
            }
            _ => true,
        }
    }

    async fn leave_if_unwanted(&self, guild: u64) {
        if self.connected(guild).await.is_none() {
            tracing::info!(
                guild_id = guild,
                "leaving again: nobody wants the bot there"
            );
            self.platform.voice(guild).disconnect().await;
        }
    }

    /// Whether Discord is about to end the voice in `guild`, or just did,
    /// because it belongs to a gateway session that is gone.
    fn is_of_an_old_session(&self, guild: u64) -> bool {
        let now = self.gateway_sessions.load(Ordering::SeqCst);
        let under = self.joined_under().get(&guild).copied();
        under.is_some_and(|under| under != now)
    }

    /// Discord gave the account a new gateway session instead of going on with
    /// the one before.
    pub fn new_gateway_session(&self) {
        self.gateway_sessions.fetch_add(1, Ordering::SeqCst);
    }

    /// The gateway is back. Joins again where every attempt has failed without
    /// it, and where voice belongs to an old gateway session: that may still
    /// play, but Discord will end it.
    pub async fn renew_voice(&self) {
        let mut lost = Vec::new();
        for (guild, session) in self.sessions().await {
            let old = self.is_of_an_old_session(guild);
            if self.is_expected_to_leave(guild) {
                continue;
            }
            let wanted = session.run(move |s, _| s.on_gateway_back(old)).await;
            if matches!(wanted, Ok(true)) {
                tracing::warn!(guild_id = guild, old, "joining voice again");
                lost.push(guild);
            }
        }
        futures_util::future::join_all(lost.into_iter().map(|guild| self.voice_lost(guild))).await;
    }

    /// Writes down where the bot is for the next start, if it is to stay there.
    /// `text_channel` is where a command asked for it.
    pub(super) async fn note_stay(&self, guild: u64, text_channel: Option<u64>) {
        let place = match self.session(guild).await {
            Some(session) => session
                .run(|state, _| state.channel.filter(|_| state.stay_247))
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let Some(channel) = place else {
            return self.forget_stay(guild).await;
        };
        let application = self.platform.application_id();
        let store = &self.services.store;
        if let Err(error) = store
            .set_stay(application, guild, channel, text_channel)
            .await
        {
            tracing::warn!(guild_id = guild, %error, "cannot remember the 24/7 channel");
        }
        // One that already plays when the mode is switched on had no place to be
        // written to until now.
        if text_channel.is_some()
            && let Some(session) = self.session(guild).await
        {
            // A session that has ended has neither.
            let _ = session
                .run(|state, _| {
                    state.tell_station();
                    state.tell_volume();
                })
                .await;
        }
    }

    /// The bot was taken out of `channel`. If it was there around the clock,
    /// another account that is free goes on with that, and this one is free to
    /// leave once it is done where it is now.
    async fn hand_over(&self, session: &SessionHandle, guild: u64, channel: u64) {
        if !matches!(session.run(|s, _| s.stay_247).await, Ok(true)) {
            return;
        }
        let application = self.platform.application_id();
        let store = &self.services.store;
        let stay = match store.stays(application).await {
            Ok(stays) => stays
                .into_iter()
                .find(|s| (s.guild, s.channel) == (guild, channel)),
            Err(error) => {
                tracing::warn!(guild_id = guild, %error, "cannot read the 24/7 channels");
                None
            }
        };
        let Some(stay) = stay else {
            return;
        };
        let Some(other) = self.platform.stand_in(guild, channel) else {
            return;
        };
        if let Err(error) = other.take_over(stay).await {
            tracing::warn!(guild_id = guild, %error, "no other account can take the 24/7 channel");
            return;
        }
        if let Err(error) = store.set_stay_mode(application, guild, false).await {
            tracing::warn!(guild_id = guild, %error, "cannot switch 24/7 mode off");
            return;
        }
        let name = crate::ui::reply::escape(&other.platform.account_name());
        // A closed session has nobody left to tell.
        let _ = session
            .run(move |state, _| state.on_relieved(channel, &name))
            .await;
    }

    /// Goes where another account was around the clock, and stays there.
    async fn take_over(&self, stay: Stay) -> Result<(), String> {
        let (guild, channel, text_channel) = (stay.guild, stay.channel, stay.text_channel);
        let application = self.platform.application_id();
        let store = &self.services.store;
        let failed = |error: serenya_store::Error| error.to_string();
        let before = store.stay_mode(application, guild).await.map_err(failed)?;
        // First, so that a session it opens begins with it.
        store
            .set_stay_mode(application, guild, true)
            .await
            .map_err(failed)?;
        let came = match self.return_to(stay).await {
            Ok(()) => match self.connected(guild).await {
                Some((session, now)) if now == channel => session
                    .run(|state, _| state.set_247(true))
                    .await
                    .map_err(|_| "the session has ended".to_owned()),
                _ => Err("it has gone to another channel".to_owned()),
            },
            Err(error) => Err(error),
        };
        if came.is_err() {
            store
                .set_stay_mode(application, guild, before)
                .await
                .map_err(failed)?;
            // It may be in another channel, where somebody took it meanwhile.
            if let Some((session, _)) = self.connected(guild).await {
                // A closed session stays nowhere.
                let _ = session.run(move |state, _| state.set_247(before)).await;
            }
            self.discard_unused(guild).await;
            return came;
        }
        self.note_stay(guild, Some(text_channel)).await;
        Ok(())
    }

    async fn forget_stay(&self, guild: u64) {
        let application = self.platform.application_id();
        if let Err(error) = self.services.store.clear_stay(application, guild).await {
            tracing::warn!(guild_id = guild, %error, "cannot forget the 24/7 channel");
        }
    }

    /// Goes back to the 24/7 channels the last run was in. Returns the servers
    /// where that failed, or nothing if they cannot be read.
    pub async fn return_to_stays(&self) -> Option<HashSet<u64>> {
        self.return_to_those(None).await
    }

    /// Tries again after each of `waits` where [`Self::return_to_stays`] failed,
    /// unless the bot has been sent away since.
    pub async fn return_later(
        &self,
        mut missing: Option<HashSet<u64>>,
        waits: impl Iterator<Item = Duration>,
    ) {
        for wait in waits {
            if missing.as_ref().is_some_and(HashSet::is_empty) {
                return;
            }
            tokio::time::sleep(wait).await;
            missing = self.return_to_those(missing).await;
        }
    }

    /// To all of them if it is not known where the bot is `missing`.
    async fn return_to_those(&self, missing: Option<HashSet<u64>>) -> Option<HashSet<u64>> {
        let stays = match self
            .services
            .store
            .stays(self.platform.application_id())
            .await
        {
            Ok(stays) => stays,
            Err(error) => {
                tracing::warn!(%error, "cannot read the 24/7 channels");
                return missing;
            }
        };
        let wanted = |stay: &Stay| missing.as_ref().is_none_or(|m| m.contains(&stay.guild));
        let still = futures_util::stream::iter(stays.into_iter().filter(wanted))
            .map(|stay| async move {
                let guild = stay.guild;
                let error = self.return_to(stay).await.err()?;
                tracing::warn!(guild_id = guild, %error, "cannot return to the 24/7 channel");
                self.discard_unused(guild).await;
                Some(guild)
            })
            .buffer_unordered(JOINS)
            .filter_map(std::future::ready)
            .collect()
            .await;
        Some(still)
    }

    async fn return_to(&self, stay: Stay) -> Result<(), String> {
        let Stay {
            guild,
            channel,
            text_channel,
            station,
            volume,
        } = stay;
        let session = self
            .open_session_for(guild, text_channel, None)
            .await
            .map_err(|failed| failed.reply().body)?;
        let _moving = session.moving().await;
        let closed = |_| "the session has ended".to_owned();
        // A command may have been faster.
        if session
            .run(|s, _| s.channel)
            .await
            .map_err(closed)?
            .is_some()
        {
            return Ok(());
        }
        self.join_voice(guild, channel).await?;
        session
            .run(move |state, _| state.restore_volume(volume))
            .await
            .map_err(closed)?;
        if let Some(Station { user, entry }) = station {
            let station = NewEntry::by(user, entry.to_track_info(), entry.match_mode);
            session
                .run(|state, _| state.restore_station(station))
                .await
                .map_err(closed)?;
        }
        match self.arrived(&session, guild, channel, false).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(tr!("playback.removed_at_once")),
            Err(error) => Err(closed(error)),
        }
    }

    /// Leaves its channel and joins it again, resuming where playback was.
    pub(super) async fn rejoin(&self, session: &SessionHandle, guild: u64) -> Result<(), String> {
        let _moving = session.moving().await;
        self.rejoin_held(session, guild).await
    }

    /// [`Self::rejoin`] for one who holds [`SessionHandle::moving`].
    pub(super) async fn rejoin_held(
        &self,
        session: &SessionHandle,
        guild: u64,
    ) -> Result<(), String> {
        let closed = |_| "the session has ended".to_owned();
        // A command may have moved the bot while this one waited, or have made
        // it leave.
        let (channel, position) = session
            .run(move |state, position| (state.channel, position))
            .await
            .map_err(closed)?;
        let Some(channel) = channel else {
            return Ok(());
        };
        let left = Arc::new(Notify::new());
        self.rejoining().insert(guild, left.clone());
        self.platform.voice(guild).disconnect().await;
        // Joining before Discord reports the departure would let that late
        // report cancel the join. Without a report, try anyway.
        let reported = tokio::time::timeout(DEPARTURE_TIMEOUT, left.notified()).await;
        if reported.is_err() {
            tracing::warn!(
                guild_id = guild,
                "Discord did not report that the bot left voice"
            );
        }
        let joined = self.join_voice(guild, channel).await;
        self.rejoining().remove(&guild);
        joined?;
        let wanted = session
            .run(move |state, _| {
                if state.channel.is_some() {
                    state.reconnected(position);
                }
                state.channel.is_some()
            })
            .await;
        // It was told to leave when it was out already, which did nothing.
        if !matches!(wanted, Ok(true)) {
            self.leave_if_unwanted(guild).await;
        } else if !self
            .is_still_there(session, guild, channel, Departure::Removed)
            .await
        {
            return Err(tr!("playback.removed_at_once"));
        }
        wanted.map(drop).map_err(closed)
    }

    /// Ends every session and leaves voice, before the process exits.
    pub async fn shutdown(&self) {
        let sessions = self.sessions().await.into_iter();
        // Together, so that one that is slow does not hold up the others.
        let told = join_all(sessions.map(|(guild, session)| async move {
            // A closed session has nobody left to inform.
            let told = session.run(|state, _| state.on_shutdown()).await;
            session.close().await;
            self.platform.voice(guild).disconnect().await;
            told.unwrap_or(false)
        }))
        .await;
        if told.contains(&true) {
            // Posting does not report back; give it a moment before exiting.
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}
