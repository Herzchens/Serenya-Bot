//! The Discord gateway: turns events into [`App`] calls and renders replies.

mod admission;
mod commands;
#[cfg(feature = "measurements")]
pub use commands::registrations;
mod fleet;
mod joined;
mod platform;
mod render;
#[cfg(test)]
pub(crate) use render::rules::broken;
mod servers;
mod status;
mod sweep;

use crate::logging::causes;
use crate::tr;
use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::Instrument;

use serde_json::{Value, json};
use serenity::all::{
    ActionRowComponent, ActivityData, ChannelId, Command, CommandInteraction, CreateAttachment,
    CreateAutocompleteResponse, Event, Guild, InteractionId, MessageId, MessageInteractionMetadata,
    ModalInteraction, ResumedEvent, UnavailableGuild,
};
use serenity::all::{
    ComponentInteraction, ComponentInteractionDataKind, Context, CreateInteractionResponse,
    EventHandler, GatewayIntents, GuildId, Http, Interaction, Message, Permissions, Ready, RoleId,
    UserId, VoiceState,
};
use serenity::async_trait;

pub use fleet::Fleet;
pub use platform::{Discord, Handles};
use render::Rendered;

use crate::app::{
    App, Caller, Listed, LivePanels, PLAYER_MENU, PanelMessage, channel_id, return_waits,
};
use crate::commands::invocation::{Attachment, Invocation, ParseError, parse_prefix};
use crate::commands::registry::{Word, prefix_words};
use crate::ui::reply::{CONTROL_LIFETIME, Drawn, Reply, Row, Settling, Tone};
use serenity::futures::future::{BoxFuture, OptionFuture};
use tokio::sync::oneshot;

/// Discord gives three seconds to answer an interaction.
const ANSWER_WINDOW: Duration = Duration::from_secs(2);
/// How long a disconnect must persist before it is believed.
const DISCONNECT_GRACE: Duration = Duration::from_secs(2);

/// Message content is privileged and only needed for the text prefix; mentions
/// of the bot are delivered without it.
pub fn intents(prefix_enabled: bool) -> GatewayIntents {
    let base = GatewayIntents::GUILDS
        | GatewayIntents::GUILD_VOICE_STATES
        | GatewayIntents::GUILD_MESSAGES;
    if prefix_enabled {
        base | GatewayIntents::MESSAGE_CONTENT
    } else {
        base
    }
}

/// What the README asks an invite to grant.
const INVITE_PERMISSIONS: u64 = 3_263_488;

/// Slash commands also work where only the `applications.commands` scope was
/// granted. The bot then sees nothing of the server, voice states included.
fn absent(member: bool, bot: u64) -> Option<Reply> {
    (!member).then(|| {
        let invite = format!(
            "https://discord.com/oauth2/authorize?client_id={bot}&scope=bot+applications.commands&permissions={INVITE_PERMISSIONS}"
        );
        Reply::error(crate::tr!("gateway.not_a_member", invite = invite))
        .private()
    })
}

/// Voice channels whose name contains what was typed, as label and ID. The ID
/// is the value because names can repeat.
fn channel_matches<'a>(
    channels: impl Iterator<Item = (u64, &'a str)>,
    typed: &str,
) -> Vec<(String, String)> {
    let typed = typed.trim().to_lowercase();
    let mut found: Vec<(u64, &str)> = channels
        .filter(|(_, name)| name.to_lowercase().contains(&typed))
        .collect();
    found.sort_by_key(|(id, _)| *id);
    found
        .into_iter()
        .take(25)
        .map(|(id, name)| (crate::ui::reply::truncate(name, 100), id.to_string()))
        .collect()
}

/// Commands that bring a bot into the caller's channel.
fn starts_voice(path: &str) -> bool {
    matches!(path, "play" | "join" | "playlist play" | "favorite play")
}

/// The command part of a message addressed to the bot by mention or prefix.
fn addressed<'a>(content: &'a str, bot: u64, prefix: Option<&str>) -> Option<&'a str> {
    let content = content.trim_start();
    for mention in [format!("<@{bot}>"), format!("<@!{bot}>")] {
        if let Some(rest) = content.strip_prefix(&mention) {
            return Some(rest.trim());
        }
    }
    let prefix = prefix.filter(|p| !p.is_empty())?;
    let head = content.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| content[prefix.len()..].trim())
}

/// Milliseconds since Discord created the message or interaction with this id.
fn age(id: u64) -> u128 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    age_at(id, now.unwrap_or_default().as_millis())
}

/// Zero when the clocks disagree the other way round.
fn age_at(id: u64, now_ms: u128) -> u128 {
    const DISCORD_EPOCH_MS: u128 = 1_420_070_400_000;
    now_ms.saturating_sub(u128::from(id >> 22) + DISCORD_EPOCH_MS)
}

/// Commands whose answer concerns only the caller, for deferring privately.
fn usually_private(path: &str) -> bool {
    [
        "admin",
        "benchmark",
        "diagnostics",
        "filter",
        "history",
        "favorite list",
        "settings user",
        "quality",
        "cleanup",
        "server",
    ]
    .iter()
    .any(|p| path.starts_with(p))
}

/// Whether the answer to a prefix command goes to the caller directly. A
/// channel has no message that one person sees, and these hold what is theirs
/// alone. Refusals stay in the channel, and so do buttons, which need a server.
fn by_dm(path: &str, reply: &Reply) -> bool {
    let personal = [
        "benchmark",
        "diagnostics",
        "favorite list",
        "history",
        "playlist",
        "settings user",
    ];
    reply.private
        && reply.rows.iter().all(browses)
        && matches!(reply.tone, Tone::Success | Tone::Info)
        && personal.iter().any(|p| path.starts_with(p))
}

/// Whether a row only browses the list above it.
fn browses(row: &Row) -> bool {
    match row {
        Row::Buttons(buttons) => buttons.iter().all(|b| b.action.starts_with("turn:")),
        Row::Select { action, .. } | Row::Toggles { action, .. } => action == "again",
    }
}

/// `reply` as a direct message shows it. Its buttons name the server they came
/// from, which Discord does not. What would play something there is left out:
/// that is done in the server, where its rules apply.
fn for_direct_message(mut reply: Reply, guild: u64) -> Reply {
    reply.rows.retain_mut(|row| {
        let Row::Buttons(buttons) = row else {
            return false;
        };
        buttons.retain_mut(|button| match button.action.strip_prefix("turn:") {
            Some(rest) => {
                button.action = format!("dm:{guild}:{rest}");
                true
            }
            None => false,
        });
        !buttons.is_empty()
    });
    reply
}

/// The server and the action of a button made by [`for_direct_message`].
fn from_direct_message(action: &str) -> Option<(GuildId, String)> {
    let (guild, rest) = action.strip_prefix("dm:")?.split_once(':')?;
    let guild = guild.parse().ok().filter(|&guild: &u64| guild > 0)?;
    Some((GuildId::new(guild), format!("dm:{rest}")))
}

/// Sends `reply` to `user` and returns what to say in the channel instead.
async fn whisper(
    http: &Arc<Http>,
    app: &Arc<App>,
    user: UserId,
    guild: u64,
    reply: Reply,
) -> Reply {
    let reply = for_direct_message(reply, guild);
    let expiry = reply.expires_in();
    let rendered = Rendered::from(reply);
    let sent = async {
        let channel = http
            .create_private_channel(&json!({"recipient_id": user}))
            .await?;
        http.send_message(channel.id, rendered.files(), &rendered.data(false))
            .await
    };
    match sent.await {
        Ok(sent) => {
            if let Some(after) = expiry {
                let posted = Posted::Message(sent.channel_id, sent.id, rendered.expired());
                let posted = (sent.id.get(), posted);
                retire(http.clone(), app.clone(), posted, None, None, after);
            }
            Reply::ok(tr!("gateway.sent_by_dm"))
        }
        // Most people who refuse direct messages do so on purpose.
        Err(error) => {
            tracing::debug!(error = causes(&error), "cannot send a direct message");
            Reply::warn(tr!("gateway.dm_closed"))
        }
    }
}

