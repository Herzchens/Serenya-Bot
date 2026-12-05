//! Queue editing, autoplay and the sleep timer.

use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::domain::input::{Unit, format_time, parse_positions};
use crate::domain::queue::LoopMode;
use crate::ui::reply::{Reply, counted};
use crate::ui::views;

impl App {
    pub(super) async fn queue(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let command = invocation.command.path;
        if command == "queue" {
            let page = invocation.integer("page").unwrap_or(1);
            let Some(session) = self.session(caller.guild).await else {
                return Ok(Reply::info("The queue is empty."));
            };
            return Ok(session
                .run(move |state, _| views::queue(&state.queue, page))
                .await?);
        }
        let number = |name| invocation.integer(name).unwrap_or(0);
        let body = match command {
            "remove" => {
                if let Some(owner) = invocation.user("owner") {
                    let removed = self
                        .control(caller, move |state, actor, _| {
                            state.remove_owner(actor, owner)
                        })
                        .await?;
                    format!("Removed {removed}.")
                } else {
                    let text = invocation.text("positions").unwrap_or_default().to_owned();
                    let Some(session) = self.session(caller.guild).await else {
                        return refuse("The queue is empty.");
                    };
                    let length = session.run(|s, _| s.queue.len()).await?;
                    let positions = parse_positions(&text, length)?;
                    let removed = self
                        .control(caller, move |state, actor, _| {
                            state.remove(actor, &positions, None)
                        })
                        .await?;
                    format!("Removed {removed}.")
                }
            }
            "move" => {
                let (from, to) = (number("from"), number("to"));
                self.control(caller, move |state, actor, _| {
                    state.move_entry(actor, from, to)
                })
                .await?;
                format!("Moved {from} to {to}.")
            }
            "swap" => {
                let (a, b) = (number("position1"), number("position2"));
                self.control(caller, move |state, actor, _| state.swap(actor, a, b))
                    .await?;
                format!("Swapped {a} and {b}.")
            }
            "jump" => {
                let position = number("position");
                self.control(caller, move |state, actor, _| state.jump(actor, position))
                    .await?;
                format!("Jumped to {position}.")
            }
            "clear" => {
                let removed = self
                    .control(caller, |state, actor, _| state.clear(actor))
                    .await?;
                format!(
                    "Cleared {}.",
                    counted(removed as u64, "waiting track", "waiting tracks")
                )
            }
            "shuffle" => {
                self.control(caller, |state, actor, _| state.shuffle(actor))
                    .await?;
                "Shuffled.".to_owned()
            }
            "deduplicate" => {
                let removed = self
                    .control(caller, |state, actor, _| {
                        state.deduplicate(actor, |a, b| {
                            (a.provider == b.provider && a.id == b.id)
                                || (a.isrc.is_some() && a.isrc == b.isrc)
                        })
                    })
                    .await?;
                format!(
                    "Removed {}.",
                    counted(removed as u64, "duplicate", "duplicates")
                )
            }
            _ => {
                let mode = match invocation.text("mode") {
                    Some("off") => Some(LoopMode::Off),
                    Some("track") => Some(LoopMode::Track),
                    Some("queue" | "all") => Some(LoopMode::Queue),
                    _ => None,
                };
                let mode = match mode {
                    Some(mode) => {
                        self.control(caller, move |state, actor, _| {
                            state.set_loop(actor, mode).map(|()| mode)
                        })
                        .await?
                    }
                    None => {
                        self.control(caller, |state, _, _| Ok(state.queue.loop_mode))
                            .await?
                    }
                };
                format!("Loop: {}.", mode.label())
            }
        };
        Ok(Reply::ok(body))
    }

    pub(super) async fn autoplay(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !self.config().features.autoplay {
            return refuse("Autoplay is disabled on this bot.");
        }
        let on = match invocation.text("mode") {
            Some("on") => true,
            Some("off") => false,
            _ => {
                let on = match self.session(caller.guild).await {
                    Some(session) => session.run(|s, _| s.autoplay).await?,
                    None => {
                        let store = &self.services.store;
                        let guild = store.guild_settings(caller.guild).await?;
                        let user = store.user_settings(caller.user).await?;
                        user.autoplay.unwrap_or(guild.default_autoplay)
                    }
                };
                let state = if on { "on" } else { "off" };
                return Ok(Reply::info(format!("Autoplay is {state}.")));
            }
        };
        self.control(caller, move |state, actor, _| state.set_autoplay(actor, on))
            .await?;
        Ok(Reply::ok(if on { "Autoplay on." } else { "Autoplay off." }))
    }

    pub(super) async fn sleep(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let after = if invocation.command.path == "sleep set" {
            match invocation.duration(Unit::Minute)? {
                Some(after) if !after.is_zero() => Some(after),
                _ => return refuse("Give a duration, for example `sleep set 30`."),
            }
        } else {
            None
        };
        let had = self
            .control(caller, move |state, actor, _| state.set_sleep(actor, after))
            .await?;
        Ok(Reply::ok(match after {
            Some(after) => format!("Stopping in {}.", format_time(after)),
            None if had => "Sleep timer cancelled.".to_owned(),
            None => "There was no sleep timer.".to_owned(),
        }))
    }
}
