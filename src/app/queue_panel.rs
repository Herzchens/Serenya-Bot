//! The queue panel (section 5 of the response specification). Its state lives
//! in the control ids, and a chosen track is named by its entry, so a queue
//! that moved meanwhile cannot redirect an action to another track.

use super::{App, Caller, Failed, Outcome, refuse, warn};
use crate::domain::input::format_time;
use crate::domain::queue::{Entry, LoopMode};
use crate::tr;
use crate::ui::events::Event;
use crate::ui::reply::{
    Button, ButtonStyle, Choice, Modal, Reply, Row, SEPARATOR, Tone, counted, escape, truncate,
};
use crate::ui::views::{link_label, name, spoken};
use std::time::Duration;

const PAGE: usize = 10;
const FILTERS: [&str; 4] = ["all", "mine", "others", "autoplay"];

#[derive(Debug, Clone, Copy)]
pub(super) struct View {
    filter: &'static str,
    page: usize,
    /// The chosen entry, 0 when none is. Where the question about clearing the
    /// queue is answered, the queue's [`grown`](crate::domain::queue::Queue::grown).
    chosen: u64,
}

impl View {
    pub(super) fn page(page: usize) -> Self {
        Self {
            filter: FILTERS[0],
            page: page.max(1),
            chosen: 0,
        }
    }

    fn id(self, verb: &str) -> String {
        format!("q:{}:{}:{}:{verb}", self.filter, self.page, self.chosen)
    }

    fn parse(rest: &str) -> Option<(Self, &str)> {
        let mut parts = rest.split(':');
        let filter = parts.next()?;
        let view = Self {
            filter: FILTERS.into_iter().find(|f| *f == filter)?,
            page: parts.next()?.parse().ok()?,
            chosen: parts.next()?.parse().ok()?,
        };
        Some((view, parts.next()?))
    }

    fn admits(self, entry: &Entry, user: u64) -> bool {
        match self.filter {
            "mine" => !entry.autoplay && entry.owner == user,
            "others" => !entry.autoplay && entry.owner != user,
            "autoplay" => entry.autoplay,
            _ => true,
        }
    }
}

struct Listing {
    current: Option<Entry>,
    /// The entries of the page shown, with their real queue positions.
    shown: Vec<(usize, Entry)>,
    page: usize,
    pages: usize,
    total: usize,
    length: Duration,
    repeat: LoopMode,
    autoplay: bool,
}

impl App {
    pub(super) async fn queue_view(&self, caller: Caller, view: View) -> Outcome {
        let empty = || {
            Event::Queue
                .card(tr!("body.queue_empty"))
                .toned(Tone::Neutral)
        };
        let Some(session) = self.session(caller.guild).await else {
            return Ok(empty());
        };
        let user = caller.user;
        let mut listing = session
            .run(move |state, _| {
                let queue = &state.queue;
                let admitted = || {
                    (1..)
                        .zip(queue.waiting())
                        .filter(|(_, e)| view.admits(e, user))
                };
                let pages = admitted().count().div_ceil(PAGE).max(1);
                let page = view.page.clamp(1, pages);
                Listing {
                    current: queue.current().cloned(),
                    shown: admitted()
                        .skip((page - 1) * PAGE)
                        .take(PAGE)
                        .map(|(at, e)| (at, e.clone()))
                        .collect(),
                    page,
                    pages,
                    total: queue.len(),
                    length: queue.waiting().filter_map(|e| e.track.duration).sum(),
                    repeat: queue.loop_mode,
                    autoplay: state.autoplay,
                }
            })
            .await?;
        if listing.current.is_none() && listing.total == 0 {
            return Ok(empty());
        }
        let listed = || {
            listing
                .current
                .iter()
                .chain(listing.shown.iter().map(|(_, e)| e))
        };
        let unnamed: Vec<_> = listed()
            .filter(|e| e.track.title.is_empty())
            .map(|e| (e.track.provider, e.track.id.clone()))
            .collect();
        for track in self.describe(unnamed).await {
            let entries = listing.current.iter_mut();
            for entry in entries.chain(listing.shown.iter_mut().map(|(_, e)| e)) {
                if entry.track.provider == track.provider && entry.track.id == track.id {
                    entry.track = track.clone();
                }
            }
            // A closed session shows nothing any more.
            let _ = session
                .run(move |state, _| state.queue.describe(&track))
                .await;
        }
        Ok(self.draw_queue(view, listing))
    }