/// What a message with controls may be waited for by. Discord tells the ID of
/// the answer to an interaction only together with a click on it.
fn keys(message: &Message) -> impl Iterator<Item = u64> {
    let answered = match message.interaction_metadata.as_deref() {
        Some(MessageInteractionMetadata::Command(i)) => Some(i.id),
        Some(MessageInteractionMetadata::Component(i)) => Some(i.id),
        Some(MessageInteractionMetadata::ModalSubmit(i)) => Some(i.id),
        _ => None,
    };
    std::iter::once(message.id.get()).chain(answered.map(|id| id.get()))
}

enum Surface<'a> {
    Command(&'a CommandInteraction),
    Component(&'a ComponentInteraction),
    Modal(&'a ModalInteraction),
}

const CHANNEL_MESSAGE: u8 = 4;
const DEFERRED_MESSAGE: u8 = 5;
const DEFERRED_UPDATE: u8 = 6;
const UPDATE_MESSAGE: u8 = 7;
const MODAL: u8 = 9;

impl Surface<'_> {
    fn id_and_token(&self) -> (InteractionId, &str) {
        match self {
            Self::Command(i) => (i.id, &i.token),
            Self::Component(i) => (i.id, &i.token),
            Self::Modal(i) => (i.id, &i.token),
        }
    }

    /// The message whose control was used.
    fn message(&self) -> Option<&Message> {
        match self {
            Self::Command(_) => None,
            Self::Component(i) => Some(&i.message),
            Self::Modal(i) => i.message.as_deref(),
        }
    }

    /// What the controls of an answer are found by when they are used.
    fn key(&self, posted: &Posted, replaced: Option<u64>) -> u64 {
        match posted {
            Posted::Original(..) => replaced.unwrap_or(self.id_and_token().0.get()),
            Posted::Followup(_, id, _) | Posted::Message(_, id, _) => id.get(),
        }
    }

    async fn create(
        &self,
        http: &Http,
        kind: u8,
        data: Value,
        files: Vec<CreateAttachment>,
    ) -> serenity::Result<()> {
        let (id, token) = self.id_and_token();
        let response = json!({"type": kind, "data": data});
        http.create_interaction_response(id, token, &response, files)
            .await
    }

    /// Sends a quick answer. A reply marked `in_place` replaces the message
    /// whose control was used.
    async fn send(&self, http: &Http, reply: Reply) -> serenity::Result<Posted> {
        let update = reply.in_place && !matches!(self, Self::Command(_));
        let kind = if update {
            UPDATE_MESSAGE
        } else {
            CHANNEL_MESSAGE
        };
        if let Some(modal) = &reply.modal {
            let data = render::modal(modal);
            self.create(http, MODAL, data, Vec::new()).await?;
            let token = self.id_and_token().1.to_owned();
            return Ok(Posted::Original(token, Box::default()));
        }
        let private = reply.private;
        let rendered = Rendered::from(reply);
        let expired = rendered.expired();
        let data = if update {
            rendered.edited(private)
        } else {
            rendered.data(private)
        };
        self.create(http, kind, data, rendered.files()).await?;
        Ok(Posted::Original(self.id_and_token().1.to_owned(), expired))
    }

    /// Completes a deferred response. A command's placeholder becomes the
    /// answer; a component was deferred without one.
    async fn finish(
        &self,
        http: &Http,
        reply: Reply,
        deferred_private: bool,
    ) -> serenity::Result<Posted> {
        let (_, token) = self.id_and_token();
        let private = reply.private;
        let update = reply.in_place;
        let rendered = Rendered::from(reply);
        let (expired, files) = (rendered.expired(), rendered.files());
        let followup = match self {
            Self::Component(_) | Self::Modal(_) => !update,
            // Visibility is fixed when deferring; replace the placeholder if
            // the answer turned out to need the other one.
            Self::Command(_) => {
                let replace = private != deferred_private;
                if replace {
                    http.delete_original_interaction_response(token).await?;
                }
                replace
            }
        };
        if followup {
            let sent = http
                .create_followup_message(token, &rendered.data(private), files)
                .await?;
            return Ok(Posted::Followup(token.to_owned(), sent.id, expired));
        }
        http.edit_original_interaction_response(token, &rendered.edited(false), files)
            .await?;
        Ok(Posted::Original(token.to_owned(), expired))
    }

    /// Answers directly when the work is quick, otherwise defers first.
    async fn answer(
        &self,
        http: &Arc<Http>,
        app: &Arc<App>,
        caller: Option<Caller>,
        likely_private: bool,
        work: impl Future<Output = Reply> + Send + 'static,
    ) {
        let failed = |error: tokio::task::JoinError| {
            tracing::error!(%error, "command task failed");
            Reply::error(tr!("gateway.command_failed"))
        };
        let spoken = crate::language::spoken().flatten();
        let mut task = crate::logging::spawn(crate::language::speaking(spoken, work));
        let quick = tokio::time::timeout(ANSWER_WINDOW, &mut task).await;
        let deferred = quick.is_err();
        let reply = match quick {
            Ok(done) => done.unwrap_or_else(failed),
            Err(_) => {
                let (kind, data) = match self {
                    Self::Command(_) => {
                        let flags = render::SILENT | if likely_private { 64 } else { 0 };
                        (DEFERRED_MESSAGE, json!({"flags": flags}))
                    }
                    Self::Component(_) | Self::Modal(_) => (DEFERRED_UPDATE, json!({})),
                };
                if let Err(error) = self.create(http, kind, data, Vec::new()).await {
                    return tracing::warn!(
                        error = causes(&error),
                        "cannot acknowledge an interaction"
                    );
                }
                task.await.unwrap_or_else(failed)
            }
        };
        let expiry = reply.expires_in();
        let settling = reply.then.clone();
        let panel = reply.panel && !reply.private && !reply.in_place;
        let drawn = reply.drawn;
        let (summon, spent, in_place) = (reply.summon, reply.spent, reply.in_place);
        let aside = reply.aside.clone();
        let covers = Covers::by(&reply);
        let covering = caller
            .filter(|_| covers == Covers::Later)
            .map(|c| c.text_channel);
        let sent = if deferred {
            self.finish(http, reply, likely_private).await
        } else {
            self.send(http, reply).await
        };
        // The message whose control was used, by the key it is waited for.
        let used = self.message().map(|message| {
            let open = app.controls.find(keys(message));
            open.unwrap_or(message.id.get())
        });
        if let Some(used) = used.filter(|_| spent) {
            app.controls.use_up(used);
        }
        let replaced = used.filter(|_| in_place && sent.is_ok());
        if let Some(replaced) = replaced {
            app.controls.forget(replaced);
        }
        if let Some(caller) = caller.filter(|_| covers == Covers::Now && sent.is_ok()) {
            app.panel_covered(caller.guild, caller.text_channel);
        }
        if let Some(said) = aside.filter(|_| sent.is_ok()) {
            let token = self.id_and_token().1.to_owned();
            crate::logging::spawn(say_aside(http.clone(), token, *said));
        }
        match sent {
            Ok(posted) if panel => {
                if let Some(caller) = caller {
                    keep_command_panel(http, app, caller, &posted, drawn).await;
                }
            }
            Ok(posted) => match settling {
                Some(settling) => {
                    let guild = caller.map(|c| c.guild);
                    let summon = caller.filter(|_| summon);
                    let key = self.key(&posted, replaced);
                    settle(
                        http.clone(),
                        app.clone(),
                        (key, posted),
                        settling,
                        guild,
                        summon,
                    );
                }
                None => {
                    if let Some(after) = expiry {
                        let guild = caller.map(|c| c.guild);
                        let key = self.key(&posted, replaced);
                        let posted = (key, posted);
                        retire(http.clone(), app.clone(), posted, guild, covering, after);
                    }
                    if let Some(caller) = caller.filter(|_| summon) {
                        summon_panel(http, app, caller).await;
                    }
                }
            },
            Err(error) => tracing::warn!(error = causes(&error), "cannot answer an interaction"),
        }
    }
}

/// Says something next to an answer, and takes it back if it is not to stay.
async fn say_aside(http: Arc<Http>, token: String, said: Reply) {
    let after = said.vanish;
    let private = said.private;
    let rendered = Rendered::from(said);
    let (data, files) = (rendered.data(private), rendered.files());
    let sent = match http.create_followup_message(&token, &data, files).await {
        Ok(sent) => sent.id,
        Err(error) => {
            return tracing::warn!(error = causes(&error), "cannot say what a control did");
        }
    };
    let Some(after) = after else { return };
    tokio::time::sleep(after).await;
    // Someone may have deleted it already.
    if let Err(error) = http.delete_followup_message(&token, sent).await {
        tracing::debug!(error = causes(&error), "cannot delete a passing reply");
    }
}

/// A sent reply whose menus and buttons will be switched off, with the message
/// that does it, as [`Rendered::expired`] wrote it.
enum Posted {
    Original(String, Box<str>),
    Followup(String, MessageId, Box<str>),
    Message(ChannelId, MessageId, Box<str>),
}

impl Posted {
    async fn edit(&self, http: &Http, data: &Value) -> serenity::Result<()> {
        match self {
            Self::Original(token, _) => http
                .edit_original_interaction_response(token, data, Vec::new())
                .await
                .map(drop),
            Self::Followup(token, id, _) => http
                .edit_followup_message(token, *id, data, Vec::new())
                .await
                .map(drop),
            Self::Message(channel, id, _) => http
                .edit_message(*channel, *id, data, Vec::new())
                .await
                .map(drop),
        }
    }

    /// Edits the message into its form without working controls.
    async fn switch_off(&self, http: &Http) -> serenity::Result<()> {
        let (Self::Original(_, data) | Self::Followup(_, _, data) | Self::Message(_, _, data)) =
            self;
        let data: Value = serde_json::from_str(data)?;
        self.edit(http, &data).await
    }

    fn expiring(mut self, expired: Box<str>) -> Self {
        match &mut self {
            Self::Original(_, data) | Self::Followup(_, _, data) | Self::Message(_, _, data) => {
                *data = expired;
            }
        }
        self
    }
}

/// Whether an answer is below the panel, which then has to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Covers {
    Never,
    Now,
    /// Not while its own controls are in use: the panel would push them out of
    /// sight. It moves once they are done.
    Later,
}

