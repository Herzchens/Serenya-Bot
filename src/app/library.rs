//! Playlists, favorites and listening history.

use resonare::{ProviderId, Resolution, TrackInfo};
use serenya_store::{
    Entry, ExportFormat, MAX_IMPORT_BYTES, MatchMode, Playlist, PlaylistId, PlaylistRef,
    Visibility, parse_playlist_json,
};

use super::playback::Purpose;
use super::{App, Caller, Failed, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::commands::registry::COMMANDS;
use crate::domain::input::{format_time, parse_positions};
use crate::domain::queue::NewEntry;
use crate::ui::reply::{
    Button, ButtonStyle, Choice, FileOut, Reply, Row, counted, escape, truncate,
};

const PER_PAGE: usize = 10;
/// Discord allows this many options in one menu.
const MENU_LIMIT: usize = 25;

fn line(position: usize, entry: &Entry) -> String {
    let length = entry.duration_ms.map_or_else(String::new, |ms| {
        format!(" `{}`", format_time(std::time::Duration::from_millis(ms)))
    });
    let artists = entry.artists.join(", ");
    let by = if artists.is_empty() {
        String::new()
    } else {
        format!(" · {}", escape(&truncate(&artists, 60)))
    };
    format!(
        "`{position}.` {}{by}{length}",
        escape(&truncate(&entry.title, 80))
    )
}

fn listing(entries: &[Entry], page: usize, per_page: usize) -> String {
    let first = (page - 1) * per_page + 1;
    let lines: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| line(first + i, e))
        .collect();
    if lines.is_empty() {
        "Empty.".to_owned()
    } else {
        lines.join("\n")
    }
}

fn same(a: &Entry, b: &Entry) -> bool {
    a.same_recording(b)
}

fn shown(playlist: &Playlist) -> String {
    escape(&truncate(&playlist.name, 100))
}

impl App {
    fn playlists_enabled(&self) -> Result<(), Failed> {
        if self.config().features.playlists {
            Ok(())
        } else {
            refuse("Playlists are disabled on this bot.")
        }
    }

    /// The playlist named by the `playlist` option, as the caller may see it.
    async fn named(&self, caller: Caller, invocation: &Invocation) -> Result<Playlist, Failed> {
        let text = invocation.text("playlist").unwrap_or_default();
        let reference = match text.parse::<PlaylistId>() {
            Ok(id) => PlaylistRef::Id(id),
            Err(_) => PlaylistRef::Name {
                owner: caller.user,
                name: text.to_owned(),
            },
        };
        Ok(self
            .services
            .store
            .get_playlist(caller.user, reference)
            .await?)
    }

    /// What to offer while `option` of `command` is being typed. Local data
    /// only: typing never reaches a provider. Pairs of label and value.
    pub async fn suggest(
        &self,
        user: u64,
        command: &str,
        option: &str,
        typed: &str,
    ) -> Vec<(String, String)> {
        let typed = typed.trim().to_lowercase();
        let matches = |text: &str| text.to_lowercase().contains(&typed);
        let same = |text: String| (text.clone(), text);
        match (command, option) {
            ("help", "command") => COMMANDS
                .iter()
                .filter(|c| matches(c.path))
                .take(MENU_LIMIT)
                .map(|c| same(c.path.to_owned()))
                .collect(),
            ("steer", "position") => {
                let mut offered: Vec<(String, String)> = ["now", "next"]
                    .iter()
                    .filter(|word| matches(word))
                    .map(|word| same((*word).to_owned()))
                    .collect();
                if typed.parse::<u32>().is_ok_and(|n| n > 0) {
                    offered.push(same(typed.clone()));
                }
                offered
            }
            (_, "playlist") if self.playlists_enabled().is_ok() => {
                match self.services.store.list_playlists(user, user).await {
                    Ok(own) => own
                        .iter()
                        .filter(|p| matches(&p.name))
                        .take(MENU_LIMIT)
                        .map(|p| (truncate(&p.name, 100), p.id.to_string()))
                        .collect(),
                    Err(error) => {
                        tracing::warn!(%error, "cannot suggest playlists");
                        Vec::new()
                    }
                }
            }
            _ => Vec::new(),
        }
    }

