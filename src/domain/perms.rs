//! The unified authorization matrix (COMMAND_SPEC section 16). Pure functions;
//! identity facts are collected by the caller at execution time.

use std::collections::HashSet;

use super::queue::{Entry, UserId};

/// Facts about the invoking user relative to one guild session.
#[derive(Debug, Clone, Copy, Default)]
pub struct Actor {
    pub user: UserId,
    pub bot_owner: bool,
    pub guild_admin: bool,
    /// Connected to the voice channel the bot is in.
    pub in_channel: bool,
}

/// Humans (never bots) connected to the bot's voice channel.
#[derive(Debug, Clone, Default)]
pub struct Presence(pub HashSet<UserId>);

impl Presence {
    pub fn contains(&self, user: UserId) -> bool {
        self.0.contains(&user)
    }

    pub fn count(&self) -> usize {
        self.0.len()
    }

    fn is_sole(&self, user: UserId) -> bool {
        self.0.len() == 1 && self.contains(user)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Denied {
    #[error("{}", crate::tr!("error.join_voice"))]
    NotInChannel,
    #[error("{}", crate::tr!("error.track_owner"))]
    NotTrackController,
    #[error("{}", crate::tr!("error.session_owner"))]
    NotSessionManager,
    #[error("{}", crate::tr!("error.others_tracks"))]
    ForeignEntries,
    #[error("{}", crate::tr!("error.owner_move"))]
    OwnerOnlyMove,
    #[error("{}", crate::tr!("error.admin_only"))]
    AdminOnly,
    #[error("{}", crate::tr!("error.owner_only"))]
    BotOwnerOnly,
}

/// Evaluates rules for one actor in one session.
#[derive(Debug, Clone, Copy)]
pub struct Gate<'a> {
    pub actor: Actor,
    pub session_owner: Option<UserId>,
    pub presence: &'a Presence,
}

impl Gate<'_> {
    /// Bot Owner and Guild Admin override without being in the channel.
    fn privileged(&self) -> bool {
        self.actor.bot_owner || self.actor.guild_admin
    }

    fn member(&self) -> bool {
        self.actor.in_channel && self.presence.contains(self.actor.user)
    }

    fn sole_listener(&self) -> bool {
        self.actor.in_channel && self.presence.is_sole(self.actor.user)
    }

    fn session_owner(&self) -> bool {
        self.member() && self.session_owner == Some(self.actor.user)
    }

    fn owns(&self, entry: &Entry) -> bool {
        self.member() && entry.owner == self.actor.user
    }

    /// Nobody asked for what autoplay found, so every listener has the say.
    fn shares(&self, entry: &Entry) -> bool {
        self.member() && entry.autoplay
    }

    fn require_member(&self) -> Result<(), Denied> {
        if self.privileged() || self.member() {
            Ok(())
        } else {
            Err(Denied::NotInChannel)
        }
    }

    pub fn play(&self) -> Result<(), Denied> {
        self.require_member()
    }

    /// Stop, clear, shuffle, loop, deduplicate, leave, reconnect, sleep,
    /// autoplay.
    pub fn manage_session(&self) -> Result<(), Denied> {
        self.require_member()?;
        if self.privileged() || self.session_owner() || self.sole_listener() {
            Ok(())
        } else {
            Err(Denied::NotSessionManager)
        }
    }

    /// Pause and resume.
    pub fn control_current(&self, current: &Entry) -> Result<(), Denied> {
        self.require_member()?;
        if self.privileged() || self.owns(current) || self.session_owner() || self.sole_listener() {
            Ok(())
        } else {
            Err(Denied::NotTrackController)
        }
    }

    /// Seek, fast-forward, rewind. The session owner's right is conditional:
    /// it applies only while the track owner is away.
    pub fn seek(&self, current: &Entry) -> Result<(), Denied> {
        self.require_member()?;
        if self.privileged()
            || self.owns(current)
            || self.shares(current)
            || self.sole_listener()
            || (self.session_owner() && !self.presence.contains(current.owner))
        {
            Ok(())
        } else {
            Err(Denied::NotTrackController)
        }
    }

    /// Whether the actor may drop the current entry immediately.
    fn skips_current_freely(&self, current: &Entry) -> bool {
        self.privileged()
            || self.owns(current)
            || self.shares(current)
            || self.sole_listener()
            // An absent owner leaves the current track unprotected.
            || (self.member() && !self.presence.contains(current.owner))
    }

    /// Remove, move and swap of waiting entries; also the waiting part of a
    /// multi-skip or jump. An absent owner grants no rights to ordinary
    /// members; the session owner may tidy abandoned entries.
    pub fn mutate(&self, affected: &[&Entry]) -> Result<(), Denied> {
        self.require_member()?;
        if self.privileged() || self.sole_listener() {
            return Ok(());
        }
        let allowed = affected.iter().all(|entry| {
            self.owns(entry) || (self.session_owner() && !self.presence.contains(entry.owner))
        });
        if allowed {
            Ok(())
        } else {
            Err(Denied::ForeignEntries)
        }
    }

    /// Multi-skip and jump: every passed entry must be authorised.
    /// `targets` starts with the current entry.
    pub fn skip_many(&self, targets: &[&Entry]) -> Result<(), Denied> {
        self.require_member()?;
        let Some((current, waiting)) = targets.split_first() else {
            return Ok(());
        };
        if !self.skips_current_freely(current) {
            return Err(Denied::ForeignEntries);
        }
        if waiting.is_empty() {
            Ok(())
        } else {
            self.mutate(waiting)
        }
    }

    /// A single skip: immediate, by vote, or refused.
    pub fn skip(&self, current: &Entry) -> Result<SkipRight, Denied> {
        self.require_member()?;
        if self.skips_current_freely(current) {
            Ok(SkipRight::Immediate)
        } else {
            Ok(SkipRight::Vote)
        }
    }

    /// `force:true` skips the vote and requires real authority.
    pub fn force_skip(&self, current: &Entry) -> Result<(), Denied> {
        self.require_member()?;
        if self.skips_current_freely(current) {
            Ok(())
        } else {
            Err(Denied::NotTrackController)
        }
    }

    /// Insert before other waiting entries (`steer next|index`).
    pub fn insert_ahead(&self, displaced: &[&Entry]) -> Result<(), Denied> {
        self.require_member()?;
        if self.session_owner() {
            return Ok(());
        }
        self.mutate(displaced)
    }

    /// Joining or moving. Moving an active session is Bot Owner only.
    pub fn move_channel(&self, session_active: bool) -> Result<(), Denied> {
        if session_active && !self.actor.bot_owner {
            Err(Denied::OwnerOnlyMove)
        } else {
            Ok(())
        }
    }

    pub fn guild_admin(&self) -> Result<(), Denied> {
        self.privileged().then_some(()).ok_or(Denied::AdminOnly)
    }

    pub fn bot_owner(&self) -> Result<(), Denied> {
        self.actor
            .bot_owner
            .then_some(())
            .ok_or(Denied::BotOwnerOnly)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipRight {
    Immediate,
    Vote,
}

/// Default threshold carried over from Serenya 1.x: half of the eligible
/// humans, rounded up, at least one. `percent` is configurable per guild.
pub fn votes_required(eligible: usize, percent: u8) -> usize {
    (eligible * usize::from(percent.clamp(1, 100)))
        .div_ceil(100)
        .max(1)
}

#[cfg(test)]
mod tests;