impl Covers {
    fn by(reply: &Reply) -> Self {
        if reply.private || reply.summon || reply.panel {
            Self::Never
        } else if reply.expires_in().is_some() {
            Self::Later
        } else {
            // Also a choice whose outcome took its place.
            Self::Now
        }
    }
}

/// How long one attempt may take, and the waits between them. Together they
/// outlast the usual loss of a connection.
const ATTEMPT: Duration = Duration::from_secs(15);
const PATIENCE: [u64; 6] = [1, 2, 4, 8, 16, 30];

/// Whether it may work another time: the request or its answer was lost, or
/// Discord had a fault of its own.
fn is_passing(error: &serenity::Error) -> bool {
    match error {
        serenity::Error::Http(error) => error.status_code().is_none_or(|s| s.is_server_error()),
        _ => false,
    }
}

/// Repeats what fails while the connection is gone. `None` when it took too
/// long to the end.
async fn persistently<T, F>(mut attempt: impl FnMut() -> F) -> Option<serenity::Result<T>>
where
    F: Future<Output = serenity::Result<T>>,
{
    let mut waits = PATIENCE.into_iter();
    loop {
        let done = tokio::time::timeout(ATTEMPT, attempt()).await.ok();
        if !matches!(&done, None | Some(Err(_)))
            || matches!(&done, Some(Err(error)) if !is_passing(error))
        {
            return done;
        }
        let Some(wait) = waits.next() else {
            return done;
        };
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

/// The panel's message, edited through the bot's own token so that it
/// outlives the interaction that created it.
struct ChannelPanel {
    http: Arc<Http>,
    channel: ChannelId,
    message: MessageId,
    listed: Listed,
}

impl PanelMessage for ChannelPanel {
    fn show(&self, reply: Reply) -> BoxFuture<'_, bool> {
        Box::pin(async move {
            let mut data = Rendered::from(reply).edited(false);
            // The flags of a sent message cannot be edited.
            if let Some(fields) = data.as_object_mut() {
                fields.remove("flags");
            }
            let edit = || {
                self.http
                    .edit_message(self.channel, self.message, &data, Vec::new())
            };
            match persistently(edit).await {
                Some(Ok(_)) => true,
                Some(Err(error)) if !is_passing(&error) => {
                    tracing::debug!(error = causes(&error), "the panel can no longer be edited");
                    false
                }
                // It is still there and the next change tries again.
                lost => {
                    let error = lost.and_then(Result::err).map(|e| causes(&e));
                    tracing::warn!(error, "cannot reach the panel");
                    true
                }
            }
        })
    }

    fn repost(&self, reply: Reply) -> BoxFuture<'_, Option<Arc<dyn PanelMessage>>> {
        Box::pin(async move {
            let new = send_panel(&self.http, self.listed.panels(), self.channel, reply).await?;
            self.remove().await;
            Some(new)
        })
    }

    fn remove(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let delete = || self.http.delete_message(self.channel, self.message, None);
            match persistently(delete).await {
                Some(Ok(())) => {}
                // Someone may have deleted it already.
                Some(Err(error)) => {
                    tracing::debug!(error = causes(&error), "cannot delete the old panel");
                }
                None => tracing::warn!("cannot reach Discord to delete the old panel"),
            }
        })
    }
}

async fn send_panel(
    http: &Arc<Http>,
    panels: &Arc<LivePanels>,
    channel: ChannelId,
    reply: Reply,
) -> Option<Arc<dyn PanelMessage>> {
    let mut data = Rendered::from(reply).data(false);
    // One whose answer was lost may be in the channel all the same. Discord
    // answers a repeated number with that message instead of a second one.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    data["nonce"] = json!(format!("{:x}", now.unwrap_or_default().as_nanos()));
    data["enforce_nonce"] = json!(true);
    let send = || http.send_message(channel, Vec::new(), &data);
    let Some(sent) = persistently(send).await else {
        tracing::warn!("cannot reach Discord to post the panel");
        return None;
    };
    match sent {
        Ok(sent) => Some(Arc::new(ChannelPanel {
            http: http.clone(),
            channel,
            message: sent.id,
            listed: panels.list(sent.id.get()),
        })),
        Err(error) => {
            tracing::warn!(error = causes(&error), "cannot post the panel");
            None
        }
    }
}

/// Puts the panel below an answer that asked for it. Returns when it was there:
/// taking the one before it away comes after that.
async fn summon_panel(http: &Arc<Http>, app: &Arc<App>, caller: Caller) -> Option<Instant> {
    let card = app.panel_card(caller).await?;
    let drawn = card.drawn;
    let channel = ChannelId::new(caller.text_channel);
    let message = send_panel(http, &app.services.panels, channel, card).await?;
    let shown = Instant::now();
    app.keep_panel(caller, message, drawn).await;
    Some(shown)
}

async fn keep_command_panel(
    http: &Arc<Http>,
    app: &Arc<App>,
    caller: Caller,
    posted: &Posted,
    drawn: Option<Drawn>,
) {
    let Posted::Original(token, _) = posted else {
        return;
    };
    match http.get_original_interaction_response(token).await {
        Ok(sent) => {
            let message = ChannelPanel {
                http: http.clone(),
                channel: sent.channel_id,
                message: sent.id,
                listed: app.services.panels.list(sent.id.get()),
            };
            app.keep_panel(caller, Arc::new(message), drawn).await;
        }
        Err(error) => tracing::debug!(error = causes(&error), "cannot keep the panel current"),
    }
}