    fn draw_queue(&self, mut view: View, listing: Listing) -> Reply {
        let (shown, pages) = (&listing.shown, listing.pages);
        view.page = listing.page;
        // The buttons act on the choice, so it has to be in sight.
        if !shown.iter().any(|(_, e)| e.id.0 == view.chosen) {
            view.chosen = 0;
        }

        let mut body = format!(
            "{} · {}",
            counted(listing.total as u64, "waiting_track"),
            spoken(listing.length)
        );
        if let Some(current) = &listing.current {
            let track = &current.track;
            body.push(SEPARATOR);
            body.push_str(&tr!("queue.now_heading"));
            body.push_str(&format!("\n{} · {}", linked(current), artists(current)));
            if let Some(duration) = track.duration {
                body.push_str(&format!(" · {}", format_time(duration)));
            }
        }
        body.push(SEPARATOR);
        if shown.is_empty() {
            body.push_str(&tr!("body.queue_empty"));
        } else {
            body.push_str(&tr!("queue.up_next"));
        }
        for (at, entry) in shown {
            let icon = self.source_icon(entry.track.provider);
            body.push_str(&format!("\n`{at:02}.` {icon}{}", linked(entry)));
            if let Some(duration) = entry.track.duration {
                body.push_str(&format!(" · {}", format_time(duration)));
            }
            let who = if entry.autoplay {
                tr!("queue.by_autoplay")
            } else {
                format!("<@{}>", entry.owner)
            };
            body.push_str(&format!("\n{} · {who}", artists(entry)));
        }

        let state = if listing.autoplay {
            tr!("value.on")
        } else {
            tr!("value.off")
        };
        let mut reply = Event::Queue.card(body).footer(tr!(
            "queue.panel_footer",
            mode = capital(listing.repeat.label()),
            state = state,
            page = view.page,
            pages = pages
        ));

        let first = view.page == 1;
        let last = view.page == pages;
        reply = reply.row(Row::Buttons(vec![
            self.queue_button(view, "first", "q_first", first),
            self.queue_button(view, "prev", "q_prev", first),
            self.queue_button(view, "refresh", "adv_refresh", false),
            self.queue_button(view, "next", "q_next", last),
            self.queue_button(view, "last", "q_last", last),
        ]));
        reply = reply.row(Row::Select {
            action: view.id("filter"),
            placeholder: tr!("queue.filter_placeholder"),
            choices: FILTERS
                .into_iter()
                .map(|f| Choice {
                    value: f.to_owned(),
                    label: filter_label(f),
                    selected: f == view.filter,
                    emoji: None,
                })
                .collect(),
        });
        if !shown.is_empty() {
            reply = reply.row(Row::Select {
                action: view.id("pick"),
                placeholder: tr!("queue.choose"),
                choices: shown
                    .iter()
                    .map(|(at, entry)| Choice {
                        value: entry.id.0.to_string(),
                        label: truncate(&format!("{at}. {}", name(&entry.track)), 100),
                        selected: entry.id.0 == view.chosen,
                        emoji: None,
                    })
                    .collect(),
            });
            let none = view.chosen == 0;
            reply = reply.row(Row::Buttons(vec![
                self.queue_button(view, "jump", "btn_resume", none),
                self.queue_button(view, "steer", "btn_steer", none),
                self.queue_button(view, "move", "q_move", none),
                self.queue_button(view, "remove", "btn_remove", none),
            ]));
        }
        let repeat = match listing.repeat {
            LoopMode::Off => "btn_loop",
            LoopMode::Track => "btn_loop_one",
            LoopMode::Queue => "btn_loop_on",
        };
        let autoplay = if listing.autoplay {
            "btn_autoplay_on"
        } else {
            "autoplay"
        };
        let mut related = self.queue_button(view, "autoplay", autoplay, false);
        related.disabled = !self.config().features.autoplay;
        let mut again = self.queue_button(view, "loop", repeat, false);
        if listing.repeat != LoopMode::Off {
            again.style = ButtonStyle::Success;
        }
        if listing.autoplay {
            related.style = ButtonStyle::Success;
        }
        reply.row(Row::Buttons(vec![
            self.queue_button(view, "shuffle", "btn_shuffle", listing.total < 2),
            again,
            related,
            self.queue_button(view, "clear", "q_clear", listing.total == 0),
        ]))
    }

