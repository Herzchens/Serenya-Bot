//! Playlists, favorites and listening history.

use crate::tr;
use resonare::{ProviderId, Resolution, TrackInfo};
use serenya_store::{
    Entry, Error, ExportFormat, MAX_IMPORT_BYTES, MatchMode, Page, Playlist, PlaylistId,
    PlaylistRef, Visibility, parse_playlist_json,
};

use super::playback::Purpose;
use super::{App, Caller, Failed, Outcome, refuse, warn};
use crate::commands::invocation::Invocation;
use crate::commands::registry::COMMANDS;
use crate::domain::input::{format_time, parse_positions};
use crate::domain::queue::NewEntry;
use crate::ui::events::Event;
use crate::ui::reply::{
    Button, ButtonStyle, Choice, FileOut, Reply, Row, counted, escape, truncate,
};
use crate::ui::views::{link_label, name};

const PER_PAGE: usize = 10;

/// A list that is read page by page. Its name is part of the control ids.
#[derive(Clone, Copy)]
enum Paged {
    History,
    Favorites,
    /// The playlists of a user.
    Playlists(u64),
    Playlist(PlaylistId),
}

impl Paged {
    fn id(self) -> String {
        match self {
            Self::History => "history".into(),
            Self::Favorites => "favorites".into(),
            Self::Playlists(owner) => format!("playlists:{owner}"),
            Self::Playlist(id) => format!("playlist:{id}"),
        }
    }

    fn parse(id: &str) -> Option<Self> {
        match id.split_once(':') {
            None if id == "history" => Some(Self::History),
            None if id == "favorites" => Some(Self::Favorites),
            Some(("playlists", owner)) => owner.parse().ok().map(Self::Playlists),
            Some(("playlist", id)) => id.parse().ok().map(Self::Playlist),
            _ => None,
        }
    }
}
/// Discord allows this many options in one menu.
const MENU_LIMIT: usize = 25;

fn shown(playlist: &Playlist) -> String {
    escape(&truncate(&playlist.name, 100))
}

/// Who sees a playlist, in the language spoken.
fn visibility_name(visibility: Visibility) -> String {
    match visibility {
        Visibility::Private => tr!("value.private"),
        Visibility::Unlisted => tr!("value.unlisted"),
        Visibility::Public => tr!("value.public"),
    }
}

impl App {
    fn line(&self, position: usize, entry: &Entry) -> String {
        let track = entry.to_track_info();
        let length = track
            .duration
            .map_or_else(String::new, |d| format!(" `{}`", format_time(d)));
        let artists = entry.artists.join(", ");
        let by = if artists.is_empty() {
            String::new()
        } else {
            format!(" · {}", escape(&truncate(&artists, 60)))
        };
        let title = link_label(name(&track), 80);
        // Spotify asks for its mark and a link wherever it is the source.
        let title = if entry.provider == ProviderId::Spotify {
            format!(
                "{}[{title}](<{}>)",
                self.source_icon(entry.provider),
                entry.url
            )
        } else {
            title
        };
        format!("`{position}.` {title}{by}{length}")
    }