/// Edits a loading card into its outcome once that is known.
fn settle(
    http: Arc<Http>,
    app: Arc<App>,
    (key, posted): (u64, Posted),
    settling: Settling,
    guild: Option<u64>,
    summon: Option<Caller>,
) {
    crate::logging::spawn(async move {
        let Some(reply) = settling.wait().await else {
            return;
        };
        let expiry = reply.expires_in();
        let rendered = Rendered::from(reply);
        let (data, expired) = (rendered.edited(false), rendered.expired());
        // The panel goes below the card, which is there already. Neither needs
        // to wait for the other.
        let since = Instant::now();
        let edit = async { (posted.edit(&http, &data).await, since.elapsed()) };
        let panel = async {
            match summon {
                Some(caller) => summon_panel(&http, &app, caller).await,
                None => None,
            }
        };
        let ((edited, card), panel) = tokio::join!(edit, panel);
        if let Some(shown) = panel {
            let (card_ms, panel_ms) = (card.as_millis(), (shown - since).as_millis());
            tracing::info!(guild_id = guild, card_ms, panel_ms, "panel shown");
        }
        match edited {
            Ok(()) => {
                if let Some(after) = expiry {
                    let posted = (key, posted.expiring(expired));
                    retire(http, app, posted, guild, None, after);
                }
            }
            Err(error) => tracing::debug!(error = causes(&error), "cannot finish a loading card"),
        }
    });
}

/// Posts a message nobody asked for. What it offers works without a session,
/// so its controls stay for their whole time after the last song has failed.
async fn notify(http: Arc<Http>, app: Option<Arc<App>>, channel: ChannelId, card: Reply) {
    let expiry = card.expires_in();
    let place = card.place.clone();
    let rendered = Rendered::from(card);
    let mut place = match &place {
        Some(place) => Some(place.0.lock().await),
        None => None,
    };
    if let Some((channel, message)) = place.as_deref().copied().flatten() {
        let (channel, message) = (ChannelId::new(channel), MessageId::new(message));
        let edited = http
            .edit_message(channel, message, &rendered.edited(false), Vec::new())
            .await;
        match edited {
            Ok(_) => return,
            Err(error) => {
                tracing::info!(
                    error = causes(&error),
                    "cannot edit a notice; posting it anew"
                );
            }
        }
    }
    let sent = http
        .send_message(channel, Vec::new(), &rendered.data(false))
        .await;
    match sent {
        Ok(sent) => {
            if let Some(place) = place.as_deref_mut() {
                *place = Some((sent.channel_id.get(), sent.id.get()));
            }
            if let (Some(app), Some(after)) = (app, expiry) {
                let posted = Posted::Message(sent.channel_id, sent.id, rendered.expired());
                retire(http, app, (sent.id.get(), posted), None, None, after);
            }
        }
        Err(error) => tracing::warn!(error = causes(&error), "cannot post a notice"),
    }
}

/// Once `after` has passed, the session in `guild` has ended or the controls
/// are used up, releases what they referred to and disables them. The content
/// stays. A message shown anew is left to its new wait. The panel in the
/// channel `covering` was kept above the message until then.
fn retire(
    http: Arc<Http>,
    app: Arc<App>,
    (key, posted): (u64, Posted),
    guild: Option<u64>,
    covering: Option<u64>,
    after: Duration,
) {
    let used_up = app.controls.add(key);
    // No ID of Discord is zero, which halves what waits here.
    let guild = guild.and_then(NonZeroU64::new);
    let covering = covering.and_then(NonZeroU64::new);
    let until = (after, used_up);
    crate::logging::spawn(retirement(http, app, posted, guild, covering, until));
}

/// Every answer with controls waits here for minutes, so what it holds
/// meanwhile is kept small: the request is only made room for once due.
async fn retirement(
    http: Arc<Http>,
    app: Arc<App>,
    posted: Posted,
    guild: Option<NonZeroU64>,
    covering: Option<NonZeroU64>,
    (after, mut used_up): (Duration, oneshot::Receiver<()>),
) {
    let session = match guild {
        Some(guild) => app.session(guild.get()).await,
        None => None,
    };
    // Without a session the controls are for starting one.
    let ended = OptionFuture::from(session.map(|s| s.ended()));
    let ours = tokio::select! {
        Some(()) = ended => true,
        () = tokio::time::sleep(after) => true,
        used_up = &mut used_up => used_up.is_ok(),
    };
    drop(used_up);
    app.controls.sweep();
    if !ours {
        return;
    }
    app.forget_expired(std::time::Instant::now());
    if let Some((guild, channel)) = guild.zip(covering) {
        app.panel_covered(guild.get(), channel.get());
    }
    // The message may have been deleted or dismissed meanwhile.
    if let Err(error) = Box::pin(posted.switch_off(&http)).await {
        tracing::debug!(error = causes(&error), "cannot disable expired controls");
    }
}

/// True for a control on a message too old to still be offering it, which
/// happens when the bot restarted before removing it.
fn stale(sent: i64, now: i64) -> bool {
    const GRACE: u64 = 30;
    now.saturating_sub(sent) > (CONTROL_LIFETIME.as_secs() + GRACE) as i64
}

pub struct Handler {
    app: Arc<App>,
    fleet: Arc<Fleet>,
    /// Which account of the fleet this one is.
    index: usize,
    /// The configuration key that holds its token.
    key: String,
    /// Names the account in its log lines. One for all events: what an event
    /// leaves waiting holds its span.
    span: tracing::Span,
    words: HashMap<&'static str, Word>,
    registered: AtomicBool,
    admission: Arc<admission::Admission>,
    /// By shard, for as long as its connection lasts.
    statuses: Mutex<HashMap<u32, status::Updates>>,
}

impl Handler {
    pub fn new(
        app: Arc<App>,
        fleet: Arc<Fleet>,
        index: usize,
        key: String,
    ) -> Result<Self, String> {
        Ok(Self {
            app,
            fleet,
            index,
            span: crate::logging::account_span(&key),
            key,
            words: prefix_words()?,
            registered: AtomicBool::new(false),
            admission: Arc::default(),
            statuses: Mutex::default(),
        })
    }

    /// A new connection starts without a status.
    fn keep_status(&self, ctx: &Context) {
        let config = self.app.config();
        if !config.bot.status_enabled {
            return;
        }
        let period = Duration::from_secs(60 * config.bot.status_minutes);
        let (fleet, shard) = (self.fleet.clone(), ctx.shard.clone());
        let updates = status::keep(
            period,
            move || fleet.servers.audience(),
            move |text| shard.set_activity(Some(ActivityData::custom(text))),
        );
        self.statuses
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(ctx.shard_id.0, updates);
    }

    fn caller_of(
        &self,
        user: u64,
        guild: GuildId,
        text_channel: u64,
        (guild_admin, moderator): (bool, bool),
    ) -> Caller {
        let servers = &self.fleet.servers;
        let voice_channel = servers.read_server(self.index, guild.get(), |s| s.voice_of(user));
        Caller {
            user,
            guild: guild.get(),
            text_channel,
            voice_channel: voice_channel.flatten(),
            guild_admin,
            moderator,
        }
    }

    /// Whether the command names a voice channel that the caller could not
    /// enter: the bot, which may have more rights, does not go there for them.
    fn barred(&self, caller: Caller, roles: &[RoleId], invocation: &Invocation) -> bool {
        let named = match invocation.command.path {
            "join" => invocation.text("channel").and_then(channel_id),
            _ => None,
        };
        // Without a valid ID the command itself says what is wrong.
        let Some(channel) = named else {
            return false;
        };
        let has = |role: u64| roles.iter().any(|r| r.get() == role);
        let admitted = self
            .fleet
            .servers
            .read_server(self.index, caller.guild, |server| {
                server.admits(caller.guild, channel, caller.user, has)
            });
        caller.voice_channel != Some(channel)
            && caller.user != self.app.config().bot.owner_id
            && !admitted.unwrap_or(false)
    }