    fn queue_button(&self, view: View, verb: &str, icon: &str, disabled: bool) -> Button {
        let style = if matches!(verb, "remove" | "clear") {
            ButtonStyle::Danger
        } else {
            ButtonStyle::Secondary
        };
        let label = button_label(verb);
        let mut button = Button::new(view.id(verb), label, style);
        button.emoji = self.icon(icon);
        button.disabled = disabled;
        button
    }

    /// A control of the panel was used; the answer replaces the panel.
    pub(super) async fn queue_action(
        &self,
        caller: Caller,
        rest: &str,
        values: &[String],
    ) -> Outcome {
        let Some((mut view, verb)) = View::parse(rest) else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        let value = values.first().map(String::as_str).unwrap_or_default();
        match verb {
            "first" => view.page = 1,
            "prev" => view.page = view.page.saturating_sub(1).max(1),
            "next" => view.page += 1,
            // Clamped to the real last page when drawn.
            "last" => view.page = usize::MAX,
            "refresh" => {}
            "filter" => {
                view = View::page(1);
                view.filter = FILTERS.into_iter().find(|f| *f == value).unwrap_or("all");
            }
            "pick" => view.chosen = value.parse().unwrap_or(0),
            "jump" | "steer" | "remove" => {
                let (id, verb) = (view.chosen, verb.to_owned());
                self.on_entry(caller, id, move |state, actor, at| match verb.as_str() {
                    "jump" => state.jump(actor, at),
                    "steer" => state.move_entry(actor, at, 1),
                    _ => state.remove(actor, &[at]).map(|_| ()),
                })
                .await?;
                view.chosen = 0;
            }
            "move" => {
                let mut ask = Event::Queue.card(String::new());
                ask.modal = Some(Modal {
                    id: format!("modal:move:{}", view.chosen),
                    title: tr!("queue.button.move"),
                    label: tr!("queue.move_label"),
                });
                return Ok(ask);
            }
            "shuffle" => {
                self.control(caller, |state, actor, _| state.shuffle(actor))
                    .await?;
            }
            "loop" => {
                self.control(caller, |state, actor, _| {
                    let next = match state.queue.loop_mode {
                        LoopMode::Off => LoopMode::Track,
                        LoopMode::Track => LoopMode::Queue,
                        LoopMode::Queue => LoopMode::Off,
                    };
                    state.set_loop(actor, next)
                })
                .await?;
            }
            "autoplay" => {
                if !self.config().features.autoplay {
                    return refuse(tr!("queue.autoplay_off"));
                }
                self.control(caller, |state, actor, _| {
                    state.set_autoplay(actor, !state.autoplay)
                })
                .await?;
            }
            "clear" => {
                let Some(session) = self.session(caller.guild).await else {
                    return refuse(tr!("queue.empty"));
                };
                let (count, grown) = session.run(|s, _| (s.queue.len(), s.queue.grown())).await?;
                // The answer names the queue this question was about.
                view.chosen = grown;
                let mut ask = Event::Queue
                    .card(tr!("queue.clear_ask", count = count))
                    .title(tr!("queue.clear_title"))
                    .toned(Tone::Warning)
                    .row(Row::Buttons(vec![
                        Button::new(
                            view.id("confirm"),
                            tr!("queue.clear_confirm"),
                            ButtonStyle::Danger,
                        ),
                        Button::new(view.id("refresh"), tr!("cancel"), ButtonStyle::Secondary),
                    ]));
                ask.in_place = true;
                return Ok(ask);
            }
            "confirm" => {
                let seen = Some(view.chosen);
                self.control(caller, move |state, actor, _| state.clear(actor, seen))
                    .await?;
                view = View::page(1);
            }
            _ => return warn(Event::Expired, tr!("body.expired")),
        }
        let mut reply = self.queue_view(caller, view).await?;
        reply.in_place = true;
        Ok(reply)
    }