    /// The caller's playlists as a menu that answers to `action`.
    pub(super) async fn save_menu(&self, caller: Caller, action: &str) -> Outcome {
        self.playlists_enabled()?;
        let own = self
            .services
            .store
            .list_playlists(caller.user, caller.user)
            .await?;
        if own.is_empty() {
            return Ok(Reply::warn("Create a playlist first: `playlist create`.").private());
        }
        let choices = own
            .iter()
            .take(MENU_LIMIT)
            .map(|p| Choice {
                value: p.id.to_string(),
                label: truncate(&p.name, 100),
                selected: false,
            })
            .collect();
        Ok(Reply::info("Save to which playlist?")
            .row(Row::Select {
                action: action.to_owned(),
                placeholder: "Pick a playlist".into(),
                choices,
            })
            .private())
    }

    /// The confirmation of `playlist delete`. The store refuses anyone but
    /// the owner.
    pub(super) async fn confirm_delete(&self, caller: Caller, id: &str) -> Outcome {
        self.playlists_enabled()?;
        let store = &self.services.store;
        let id = id.parse::<PlaylistId>()?;
        let playlist = store.get_playlist(caller.user, PlaylistRef::Id(id)).await?;
        store.delete_playlist(caller.user, id).await?;
        Ok(Reply::ok(format!("Deleted **{}**.", shown(&playlist))))
    }

    /// Resolves what should be stored; ambiguous queries offer a menu.
    async fn collect(
        &self,
        caller: Caller,
        invocation: &Invocation,
        purpose: Purpose,
    ) -> Result<Result<Vec<Entry>, Reply>, Failed> {
        let request = self.request(caller, invocation).await?;
        let mode = request.options.mode;
        let entries = |tracks: Vec<TrackInfo>| {
            tracks
                .iter()
                .take(self.config().limits.max_collection_import)
                .map(|t| Entry::from_track(t, mode))
                .collect()
        };
        Ok(
            match self
                .services
                .resolver
                .resolve(&request.query, &request.options)
                .await?
            {
                Resolution::Track(track) => Ok(entries(vec![*track])),
                Resolution::Collection(collection) => Ok(entries(collection.tracks)),
                Resolution::Choices(tracks) => Err(self.offer(caller, tracks, mode, purpose)),
            },
        )
    }

    /// Queues stored entries, searching for those that never had a link.
    async fn play_stored(
        &self,
        caller: Caller,
        mut entries: Vec<Entry>,
        shuffle: bool,
        label: &str,
    ) -> Outcome {
        if entries.is_empty() {
            return refuse("There is nothing to play.");
        }
        if shuffle {
            use rand::seq::SliceRandom;
            entries.shuffle(&mut rand::rng());
        }
        self.enter(caller).await?;
        let mut queued = Vec::with_capacity(entries.len());
        let mut missed = 0;
        for entry in entries {
            let track = match entry.search_query() {
                None => Some(entry.to_track_info()),
                Some(query) => {
                    let options = resonare::ResolveOptions {
                        mode: entry.match_mode,
                        ..Default::default()
                    };
                    match self.services.resolver.resolve(query, &options).await {
                        Ok(Resolution::Track(track)) => Some(*track),
                        _ => None,
                    }
                }
            };
            match track {
                Some(track) => queued.push(NewEntry::by(caller.user, track, entry.match_mode)),
                None => missed += 1,
            }
        }
        if queued.is_empty() {
            return refuse("None of the entries could be found.");
        }
        let count = queued.len();
        self.control(caller, move |state, actor, _| state.play(actor, queued))
            .await?;
        let mut body = format!("Queued {count} from {label}.");
        if missed > 0 {
            body.push_str(&format!(" {missed} could not be found."));
        }
        Ok(Reply::ok(body))
    }