    async fn command(&self, ctx: Context, interaction: CommandInteraction) {
        let Some(guild) = interaction.guild_id else {
            return;
        };
        let standing = self.fleet.servers.standing(self.index, guild.get());
        let own = ctx.cache.current_user().id.get();
        if let Some(reply) = absent(standing.is_some(), own) {
            let surface = Surface::Command(&interaction);
            return surface
                .answer(&ctx.http, &self.app, None, true, async { reply })
                .await;
        }
        let rights = interaction
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map_or((false, false), rights);
        let caller = self.caller_of(
            interaction.user.id.get(),
            guild,
            interaction.channel_id.get(),
            rights,
        );
        tracing::info!(
            command = %interaction.data.name,
            age_ms = age(interaction.id.get()),
            "command received"
        );
        let invocation = commands::invocation(&interaction);
        let surface = Surface::Command(&interaction);
        let app = self.app.clone();
        let received = interaction.id.get();
        let roles = interaction.member.as_ref().map(|m| m.roles.as_slice());
        match invocation {
            Some(Ok(invocation)) if self.barred(caller, roles.unwrap_or_default(), &invocation) => {
                let reply = Reply::warn(tr!("playback.channel_closed"));
                surface
                    .answer(&ctx.http, &self.app, None, true, async { reply })
                    .await;
            }
            Some(Ok(invocation)) => {
                let private = usually_private(invocation.command.path);
                let admission = self.admission.clone();
                let user = interaction.user.id.get();
                let work = async move {
                    let path = invocation.command.path;
                    let ping = path == "ping";
                    let mut reply = app.dispatch(caller, invocation).await;
                    if path == "settings user" {
                        // It may be shown in the language just changed.
                        app.panel_changed(caller.guild);
                    }
                    if ping {
                        let (latency, age) = (reply.body, age(received));
                        reply.body = tr!("system.interaction", latency = latency, age = age);
                    }
                    reply
                };
                let work = admission.run(user, work);
                surface
                    .answer(&ctx.http, &self.app, Some(caller), private, work)
                    .await;
            }
            Some(Err(error)) => {
                let reply = Reply::error(error.to_string());
                surface
                    .answer(&ctx.http, &self.app, None, true, async { reply })
                    .await;
            }
            None => {
                let reply = Reply::error(tr!("gateway.that_command_is_not_available"));
                surface
                    .answer(&ctx.http, &self.app, None, true, async { reply })
                    .await;
            }
        }
    }

    async fn complete(&self, ctx: Context, interaction: CommandInteraction) {
        let Some((command, option, typed)) = commands::typing(&interaction) else {
            return;
        };
        let offered = if command == "join" && option == "channel" {
            interaction
                .guild_id
                .and_then(|guild| {
                    let (guild, user) = (guild.get(), interaction.user.id.get());
                    let roles = interaction.member.as_ref().map(|m| m.roles.as_slice());
                    let roles = roles.unwrap_or_default();
                    let has = |role: u64| roles.iter().any(|r| r.get() == role);
                    let servers = &self.fleet.servers;
                    servers.read_server(self.index, guild, |server| {
                        let open = server
                            .voice_channels()
                            .filter(|(id, _)| server.admits(guild, *id, user, has));
                        channel_matches(open, typed)
                    })
                })
                .unwrap_or_default()
        } else {
            self.app
                .suggest(interaction.user.id.get(), &command, option, typed)
                .await
        };
        let response = offered.into_iter().fold(
            CreateAutocompleteResponse::new(),
            |response, (label, value)| response.add_string_choice(label, value),
        );
        let response = CreateInteractionResponse::Autocomplete(response);
        // Discord drops answers to text that has been typed past; not worth a warning.
        if let Err(error) = interaction.create_response(&ctx.http, response).await {
            tracing::debug!(error = causes(&error), "cannot suggest");
        }
    }

    async fn press(&self, ctx: Context, interaction: ComponentInteraction) {
        let action = interaction.data.custom_id.clone();
        let direct = interaction.guild_id.is_none();
        let named = match interaction.guild_id {
            Some(guild) => Some((guild, action)),
            None => from_direct_message(&action),
        };
        let Some((guild, action)) = named else {
            return tracing::warn!("a button outside of a server names none");
        };
        let rights = interaction
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map_or((false, false), rights);
        let caller = self.caller_of(
            interaction.user.id.get(),
            guild,
            interaction.channel_id.get(),
            rights,
        );
        let values = match &interaction.data.kind {
            ComponentInteractionDataKind::StringSelect { values } => values.clone(),
            _ => Vec::new(),
        };
        let private = !action.starts_with("pick:");
        let app = self.app.clone();
        let sent = interaction.message.timestamp.unix_timestamp();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        // The panel stays for as long as its session; its controls check
        // the session themselves.
        let panel = action.starts_with("control:") || action.starts_with(PLAYER_MENU);
        // So may a message that was shown anew: its age says nothing then.
        let open = self.app.controls.find(keys(&interaction.message)).is_some();
        let old = !panel && !open && stale(sent, i64::try_from(now.as_secs()).unwrap_or(i64::MAX));
        let work = self.admission.clone().run(caller.user, async move {
            if old {
                return Reply::error(tr!("gateway.these_controls_have_expired"));
            }
            let reply = app.component(caller, &action, &values).await;
            if direct {
                for_direct_message(reply, caller.guild)
            } else {
                reply
            }
        });
        Surface::Component(&interaction)
            .answer(&ctx.http, &self.app, Some(caller), private, work)
            .await;
    }

    async fn submit(&self, ctx: Context, interaction: ModalInteraction) {
        let Some(guild) = interaction.guild_id else {
            return;
        };
        let rights = interaction
            .member
            .as_ref()
            .and_then(|m| m.permissions)
            .map_or((false, false), rights);
        let caller = self.caller_of(
            interaction.user.id.get(),
            guild,
            interaction.channel_id.get(),
            rights,
        );
        let values: Vec<String> = interaction
            .data
            .components
            .iter()
            .flat_map(|row| &row.components)
            .filter_map(|component| match component {
                ActionRowComponent::InputText(input) => input.value.clone(),
                _ => None,
            })
            .collect();
        let action = interaction.data.custom_id.clone();
        let app = self.app.clone();
        let work = self.admission.clone().run(caller.user, async move {
            app.component(caller, &action, &values).await
        });
        Surface::Modal(&interaction)
            .answer(&ctx.http, &self.app, Some(caller), true, work)
            .await;
    }

    async fn text(&self, ctx: Context, message: Message) {
        let Some(guild) = message.guild_id else {
            return;
        };
        if message.author.bot {
            return;
        }
        let config = self.app.config();
        let prefix = if config.bot.prefix_enabled {
            match self.app.prefix(guild.get()).await {
                Ok(prefix) => Some(prefix),
                Err(error) => {
                    tracing::warn!(%error, "cannot read the server prefix");
                    None
                }
            }
        } else {
            None
        };
        let own = ctx.cache.current_user().id.get();
        let Some(text) = addressed(&message.content, own, prefix.as_deref()) else {
            return;
        };
        let attachment = message.attachments.first().map(|file| Attachment {
            url: file.url.clone(),
            name: file.filename.clone(),
            content_type: file.content_type.clone(),
            size: file.size.into(),
        });
        let parsed = parse_prefix(&self.words, text, attachment);
        // Channel overwrites count, as they do for a slash command.
        let held = message.member.as_ref().and_then(|member| {
            let (channel, user) = (message.channel_id.get(), message.author.id.get());
            let has = |role: u64| member.roles.iter().any(|r| r.get() == role);
            let servers = &self.fleet.servers;
            servers
                .read_server(self.index, guild.get(), |server| {
                    server.permissions_in(guild.get(), channel, user, has)
                })
                .flatten()
        });
        let rights = held.map_or((false, false), rights);
        let caller = self.caller_of(
            message.author.id.get(),
            guild,
            message.channel_id.get(),
            rights,
        );
        let joins = matches!(&parsed, Ok(Some(i)) if starts_voice(i.command.path));
        // A mention names one account; a prefix reaches all of them.
        if addressed(&message.content, own, None).is_none()
            && !self.fleet.answers(
                self.index,
                message.id.get(),
                guild,
                caller.voice_channel,
                joins,
            )
        {
            return;
        }
        // Silent when full: answering every message of a flood only adds to it.
        let Some(_permit) = self.admission.enter(caller.user).await else {
            return;
        };
        let answer = self.respond(ctx, message, caller, parsed);
        self.app.answering(caller.user, answer).await;
    }