    fn listing(&self, entries: &[Entry], page: usize, per_page: usize) -> String {
        let first = (page - 1) * per_page + 1;
        let lines: Vec<String> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| self.line(first + i, e))
            .collect();
        if lines.is_empty() {
            tr!("library.empty")
        } else {
            lines.join("\n")
        }
    }

    /// Names the entries about to be shown that were stored as a link.
    async fn name_entries<'a>(&self, entries: impl IntoIterator<Item = &'a mut Entry>) {
        let mut unnamed: Vec<&mut Entry> = entries.into_iter().filter(|e| e.is_unnamed()).collect();
        let wanted: Vec<_> = unnamed
            .iter()
            .map(|e| (e.provider, e.provider_item_id.clone()))
            .collect();
        for track in self.describe(wanted).await {
            for entry in &mut unnamed {
                if entry.provider == track.provider && entry.provider_item_id == track.id {
                    **entry = Entry::from_track(&track, entry.match_mode);
                }
            }
        }
    }

    fn playlists_enabled(&self) -> Result<(), Failed> {
        if self.config().features.playlists {
            Ok(())
        } else {
            refuse(tr!("library.playlists_are_disabled_on_this"))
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
            return Ok(Reply::warn(tr!("library.create_a_playlist_first_playlist")).private());
        }
        let choices = own
            .iter()
            .take(MENU_LIMIT)
            .map(|p| Choice {
                value: p.id.to_string(),
                label: truncate(&p.name, 100),
                selected: false,
                emoji: None,
            })
            .collect();
        Ok(Reply::info(tr!("library.save_to_which_playlist"))
            .row(Row::Select {
                action: action.to_owned(),
                placeholder: tr!("library.pick_playlist"),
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
        Ok(Reply::ok(tr!("library.deleted", name = shown(&playlist))).spending())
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
            match self.look_up(&request.query, &request.options).await? {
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
            return refuse(tr!("library.there_is_nothing_to_play"));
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
                    let mut options = resonare::ResolveOptions::default();
                    options.mode = entry.match_mode;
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
            return refuse(tr!("library.none_of_the_entries_could"));
        }
        let count = queued.len();
        // One saved song is a request for it; a whole list has no link.
        let single = match queued.as_slice() {
            [only] => Some((only.track.provider, only.track.url.clone())),
            _ => None,
        };
        self.control(caller, move |state, actor, _| state.play(actor, queued))
            .await?;
        if let Some((provider, link)) = single {
            self.requested(caller.user, provider, &link);
        }
        let mut body = tr!("library.queued", count = count, label = label);
        if missed > 0 {
            body.push_str(&tr!("library.missed", count = missed));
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
                Ok(Reply::ok(tr!(
                    "library.created",
                    name = shown(&playlist),
                    tracks = counted(playlist.entry_count as u64, "track")
                ))
                .footer(playlist.id.to_string()))
            }
            "list" => {
                let owner = invocation.user("user").unwrap_or(user);
                self.playlist_list(caller, owner, page).await
            }
            "info" => {
                let playlist = self.named(caller, invocation).await?;
                self.playlist_info(caller, playlist.id, page).await
            }
            "delete" => {
                let playlist = self.named(caller, invocation).await?;
                if playlist.owner_id != user {
                    return refuse(tr!("library.only_the_playlist_s_owner"));
                }
                Ok(Reply::warn(tr!(
                    "library.confirm_delete",
                    name = shown(&playlist),
                    tracks = counted(playlist.entry_count as u64, "track")
                ))
                .row(Row::Buttons(vec![Button::new(
                    format!("delete:{}", playlist.id),
                    tr!("library.delete"),
                    ButtonStyle::Danger,
                )]))
                .private())
            }
            "rename" => {
                let playlist = self.named(caller, invocation).await?;
                let name = invocation.text("name").unwrap_or_default();
                let renamed = store.rename_playlist(user, playlist.id, name).await?;
                Ok(Reply::ok(tr!("library.renamed", name = shown(&renamed))))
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
                Ok(Reply::ok(tr!("queue.removed", what = removed)))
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
                Ok(Reply::ok(tr!("library.reordered", name = shown(&playlist))))
            }
            "shuffle" => {
                let playlist = self.named(caller, invocation).await?;
                store.shuffle_playlist(user, playlist.id).await?;
                Ok(Reply::ok(tr!("library.shuffled", name = shown(&playlist))))
            }
            "deduplicate" => {
                let playlist = self.named(caller, invocation).await?;
                let (_, removed) = store.deduplicate_playlist(user, playlist.id).await?;
                Ok(Reply::ok(tr!(
                    "queue.removed",
                    what = counted(removed as u64, "duplicate")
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
                let mut reply =
                    Reply::ok(tr!("library.exported", name = shown(&playlist))).private();
                if export.withheld_links > 0 {
                    reply =
                        reply.footer(tr!("library.links_left_out", count = export.withheld_links));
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
                Ok(Reply::ok(tr!("library.copied", name = shown(&copy)))
                    .footer(copy.id.to_string()))
            }
            "visibility" => {
                let playlist = self.named(caller, invocation).await?;
                let visibility = match invocation.text("mode") {
                    Some("private") => Visibility::Private,
                    Some("unlisted") => Visibility::Unlisted,
                    Some("public") => Visibility::Public,
                    _ => {
                        return Ok(Reply::info(tr!(
                            "library.visibility_is",
                            name = shown(&playlist),
                            visibility = visibility_name(playlist.visibility)
                        )));
                    }
                };
                store
                    .set_playlist_visibility(user, playlist.id, visibility)
                    .await?;
                Ok(Reply::ok(tr!(
                    "library.visibility_now",
                    name = shown(&playlist),
                    visibility = visibility_name(visibility)
                )))
            }
            "import" => self.import(caller, invocation).await,
            _ => refuse(tr!("library.unknown_playlist_action")),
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
            serenya_store::PlaylistKind::Favorites => tr!("library.your_favorites"),
            serenya_store::PlaylistKind::Normal => format!("**{}**", shown(&playlist)),
        };
        Ok(Reply::ok(tr!("library.added", count = count, name = name)))
    }

    async fn import(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !self.config().features.import {
            return refuse(tr!("library.importing_is_disabled_on_this"));
        }
        // One import per user at a time, held while fetching.
        let guard = self.services.store.begin_import(caller.user)?;
        let _turn = self.services.imports.acquire().await?;
        let name = invocation.text("name");
        let (name, entries) = if let Some(file) = invocation.attachment("attachment") {
            if file.size > MAX_IMPORT_BYTES as u64 {
                return refuse(tr!("library.that_file_is_too_large"));
            }
            let bytes = self.download(&file.url, MAX_IMPORT_BYTES).await?;
            let limits = self.services.store.limits();
            // Megabytes of JSON would hold up the commands of everybody else.
            let document =
                tokio::task::spawn_blocking(move || parse_playlist_json(&bytes, &limits)).await??;
            (name.map_or(document.name, str::to_owned), document.entries)
        } else {
            let link = invocation.text("link").unwrap_or_default();
            if !link.starts_with("https://") && !link.starts_with("http://") {
                return refuse(tr!("library.give_a_playlist_link"));
            }
            let Resolution::Collection(found) = self.look_up(link, &Default::default()).await?
            else {
                return refuse(tr!("library.that_link_is_not_a"));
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
        Ok(Reply::ok(tr!(
            "library.imported",
            name = shown(&playlist),
            tracks = counted(playlist.entry_count as u64, "track")
        ))
        .footer(playlist.id.to_string()))
    }

    /// A user-supplied file, size-capped and subject to the URL policy.
    async fn download(&self, url: &str, limit: usize) -> Result<Vec<u8>, Failed> {
        Ok(self.services.resolver.http().fetch(url, limit).await?)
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
                Ok(Reply::ok(tr!("queue.removed", what = removed)))
            }
            "list" => {
                let page = invocation.integer("page").unwrap_or(1).max(1);
                self.favorite_list(caller, favorites.id, page).await
            }
            _ => {
                let (_, entries) = store
                    .load_playlist(caller.user, favorites.id.into())
                    .await?;
                let shuffle = invocation.boolean("shuffle").unwrap_or(false);
                self.play_stored(caller, entries, shuffle, &tr!("library.your_favorites"))
                    .await
            }
        }
    }

    pub(super) async fn history(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        if !self.config().features.history {
            return refuse(tr!("library.history_is_disabled_on_this"));
        }
        let store = &self.services.store;
        match invocation.command.sub().unwrap_or_default() {
            "show" => {
                let page = invocation.integer("page").unwrap_or(1).max(1);
                self.history_list(caller, page).await
            }
            "replay" => {
                let position = invocation.integer("position").unwrap_or(0);
                let item = store.history_get(caller.user, position).await?;
                self.play_stored(
                    caller,
                    vec![item.entry],
                    false,
                    &tr!("library.your_history"),
                )
                .await
            }
            _ => {
                let removed = store.clear_history(caller.user).await?;
                Ok(Reply::ok(tr!(
                    "queue.cleared",
                    what = counted(removed as u64, "entry")
                ))
                .private())
            }
        }
    }

    async fn playlist_list(&self, caller: Caller, owner: u64, page: usize) -> Outcome {
        let all = self
            .services
            .store
            .list_playlists(caller.user, owner)
            .await?;
        let (page, pages, skip) = crate::ui::views::page_bounds(all.len(), page);
        let lines: Vec<String> = all
            .iter()
            .skip(skip)
            .take(PER_PAGE)
            .map(|p| {
                tr!(
                    "library.list_line",
                    name = shown(p),
                    tracks = counted(p.entry_count as u64, "track"),
                    visibility = visibility_name(p.visibility),
                    id = p.id
                )
            })
            .collect();
        let body = if lines.is_empty() {
            tr!("library.no_playlists")
        } else {
            lines.join("\n")
        };
        let reply = Reply::info(body)
            .title(tr!("library.playlists"))
            .footer(tr!("page", page = page, pages = pages))
            .private();
        Ok(self.turnable(reply, Paged::Playlists(owner), page, pages))
    }

    /// A page of a playlist, or its last one when it has become shorter.
    async fn stored_page(
        &self,
        caller: Caller,
        id: PlaylistId,
        page: usize,
    ) -> Result<(Playlist, Page<Entry>), Error> {
        let store = &self.services.store;
        let read = |page| store.playlist_page(caller.user, id.into(), page, PER_PAGE);
        match read(page).await {
            Err(Error::InvalidPosition { len, .. }) => read(len).await,
            found => found,
        }
    }

    async fn playlist_info(&self, caller: Caller, id: PlaylistId, page: usize) -> Outcome {
        let (playlist, mut items) = self.stored_page(caller, id, page).await?;
        self.name_entries(&mut items.items).await;
        let reply = Reply::info(self.listing(&items.items, items.page, items.per_page))
            .title(truncate(&playlist.name, 100))
            .footer(tr!(
                "library.info_footer",
                page = items.page,
                pages = items.total_pages,
                tracks = counted(items.total_items as u64, "track"),
                visibility = visibility_name(playlist.visibility),
                id = playlist.id
            ));
        Ok(self.turnable(reply, Paged::Playlist(id), items.page, items.total_pages))
    }

    async fn favorite_list(&self, caller: Caller, id: PlaylistId, page: usize) -> Outcome {
        let (_, mut items) = self.stored_page(caller, id, page).await?;
        self.name_entries(&mut items.items).await;
        let reply = Reply::info(self.listing(&items.items, items.page, items.per_page))
            .title(tr!("library.favorites"))
            .footer(tr!("page", page = items.page, pages = items.total_pages))
            .private();
        Ok(self.turnable(reply, Paged::Favorites, items.page, items.total_pages))
    }

    async fn history_list(&self, caller: Caller, page: usize) -> Outcome {
        let store = &self.services.store;
        let mut items = match store.history_page(caller.user, page, PER_PAGE).await {
            // It may have become shorter since the button was made.
            Err(Error::InvalidPosition { len, .. }) => {
                store.history_page(caller.user, len, PER_PAGE).await?
            }
            items => items?,
        };
        self.name_entries(items.items.iter_mut().map(|i| &mut i.entry))
            .await;
        let lines: Vec<String> = items
            .items
            .iter()
            .map(|i| {
                format!(
                    "{} · <t:{}:R>",
                    self.line(i.position, &i.entry),
                    i.played_at
                )
            })
            .collect();
        let body = if lines.is_empty() {
            tr!("library.nothing_yet")
        } else {
            lines.join("\n")
        };
        let reply = Reply::info(body)
            .title(tr!("settings.history"))
            .footer(tr!("page", page = items.page, pages = items.total_pages))
            .private();
        let mut reply = self.turnable(reply, Paged::History, items.page, items.total_pages);
        if !items.items.is_empty() {
            let choices = items.items.iter().map(|i| {
                let track = i.entry.to_track_info();
                Choice {
                    value: i.id.to_string(),
                    label: truncate(&format!("{}. {}", i.position, name(&track)), 100),
                    selected: false,
                    emoji: None,
                }
            });
            reply = reply.row(Row::Select {
                action: "again".into(),
                placeholder: tr!("library.play_again"),
                choices: choices.collect(),
            });
        }
        Ok(reply)
    }

    /// Adds the buttons that turn the pages, if there is more than one.
    fn turnable(&self, reply: Reply, list: Paged, page: usize, pages: usize) -> Reply {
        if pages < 2 {
            return reply;
        }
        let button = |verb: &str, icon: &str, to: usize, disabled| {
            let label = super::queue_panel::button_label(verb);
            let id = format!("turn:{verb}:{to}:{}", list.id());
            let mut button = Button::new(id, label, ButtonStyle::Secondary);
            button.emoji = self.icon(icon);
            button.disabled = disabled;
            button
        };
        let (first, last) = (page <= 1, page >= pages);
        reply.row(Row::Buttons(vec![
            button("first", "q_first", 1, first),
            button("prev", "q_prev", page.saturating_sub(1).max(1), first),
            button("refresh", "adv_refresh", page, false),
            button("next", "q_next", page + 1, last),
            button("last", "q_last", pages, last),
        ]))
    }

    /// Another page of a list; it replaces the one shown.
    pub(super) async fn turn_page(&self, caller: Caller, rest: &str) -> Outcome {
        let mut parts = rest.splitn(3, ':');
        // The verb only tells the buttons of one message apart.
        let (_, page, list) = (parts.next(), parts.next(), parts.next());
        let page = page.and_then(|p| p.parse::<usize>().ok());
        let (Some(page), Some(list)) = (page, list.and_then(Paged::parse)) else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        let store = &self.services.store;
        let features = &self.config().features;
        let reply = match list {
            Paged::History if !features.history => {
                return refuse(tr!("library.history_is_disabled_on_this"));
            }
            Paged::History => self.history_list(caller, page).await?,
            _ if !features.playlists => {
                return refuse(tr!("library.playlists_are_disabled_on_this"));
            }
            Paged::Favorites => {
                let favorites = store.favorites(caller.user).await?;
                self.favorite_list(caller, favorites.id, page).await?
            }
            Paged::Playlists(owner) => self.playlist_list(caller, owner, page).await?,
            Paged::Playlist(id) => self.playlist_info(caller, id, page).await?,
        };
        Ok(reply.in_place())
    }

    /// Queues what was chosen in the history.
    pub(super) async fn play_again(&self, caller: Caller, values: &[String]) -> Outcome {
        let Some(id) = values.first().and_then(|value| value.parse().ok()) else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        if !self.config().features.history {
            return refuse(tr!("library.history_is_disabled_on_this"));
        }
        self.accepting(caller)?;
        let store = &self.services.store;
        let Some(entry) = store.history_entry(caller.user, id).await? else {
            return warn(Event::Expired, tr!("body.expired"));
        };
        let label = tr!("library.your_history");
        self.play_stored(caller, vec![entry], false, &label).await
    }
}