    /// The position typed into the Move form.
    pub(super) async fn queue_move(&self, caller: Caller, id: &str, values: &[String]) -> Outcome {
        let to = values.first().and_then(|v| v.trim().parse::<usize>().ok());
        let (Ok(id), Some(to)) = (id.parse::<u64>(), to) else {
            return refuse(tr!("queue.move_label"));
        };
        self.on_entry(caller, id, move |state, actor, at| {
            state.move_entry(actor, at, to)
        })
        .await?;
        let mut reply = self.queue_view(caller, View::page(1)).await?;
        reply.in_place = true;
        Ok(reply)
    }

    /// Runs `work` on the current position of one waiting entry.
    pub(super) async fn on_entry(
        &self,
        caller: Caller,
        id: u64,
        work: impl FnOnce(
            &mut crate::session::state::SessionState,
            crate::domain::perms::Actor,
            usize,
        ) -> Result<(), crate::session::state::SessionError>
        + Send
        + 'static,
    ) -> Result<(), Failed> {
        let found = self
            .control(caller, move |state, actor, _| {
                let at = state.queue.waiting().position(|e| e.id.0 == id);
                match at {
                    Some(at) => work(state, actor, at + 1).map(|()| true),
                    None => Ok(false),
                }
            })
            .await?;
        if found {
            Ok(())
        } else {
            refuse(tr!("queue.entry_gone"))
        }
    }
}

// Written out so that the catalogue test can see every key in use.
fn filter_label(filter: &str) -> String {
    match filter {
        "mine" => tr!("queue.filter.mine"),
        "others" => tr!("queue.filter.others"),
        "autoplay" => tr!("queue.filter.autoplay"),
        _ => tr!("queue.filter.all"),
    }
}

pub(super) fn button_label(verb: &str) -> String {
    match verb {
        "first" => tr!("queue.button.first"),
        "prev" => tr!("queue.button.prev"),
        "next" => tr!("queue.button.next"),
        "last" => tr!("queue.button.last"),
        "jump" => tr!("queue.button.jump"),
        "steer" => tr!("queue.button.steer"),
        "move" => tr!("queue.button.move"),
        "remove" => tr!("queue.button.remove"),
        "shuffle" => tr!("queue.button.shuffle"),
        "loop" => tr!("queue.button.loop"),
        "autoplay" => tr!("queue.button.autoplay"),
        "clear" => tr!("queue.button.clear"),
        _ => tr!("queue.button.refresh"),
    }
}

fn linked(entry: &Entry) -> String {
    let title = link_label(name(&entry.track), 70);
    let url = entry.track.url.as_str();
    if url.starts_with("https://") && !url.contains(['>', ' ', '\n']) {
        format!("[{title}](<{url}>)")
    } else {
        title
    }
}

fn artists(entry: &Entry) -> String {
    escape(&truncate(&entry.track.artists.join(", "), 60))
}

fn capital(word: &str) -> String {
    let mut letters = word.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}