    async fn respond(
        &self,
        ctx: Context,
        message: Message,
        caller: Caller,
        parsed: Result<Option<Invocation>, ParseError>,
    ) {
        let roles = message.member.as_ref().map(|m| m.roles.as_slice());
        let reply = match parsed {
            Ok(Some(invocation)) if self.barred(caller, roles.unwrap_or_default(), &invocation) => {
                Reply::warn(tr!("playback.channel_closed"))
            }
            Ok(Some(invocation)) => {
                let path = invocation.command.path;
                let age_ms = age(message.id.get());
                tracing::info!(command = path, age_ms, "prefix command received");
                let reply = self.app.dispatch(caller, invocation).await;
                if by_dm(path, &reply) {
                    let user = message.author.id;
                    whisper(&ctx.http, &self.app, user, caller.guild, reply).await
                } else {
                    reply
                }
            }
            // Not one of our words: say nothing.
            Ok(None) => return,
            Err(error) => Reply::error(error.to_string()),
        };
        let (expiry, vanish) = (reply.expires_in(), reply.vanish);
        let settling = reply.then.clone();
        let settles = settling.is_some();
        let (panel, drawn) = (reply.panel, reply.drawn);
        let summon = reply.summon;
        // Everybody sees it here, whatever it asked for.
        let covers = Covers::by(&Reply {
            private: false,
            ..reply.clone()
        });
        let rendered = Rendered::from(reply);
        let (data, expired) = (rendered.data(false), rendered.expired());
        let sending = Instant::now();
        match ctx
            .http
            .send_message(message.channel_id, rendered.files(), &data)
            .await
        {
            Ok(sent) => {
                if summon {
                    let ms = sending.elapsed().as_millis();
                    tracing::info!(guild_id = caller.guild, ms, "answer sent");
                }
                let covering = (covers == Covers::Later).then(|| sent.channel_id.get());
                if covers == Covers::Now {
                    self.app.panel_covered(caller.guild, sent.channel_id.get());
                }
                if panel {
                    let message = ChannelPanel {
                        http: ctx.http.clone(),
                        channel: sent.channel_id,
                        message: sent.id,
                        listed: self.app.services.panels.list(sent.id.get()),
                    };
                    self.app.keep_panel(caller, Arc::new(message), drawn).await;
                } else if let Some(after) = vanish {
                    let http = ctx.http.clone();
                    crate::logging::spawn(async move {
                        tokio::time::sleep(after).await;
                        // Someone may have deleted it already.
                        if let Err(error) = sent.delete(&http).await {
                            tracing::debug!(
                                error = causes(&error),
                                "cannot delete a passing reply"
                            );
                        }
                    });
                } else if let Some(settling) = settling {
                    let posted = Posted::Message(sent.channel_id, sent.id, expired);
                    let summon = summon.then_some(caller);
                    let guild = Some(caller.guild);
                    settle(
                        ctx.http.clone(),
                        self.app.clone(),
                        (sent.id.get(), posted),
                        settling,
                        guild,
                        summon,
                    );
                } else if let Some(after) = expiry {
                    let posted = Posted::Message(sent.channel_id, sent.id, expired);
                    let guild = Some(caller.guild);
                    let posted = (sent.id.get(), posted);
                    let (http, app) = (ctx.http.clone(), self.app.clone());
                    retire(http, app, posted, guild, covering, after);
                }
                if summon && !settles {
                    summon_panel(&ctx.http, &self.app, caller).await;
                }
            }
            Err(error) => tracing::warn!(error = causes(&error), "cannot reply"),
        }
    }
}

/// Whether the member runs the server, and whether they moderate messages.
fn rights(permissions: Permissions) -> (bool, bool) {
    let admin = permissions.administrator() || permissions.manage_guild();
    (admin, admin || permissions.manage_messages())
}

#[async_trait]
impl EventHandler for Handler {
    async fn ready(&self, ctx: Context, ready: Ready) {
        let span = self.span.clone();
        async move {
            tracing::info!(
                account = %self.key,
                name = %ready.user.name,
                guilds = ready.guilds.len(),
                "connected to Discord"
            );
            self.app.new_gateway_session();
            self.keep_status(&ctx);
            if self.registered.swap(true, Ordering::SeqCst) {
                return;
            }
            let config = self.app.config();
            let wanted = commands::registrations(&config.features);
            let register = async {
                match Command::set_global_commands(&ctx.http, wanted).await {
                    Ok(registered) => {
                        tracing::info!(count = registered.len(), "commands registered");
                        self.app.mark_ready();
                    }
                    Err(error) => {
                        // Try again on the next ready event.
                        self.registered.store(false, Ordering::SeqCst);
                        tracing::error!(error = causes(&error), "cannot register commands");
                    }
                }
            };
            // A new application has dozens of emojis to upload, one by one.
            tokio::join!(register, self.app.provision_emojis(&ctx.http));
        }
        .instrument(span)
        .await
    }

    async fn interaction_create(&self, ctx: Context, interaction: Interaction) {
        let span = self.span.clone();
        async move {
            let (user, answer): (_, BoxFuture<'_, ()>) = match interaction {
                Interaction::Command(command) => {
                    (command.user.id, Box::pin(self.command(ctx, command)))
                }
                Interaction::Component(component) => {
                    (component.user.id, Box::pin(self.press(ctx, component)))
                }
                Interaction::Modal(modal) => (modal.user.id, Box::pin(self.submit(ctx, modal))),
                Interaction::Autocomplete(typed) => return self.complete(ctx, typed).await,
                _ => return,
            };
            self.app.answering(user.get(), answer).await;
        }
        .instrument(span)
        .await
    }

    async fn message(&self, ctx: Context, message: Message) {
        let span = self.span.clone();
        async move {
            self.text(ctx, message).await;
        }
        .instrument(span)
        .await
    }

    fn observe(&self, event: &Event) {
        self.fleet.observe(self.index, event);
    }

    async fn guild_create(&self, _: Context, _: Guild, _: Option<bool>) {
        // Every server has arrived, so voice can be joined again.
        if !self.fleet.servers.take_complete(self.index) {
            return;
        }
        let span = self.span.clone();
        async move {
            self.app.restore_voice().await;
            self.app.renew_voice().await;
            let missing = self.app.return_to_stays().await;
            self.app.return_later(missing, return_waits()).await;
        }
        .instrument(span)
        .await
    }

    async fn resume(&self, _: Context, _: ResumedEvent) {
        let span = self.span.clone();
        async move {
            tracing::info!(account = %self.key, "gateway connection resumed");
            self.app.renew_voice().await;
        }
        .instrument(span)
        .await
    }

    async fn guild_delete(&self, _: Context, guild: UnavailableGuild, _: Option<Guild>) {
        let span = self.span.clone();
        async move {
            if guild.unavailable {
                tracing::warn!(guild_id = %guild.id, "a server is unavailable");
            } else {
                self.app.guild_removed(guild.id.get()).await;
            }
        }
        .instrument(span)
        .await
    }