    pub(super) async fn playlist(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        self.playlists_enabled()?;
        let store = &self.services.store;
        let user = caller.user;
        let page = invocation.integer("page").unwrap_or(1).max(1);
        match invocation.command.sub().unwrap_or_default() {
            "create" => {
                let name = invocation.text("name").unwrap_or_default();
                let mut initial = Vec::new();
                if invocation.boolean("from_queue") == Some(true)
                    && let Some(session) = self.session(caller.guild).await
                {
                    initial = session
                        .run(|state, _| {
                            state
                                .queue
                                .current()
                                .into_iter()
                                .chain(state.queue.waiting())
                                .map(|e| Entry::from_track(&e.track, e.mode))
                                .collect::<Vec<_>>()
                        })
                        .await?;
                }
                let playlist = store.create_playlist(user, name, initial).await?;
                Ok(Reply::ok(format!(
                    "Created **{}** with {}.",
                    shown(&playlist),
                    counted(playlist.entry_count as u64, "track", "tracks")
                ))
                .footer(playlist.id.to_string()))
            }
            "list" => {
                let owner = invocation.user("user").unwrap_or(user);
                let all = store.list_playlists(user, owner).await?;
                let (page, pages, skip) = crate::ui::views::page_bounds(all.len(), page);
                let lines: Vec<String> = all
                    .iter()
                    .skip(skip)
                    .take(PER_PAGE)
                    .map(|p| {
                        format!(
                            "**{}** · {} · {} · `{}`",
                            shown(p),
                            counted(p.entry_count as u64, "track", "tracks"),
                            p.visibility.key(),
                            p.id
                        )
                    })
                    .collect();
                let body = if lines.is_empty() {
                    "No playlists.".to_owned()
                } else {
                    lines.join("\n")
                };
                Ok(Reply::info(body)
                    .title("Playlists")
                    .footer(format!("Page {page}/{pages}"))
                    .private())
            }
            "info" => {
                let playlist = self.named(caller, invocation).await?;
                let (playlist, items) = store
                    .playlist_page(user, playlist.id.into(), page, PER_PAGE)
                    .await?;
                Ok(
                    Reply::info(listing(&items.items, items.page, items.per_page))
                        .title(truncate(&playlist.name, 100))
                        .footer(format!(
                            "Page {}/{} · {} · {} · {}",
                            items.page,
                            items.total_pages,
                            counted(items.total_items as u64, "track", "tracks"),
                            playlist.visibility.key(),
                            playlist.id
                        )),
                )
            }
            "delete" => {
                let playlist = self.named(caller, invocation).await?;
                if playlist.owner_id != user {
                    return refuse("Only the playlist's owner can delete it.");
                }
                Ok(Reply::warn(format!(
                    "Delete **{}** and its {}? This cannot be undone.",
                    shown(&playlist),
                    counted(playlist.entry_count as u64, "track", "tracks")
                ))
                .row(Row::Buttons(vec![Button::new(
                    format!("delete:{}", playlist.id),
                    "Delete",
                    ButtonStyle::Danger,
                )]))
                .private())
            }
            "rename" => {
                let playlist = self.named(caller, invocation).await?;
                let name = invocation.text("name").unwrap_or_default();
                let renamed = store.rename_playlist(user, playlist.id, name).await?;
                Ok(Reply::ok(format!("Renamed to **{}**.", shown(&renamed))))
            }
            "add" => {
                let playlist = self.named(caller, invocation).await?;
                let entries = match self
                    .collect(caller, invocation, Purpose::Add(playlist.id))
                    .await?
                {
                    Ok(entries) => entries,
                    Err(menu) => return Ok(menu),
                };
                self.add_to(caller, playlist.id, entries).await
            }
            "remove" => {
                let playlist = self.named(caller, invocation).await?;
                let text = invocation.text("positions").unwrap_or_default();
                let positions = parse_positions(text, playlist.entry_count)?;
                let (_, removed) = store
                    .remove_entries(user, playlist.id, playlist.revision, positions)
                    .await?;
                Ok(Reply::ok(format!("Removed {removed}.")))
            }
            "move" | "swap" => {
                let playlist = self.named(caller, invocation).await?;
                let number = |name| invocation.integer(name).unwrap_or(0);
                if invocation.command.sub() == Some("move") {
                    let (from, to) = (number("from"), number("to"));
                    store
                        .move_entry(user, playlist.id, playlist.revision, from, to)
                        .await?;
                } else {
                    let (a, b) = (number("position1"), number("position2"));
                    store
                        .swap_entries(user, playlist.id, playlist.revision, a, b)
                        .await?;
                }
                Ok(Reply::ok(format!("Reordered **{}**.", shown(&playlist))))
            }
            "shuffle" => {
                let playlist = self.named(caller, invocation).await?;
                store.shuffle_playlist(user, playlist.id).await?;
                Ok(Reply::ok(format!("Shuffled **{}**.", shown(&playlist))))
            }
            "deduplicate" => {
                let playlist = self.named(caller, invocation).await?;
                let (_, removed) = store.deduplicate_playlist(user, playlist.id, same).await?;
                Ok(Reply::ok(format!(
                    "Removed {}.",
                    counted(removed as u64, "duplicate", "duplicates")
                )))
            }
            "play" => {
                let playlist = self.named(caller, invocation).await?;
                let (playlist, entries) = store.load_playlist(user, playlist.id.into()).await?;
                let shuffle = invocation.boolean("shuffle").unwrap_or(false);
                let label = format!("**{}**", shown(&playlist));
                self.play_stored(caller, entries, shuffle, &label).await
            }
            "export" => {
                let playlist = self.named(caller, invocation).await?;
                let (format, extension) = if invocation.text("format") == Some("txt") {
                    (ExportFormat::Txt, "txt")
                } else {
                    (ExportFormat::Json, "json")
                };
                let export = store
                    .export_playlist(user, playlist.id.into(), format)
                    .await?;
                let mut reply = Reply::ok(format!("Exported **{}**.", shown(&playlist))).private();
                if export.withheld_links > 0 {
                    reply = reply.footer(format!(
                        "{} expiring links were left out.",
                        export.withheld_links
                    ));
                }
                reply.file = Some(FileOut {
                    name: format!("playlist-{}.{extension}", playlist.id),
                    bytes: export.content.into_bytes(),
                });
                Ok(reply)
            }
            "clone" => {
                let source = self.named(caller, invocation).await?;
                let copy = store
                    .clone_playlist(user, source.id.into(), invocation.text("name"))
                    .await?;
                Ok(Reply::ok(format!("Copied to **{}**.", shown(&copy)))
                    .footer(copy.id.to_string()))
            }
            "visibility" => {
                let playlist = self.named(caller, invocation).await?;
                let visibility = match invocation.text("mode") {
                    Some("private") => Visibility::Private,
                    Some("unlisted") => Visibility::Unlisted,
                    Some("public") => Visibility::Public,
                    _ => {
                        return Ok(Reply::info(format!(
                            "**{}** is {}.",
                            shown(&playlist),
                            playlist.visibility.key()
                        )));
                    }
                };
                store
                    .set_playlist_visibility(user, playlist.id, visibility)
                    .await?;
                Ok(Reply::ok(format!(
                    "**{}** is now {}.",
                    shown(&playlist),
                    visibility.key()
                )))
            }
            "import" => self.import(caller, invocation).await,
            _ => refuse("Unknown playlist action."),
        }
    }

