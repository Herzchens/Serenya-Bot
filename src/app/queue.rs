//! Queue editing, autoplay and the sleep timer.

use super::{App, Caller, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::domain::input::{Unit, format_time, parse_positions};
use crate::domain::queue::LoopMode;
use crate::tr;
use crate::ui::events::Event;
use crate::ui::reply::{Reply, Tone, counted};
use crate::ui::views;

impl App {
    pub(super) async fn queue(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let command = invocation.command.path;
        if command == "queue" {
            let page = invocation.integer("page").unwrap_or(1);
            let Some(session) = self.session(caller.guild).await else {
                return Ok(Event::Queue
                    .card(tr!("body.queue_empty"))
                    .toned(Tone::Neutral));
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
                    tr!("queue.removed", what = removed)
                } else {
                    let text = invocation.text("positions").unwrap_or_default().to_owned();
                    let Some(session) = self.session(caller.guild).await else {
                        return refuse(tr!("queue.empty"));
                    };
                    let length = session.run(|s, _| s.queue.len()).await?;
                    let positions = parse_positions(&text, length)?;
                    let removed = self
                        .control(caller, move |state, actor, _| {
                            state.remove(actor, &positions, None)
                        })
                        .await?;
                    tr!("queue.removed", what = removed)
                }
            }
            "move" => {
                let (from, to) = (number("from"), number("to"));
                self.control(caller, move |state, actor, _| {
                    state.move_entry(actor, from, to)
                })
                .await?;
                tr!("queue.moved", from = from, to = to)
            }
            "swap" => {
                let (a, b) = (number("position1"), number("position2"));
                self.control(caller, move |state, actor, _| state.swap(actor, a, b))
                    .await?;
                tr!("queue.swapped", a = a, b = b)
            }
            "jump" => {
                let position = number("position");
                self.control(caller, move |state, actor, _| state.jump(actor, position))
                    .await?;
                tr!("queue.jumped", position = position)
            }
            "clear" => {
                let removed = self
                    .control(caller, |state, actor, _| state.clear(actor))
                    .await?;
                tr!(
                    "queue.cleared",
                    what = counted(removed as u64, "waiting_track")
                )
            }
            "shuffle" => {
                self.control(caller, |state, actor, _| state.shuffle(actor))
                    .await?;
                tr!("queue.shuffled")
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
                tr!("queue.removed", what = counted(removed as u64, "duplicate"))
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
                return Ok(Event::Loop.card(tr!("body.loop", mode = mode.label())));
            }
        };
        Ok(Event::Queue.card(body).toned(Tone::Success))
    }

    pub(super) async fn autoplay(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !self.config().features.autoplay {
            return refuse(tr!("queue.autoplay_off"));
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
                let state = if on { tr!("on") } else { tr!("off") };
                return Ok(Reply::info(tr!("queue.autoplay_is", state = state)));
            }
        };
        self.control(caller, move |state, actor, _| state.set_autoplay(actor, on))
            .await?;
        Ok(Reply::ok(if on {
            tr!("queue.autoplay_on")
        } else {
            tr!("queue.autoplay_set_off")
        }))
    }

    pub(super) async fn sleep(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let after = if invocation.command.path == "sleep set" {
            match invocation.duration(Unit::Minute)? {
                Some(after) if !after.is_zero() => Some(after),
                _ => return refuse(tr!("queue.sleep_usage")),
            }
        } else {
            None
        };
        let had = self
            .control(caller, move |state, actor, _| state.set_sleep(actor, after))
            .await?;
        Ok(Event::Sleep.card(match after {
            Some(after) => tr!("body.sleep", duration = format_time(after)),
            None if had => tr!("queue.sleep_cancelled"),
            None => tr!("queue.sleep_none"),
        }))
    }
}