    async fn voice_state_update(&self, ctx: Context, _: Option<VoiceState>, new: VoiceState) {
        let span = self.span.clone();
        async move {
            let Some(guild) = new.guild_id else {
                return;
            };
            let own = ctx.cache.current_user().id;
            if new.user_id != own {
                // The previous state says nothing here: accounts share their
                // servers, so another one may have stored this change already.
                // Telling a session what it knows, as on a mute, is harmless.
                self.app.listeners_changed(guild.get()).await;
                return;
            }
            // On a stage a bot that is not a speaker is silent too.
            self.app
                .server_muted(guild.get(), new.mute || new.suppress)
                .await;
            if new.channel_id.is_none() {
                // Songbird has already handled this event, so a new join is safe.
                self.app.bot_left(guild.get());
                // Moving and rejoining also pass through "no channel".
                tokio::time::sleep(DISCONNECT_GRACE).await;
            }
            let standing = self.fleet.servers.standing(self.index, guild.get());
            self.app.bot_voice(guild.get(), standing.flatten()).await;
        }
        .instrument(span)
        .await
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn age_comes_from_the_snowflake() {
        let id = 5_000 << 22;
        assert_eq!(super::age_at(id, 1_420_070_405_250), 250);
        assert_eq!(super::age_at(id, 0), 0);
    }

    use super::*;
    use crate::ui::reply::{Button, ButtonStyle, Row};

    /// What `future` takes up for as long as it waits.
    fn waiting_size<A, B, C, D, E, G, F>(_: fn(A, B, C, D, E, G) -> F) -> usize {
        std::mem::size_of::<F>()
    }

    #[test]
    fn an_answer_waits_for_its_expiry_in_little_memory() {
        let size = waiting_size(retirement);
        assert!(size <= 512, "{size} bytes for every answer with controls");
    }

    #[test]
    fn only_personal_answers_go_to_direct_messages() {
        let own = || Reply::info("mine").private();
        for path in [
            "history",
            "favorite list",
            "playlist export",
            "settings user",
        ] {
            assert!(by_dm(path, &own()), "{path}");
            // As in `playlist info`, which others may read.
            assert!(!by_dm(path, &Reply::info("shared")), "{path}");
            assert!(!by_dm(path, &Reply::error("refused")), "{path}");
            assert!(!by_dm(path, &Reply::warn("refused").private()), "{path}");
        }
        for path in [
            "play",
            "filter",
            "quality",
            "favorite add",
            "settings server",
        ] {
            assert!(!by_dm(path, &own()), "{path}");
        }
        let button = Button::new("delete:1", "Delete", ButtonStyle::Danger);
        let asking = own().row(Row::Buttons(vec![button]));
        assert!(!by_dm("playlist delete", &asking));
        // A list is no less personal for having pages.
        let next = Button::new("turn:next:1:history", "Next", ButtonStyle::Secondary);
        assert!(by_dm("history show", &own().row(Row::Buttons(vec![next]))));
    }

    #[test]
    fn a_button_in_a_direct_message_names_its_server() {
        let parsed = from_direct_message("dm:5:next:2:history");
        assert_eq!(parsed, Some((GuildId::new(5), "dm:next:2:history".into())));
        for other in [
            "turn:next:2:history",
            "dm:0:next:2:history",
            "dm:x:next",
            "dm:5",
        ] {
            assert_eq!(from_direct_message(other), None, "{other}");
        }
        // Discord takes no more than 100 characters.
        let list = format!("turn:refresh:99999:playlist:{}", "f".repeat(36));
        let button = Button::new(list, "Refresh", ButtonStyle::Secondary);
        let reply = Reply::info("mine").row(Row::Buttons(vec![button]));
        let Row::Buttons(buttons) = &for_direct_message(reply, u64::MAX).rows[0] else {
            panic!("no buttons");
        };
        assert!(buttons[0].action.len() <= 100, "{}", buttons[0].action);
    }

    /// Discord as far as a direct message needs it, and what it was sent.
    fn discord(open: bool) -> (Http, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let (sent, seen) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let user = json!({"id": "7", "username": "a", "discriminator": "0", "avatar": null});
            for socket in listener.incoming().flatten() {
                let mut reader = BufReader::new(socket);
                let (mut head, mut length) = (String::new(), 0);
                while reader.read_line(&mut head).unwrap() > 2 {
                    let line = head.lines().last().unwrap().to_ascii_lowercase();
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let opening = head.contains("/users/@me/channels");
                let _ = sent.send(format!(
                    "{} {}",
                    head.lines().next().unwrap(),
                    String::from_utf8_lossy(&body)
                ));
                let (status, answer) = match (opening, open) {
                    (true, _) => (
                        "200 OK",
                        json!({"id": "9", "type": 1, "recipients": [user]}),
                    ),
                    (false, true) => (
                        "200 OK",
                        json!({
                            "id": "10", "channel_id": "9", "author": user, "content": "",
                            "timestamp": "2026-12-15T00:00:00Z", "edited_timestamp": null,
                            "tts": false, "mention_everyone": false, "mentions": [],
                            "mention_roles": [], "attachments": [], "embeds": [],
                            "pinned": false, "type": 0,
                        }),
                    ),
                    (false, false) => (
                        "403 Forbidden",
                        json!({"code": 50007, "message": "Cannot send messages to this user"}),
                    ),
                };
                let answer = answer.to_string();
                let _ = write!(
                    reader.get_mut(),
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        resonare::net::ensure_crypto_provider();
        let http = serenity::all::HttpBuilder::new("t")
            .proxy(proxy)
            .ratelimiter_disabled(true)
            .build();
        (http, seen)
    }

    #[tokio::test]
    async fn a_personal_answer_is_never_said_in_the_channel() {
        for open in [true, false] {
            let app = crate::app::tests::Rig::new().await.app;
            let (http, seen) = discord(open);
            let http = Arc::new(http);
            let button = |id| Button::new(id, "Next", ButtonStyle::Secondary);
            let menu = Row::Select {
                action: "again".into(),
                placeholder: "Play again".into(),
                choices: Vec::new(),
            };
            let own = Reply::info("my own history")
                .private()
                .row(Row::Buttons(vec![button("turn:next:2:history")]))
                .row(menu);
            let said = whisper(&http, &app, UserId::new(7), 5, own).await;
            assert!(!said.body.contains("my own history"), "{}", said.body);
            assert_eq!(said.tone == Tone::Warning, !open);
            let calls: Vec<String> = seen.try_iter().collect();
            assert!(calls[0].contains("/users/@me/channels"), "{calls:?}");
            assert!(calls[1].contains("/channels/9/messages"), "{calls:?}");
            assert!(calls[1].contains("my own history"), "{calls:?}");
            // Its pages can be turned there; what plays in a server is not.
            assert!(calls[1].contains("dm:5:next:2:history"), "{calls:?}");
            assert!(!calls[1].contains("again"), "{calls:?}");
            assert_eq!(app.controls.find([10]).is_some(), open);
        }
    }

    #[tokio::test]
    async fn what_a_control_did_is_said_to_everybody_for_a_while() {
        let (http, seen) = discord(true);
        http.set_application_id(serenity::all::ApplicationId::new(3));
        let said = Reply::ok("skipped").vanishing(Duration::from_millis(50));
        say_aside(Arc::new(http), "token".into(), said).await;
        let calls: Vec<String> = seen.try_iter().collect();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].starts_with("POST") && calls[0].contains("skipped"));
        assert!(calls[0].contains("/webhooks/3/token"), "{calls:?}");
        let (_, body) = calls[0].split_once('{').unwrap();
        let body: Value = serde_json::from_str(&format!("{{{body}")).unwrap();
        assert_eq!(body["flags"].as_u64().unwrap() & 64, 0, "{body}");
        assert!(calls[1].starts_with("DELETE"), "{calls:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn used_up_controls_are_switched_off_and_replaced_ones_left_alone() {
        const LATER: Duration = Duration::from_secs(300);
        let app = crate::app::tests::Rig::new().await.app;
        let (http, seen) = discord(true);
        let http = Arc::new(http);
        let show = |content: &str, after| {
            let off = json!({"content": content}).to_string().into_boxed_str();
            let posted = Posted::Message(ChannelId::new(9), MessageId::new(7), off);
            retire(http.clone(), app.clone(), (7, posted), None, None, after);
        };
        // The first page would be due before the second one is.
        show("page one", Duration::from_millis(200));
        show("page two", LATER);
        assert!(seen.recv_timeout(Duration::from_millis(600)).is_err());
        assert_eq!(app.controls.find([7]), Some(7));

        app.controls.use_up(7);
        let edit = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            edit.starts_with("PATCH ") && edit.contains("page two"),
            "{edit}"
        );
        assert_eq!(app.controls.find([7]), None);
    }

    #[test]
    fn the_panel_stays_above_what_is_in_use() {
        let menu = || Row::Toggles {
            action: "filters:set:speed".into(),
            placeholder: "Effects".into(),
            choices: Vec::new(),
            most: 1,
        };
        let filters = Reply::info("filters").row(menu());
        assert_eq!(Covers::by(&filters), Covers::Later);
        assert_eq!(Covers::by(&filters.clone().in_place()), Covers::Later);
        assert_eq!(Covers::by(&filters.private()), Covers::Never);
        assert_eq!(Covers::by(&Reply::info("volume")), Covers::Now);
        // A choice was made, and the menu is gone.
        assert_eq!(Covers::by(&Reply::info("done").in_place()), Covers::Now);
        let mut song = Reply::info("added").row(menu());
        song.summon = true;
        assert_eq!(Covers::by(&song), Covers::Never);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_connection_is_waited_for_and_a_refusal_is_not() {
        let lost = || serenity::Error::Http(serenity::http::HttpError::InvalidWebhook);
        let mut tries = 0;
        let done = persistently(|| {
            tries += 1;
            let now = if tries < 4 { Err(lost()) } else { Ok(tries) };
            async move { now }
        });
        assert_eq!(done.await.unwrap().unwrap(), 4);
        // An attempt that never ends is given up and made again.
        let mut tries = 0;
        let done = persistently(|| {
            tries += 1;
            let hangs = tries == 1;
            async move {
                if hangs {
                    std::future::pending::<()>().await;
                }
                Ok(())
            }
        });
        assert!(done.await.unwrap().is_ok());
        let mut tries = 0;
        let done = persistently(|| {
            tries += 1;
            async { Err::<(), _>(serenity::Error::Other("refused")) }
        });
        assert!(done.await.unwrap().is_err());
        assert_eq!(tries, 1);
    }

    /// Regression: the answer to the new panel was lost with the connection.
    /// Discord had posted it, nobody knew of it, and it showed a song with
    /// working buttons long after the bot had left.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_panel_whose_answer_was_lost_is_not_posted_twice() {
        use std::io::Read;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let (sender, seen) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let mut socket = socket.unwrap();
                let mut request = Vec::new();
                let mut part = [0; 4_096];
                while !request.windows(13).any(|w| w == b"enforce_nonce") {
                    let read = socket.read(&mut part).unwrap();
                    assert!(read > 0);
                    request.extend_from_slice(&part[..read]);
                }
                let _ = sender.send(String::from_utf8_lossy(&request).into_owned());
                // Hangs up without a word.
            }
        });
        resonare::net::ensure_crypto_provider();
        let http = serenity::all::HttpBuilder::new("t")
            .proxy(proxy)
            .ratelimiter_disabled(true)
            .build();
        let panels = Arc::new(LivePanels::default());
        let http = Arc::new(http);
        let posting = tokio::spawn(async move {
            send_panel(&http, &panels, ChannelId::new(9), Reply::info("song")).await
        });
        let nonce = |request: String| {
            let rest = request.split(r#""nonce":""#).nth(1).unwrap().to_owned();
            rest.split('"').next().unwrap().to_owned()
        };
        let patience = Duration::from_secs(10);
        let first = nonce(seen.recv_timeout(patience).unwrap());
        assert_eq!(nonce(seen.recv_timeout(patience).unwrap()), first);
        assert!((1..=25).contains(&first.len()), "{first}");
        posting.abort();
    }