    pub(super) async fn add_to(
        &self,
        caller: Caller,
        playlist: PlaylistId,
        entries: Vec<Entry>,
    ) -> Outcome {
        let count = entries.len();
        let playlist = self
            .services
            .store
            .add_entries(caller.user, playlist, entries)
            .await?;
        let name = match playlist.kind {
            serenya_store::PlaylistKind::Favorites => "your favorites".to_owned(),
            serenya_store::PlaylistKind::Normal => format!("**{}**", shown(&playlist)),
        };
        Ok(Reply::ok(format!("Added {count} to {name}.")))
    }

    async fn import(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !self.config().features.import {
            return refuse("Importing is disabled on this bot.");
        }
        // One import per user at a time, held while fetching.
        let guard = self.services.store.begin_import(caller.user)?;
        let name = invocation.text("name");
        let (name, entries) = if let Some(file) = invocation.attachment("attachment") {
            if file.size > MAX_IMPORT_BYTES as u64 {
                return refuse("That file is too large.");
            }
            let bytes = self.download(&file.url, MAX_IMPORT_BYTES).await?;
            let document = parse_playlist_json(&bytes, &self.services.store.limits())?;
            (name.map_or(document.name, str::to_owned), document.entries)
        } else {
            let link = invocation.text("link").unwrap_or_default();
            if !link.starts_with("https://") && !link.starts_with("http://") {
                return refuse("Give a playlist link.");
            }
            let Resolution::Collection(found) = self
                .services
                .resolver
                .resolve(link, &Default::default())
                .await?
            else {
                return refuse("That link is not a playlist or album.");
            };
            let entries = found
                .tracks
                .iter()
                .take(self.config().limits.max_collection_import)
                .map(|t| Entry::from_track(t, MatchMode::Exact))
                .collect();
            (name.map_or(found.title, str::to_owned), entries)
        };
        let name = truncate(&name, self.services.store.limits().playlist_name_max);
        let playlist = guard.commit(&name, entries).await?;
        Ok(Reply::ok(format!(
            "Imported **{}** with {}.",
            shown(&playlist),
            counted(playlist.entry_count as u64, "track", "tracks")
        ))
        .footer(playlist.id.to_string()))
    }

    /// A user-supplied file, size-capped and subject to the URL policy.
    async fn download(&self, url: &str, limit: usize) -> Result<Vec<u8>, Failed> {
        let http = self.services.resolver.http();
        http.check_url(url)?;
        let mut response = http.send(ProviderId::Direct, http.get(url)).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| Failed::from(e.without_url()))?
        {
            if chunk.len() > limit - bytes.len() {
                return refuse("That file is too large.");
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    pub(super) async fn favorite(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        self.playlists_enabled()?;
        let store = &self.services.store;
        let favorites = store.favorites(caller.user).await?;
        match invocation.command.sub().unwrap_or_default() {
            "add" => {
                let entries = match self
                    .collect(caller, invocation, Purpose::Add(favorites.id))
                    .await?
                {
                    Ok(entries) => entries,
                    Err(menu) => return Ok(menu),
                };
                self.add_to(caller, favorites.id, entries).await
            }
            "remove" => {
                let text = invocation.text("positions").unwrap_or_default();
                let positions = parse_positions(text, favorites.entry_count)?;
                let (_, removed) = store
                    .remove_entries(caller.user, favorites.id, favorites.revision, positions)
                    .await?;
                Ok(Reply::ok(format!("Removed {removed}.")))
            }
            "list" => {
                let page = invocation.integer("page").unwrap_or(1).max(1);
                let (_, items) = store
                    .playlist_page(caller.user, favorites.id.into(), page, PER_PAGE)
                    .await?;
                Ok(
                    Reply::info(listing(&items.items, items.page, items.per_page))
                        .title("Favorites")
                        .footer(format!("Page {}/{}", items.page, items.total_pages))
                        .private(),
                )
            }
            _ => {
                let (_, entries) = store
                    .load_playlist(caller.user, favorites.id.into())
                    .await?;
                let shuffle = invocation.boolean("shuffle").unwrap_or(false);
                self.play_stored(caller, entries, shuffle, "your favorites")
                    .await
            }
        }
    }

    pub(super) async fn history(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !self.config().features.history {
            return refuse("History is disabled on this bot.");
        }
        let store = &self.services.store;
        match invocation.command.sub().unwrap_or_default() {
            "show" => {
                let page = invocation.integer("page").unwrap_or(1).max(1);
                let items = store.history_page(caller.user, page, PER_PAGE).await?;
                let lines: Vec<String> = items
                    .items
                    .iter()
                    .map(|i| format!("{} · <t:{}:R>", line(i.position, &i.entry), i.played_at))
                    .collect();
                let body = if lines.is_empty() {
                    "Nothing here yet.".to_owned()
                } else {
                    lines.join("\n")
                };
                Ok(Reply::info(body)
                    .title("History")
                    .footer(format!("Page {}/{}", items.page, items.total_pages))
                    .private())
            }
            "replay" => {
                let position = invocation.integer("position").unwrap_or(0);
                let item = store.history_get(caller.user, position).await?;
                self.play_stored(caller, vec![item.entry], false, "your history")
                    .await
            }
            _ => {
                let removed = store.clear_history(caller.user).await?;
                Ok(Reply::ok(format!(
                    "Cleared {}.",
                    counted(removed as u64, "entry", "entries")
                ))
                .private())
            }
        }
    }
}