    /// Regression: the music was heard while the message still said that it was
    /// being prepared, and the panel was only sent once that had been edited.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_panel_does_not_wait_for_the_card_above_it() {
        use crate::app::tests::{ALICE, Rig, caller};
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let (sender, seen) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let (mut socket, sender) = (socket.unwrap(), sender.clone());
                std::thread::spawn(move || {
                    let mut method = [0; 5];
                    socket.read_exact(&mut method).unwrap();
                    let edit = method.starts_with(b"PATCH");
                    // Discord takes its time to edit the card.
                    if edit {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                    let _ = sender.send(if edit { "edited" } else { "posted" });
                    let _ = socket.write_all(
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    );
                });
            }
        });
        resonare::net::ensure_crypto_provider();
        let http = serenity::all::HttpBuilder::new("t")
            .proxy(proxy)
            .ratelimiter_disabled(true)
            .build();
        let rig = Rig::new().await;
        rig.queue_paused(ALICE, &["one"]).await;
        let (started, outcome) = oneshot::channel();
        let card = |text: &str| Reply::info(text);
        let settling = Settling::new(outcome, card("started"), card("failed"), card("skipped"));
        let posted = Posted::Message(ChannelId::new(9), MessageId::new(7), Box::default());
        let asked = Some(caller(ALICE));
        settle(
            Arc::new(http),
            rig.app.clone(),
            (7, posted),
            settling,
            Some(1),
            asked,
        );
        started.send(true).unwrap();
        let patience = Duration::from_secs(5);
        assert_eq!(seen.recv_timeout(patience), Ok("posted"));
        assert_eq!(seen.recv_timeout(patience), Ok("edited"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_choices_of_a_notice_are_switched_off_when_they_expire() {
        let app = crate::app::tests::Rig::new().await.app;
        let (http, seen) = discord(true);
        let choice = Button::new("exact:youtube:1", "Another", ButtonStyle::Success);
        let card = Reply::warn("no source has it")
            .row(Row::Buttons(vec![choice]))
            .lasting(Duration::from_millis(200));
        notify(Arc::new(http), Some(app), ChannelId::new(9), card).await;
        let sent = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            sent.starts_with("POST ") && !sent.contains(r#""disabled":true"#),
            "{sent}"
        );
        let edit = seen.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            edit.starts_with("PATCH ") && edit.contains(r#""disabled":true"#),
            "{edit}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_notice_that_follows_something_stays_one_message() {
        let (http, seen) = discord(true);
        let http = Arc::new(http);
        let place = crate::ui::reply::Place::default();
        for (text, method) in [("rough", "POST "), ("calm", "PATCH "), ("again", "PATCH ")] {
            let card = Reply::info(text).at(place.clone());
            notify(http.clone(), None, ChannelId::new(9), card).await;
            let sent = seen.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(sent.starts_with(method) && sent.contains(text), "{sent}");
        }
    }

    #[test]
    fn controls_left_on_old_messages_are_refused() {
        assert!(!stale(1_000, 1_000));
        assert!(!stale(1_000, 1_300));
        assert!(stale(1_000, 1_400));
        // A clock behind Discord's is not an expiry.
        assert!(!stale(1_000, 900));
    }

    #[test]
    fn typing_a_channel_name_offers_matching_voice_channels() {
        let channels = [(3, "Music Room"), (1, "General"), (2, "music 2")];
        let found = channel_matches(channels.iter().copied(), " MUSIC");
        assert_eq!(
            found,
            [
                ("music 2".to_owned(), "2".to_owned()),
                ("Music Room".to_owned(), "3".to_owned())
            ]
        );
        assert_eq!(channel_matches(channels.iter().copied(), "").len(), 3);
        let many: Vec<(u64, &str)> = (0..40).map(|n| (n, "room")).collect();
        assert_eq!(channel_matches(many.into_iter(), "").len(), 25);
    }

    #[test]
    fn mentions_and_prefixes_address_the_bot() {
        let at = |content| addressed(content, 5, Some("s."));
        assert_eq!(at("s.play song"), Some("play song"));
        assert_eq!(at("S.skip"), Some("skip"));
        assert_eq!(at("<@5> queue"), Some("queue"));
        assert_eq!(at("<@!5>np"), Some("np"));
        assert_eq!(at("<@6> queue"), None);
        assert_eq!(at("hello s.play"), None);
        assert_eq!(at("ữ"), None);
        // With the prefix off only mentions remain.
        assert_eq!(addressed("s.play", 5, None), None);
        assert_eq!(addressed("<@5> play", 5, None), Some("play"));
    }

    #[test]
    fn a_server_without_the_bot_gets_an_invite_link_not_a_voice_error() {
        assert!(absent(true, 5).is_none());
        let reply = format!("{:?}", absent(false, 5).expect("the bot is not a member"));
        let wanted = Permissions::VIEW_CHANNEL
            | Permissions::SEND_MESSAGES
            | Permissions::EMBED_LINKS
            | Permissions::ATTACH_FILES
            | Permissions::READ_MESSAGE_HISTORY
            | Permissions::CONNECT
            | Permissions::SPEAK;
        let url = format!(
            "client_id=5&scope=bot+applications.commands&permissions={}",
            wanted.bits()
        );
        assert!(reply.contains(&url), "{reply}");
    }

    #[test]
    fn message_content_is_only_requested_for_the_prefix() {
        assert!(intents(true).contains(GatewayIntents::MESSAGE_CONTENT));
        assert!(!intents(false).contains(GatewayIntents::MESSAGE_CONTENT));
    }
}
