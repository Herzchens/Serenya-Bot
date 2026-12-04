//! Recording details and lyrics.

use resonare::lyrics::{Lyrics, LyricsProvider, LyricsRequest, RequestedFormat};
use resonare::{Resolution, TrackInfo};
use serenya_store::LyricsFormat;

use super::{App, Caller, Failed, Outcome, refuse};
use crate::commands::invocation::Invocation;
use crate::domain::input::format_time;
use crate::ui::reply::{DESCRIPTION_LIMIT, FileOut, Reply, escape, truncate};

fn text_of(lyrics: &Lyrics) -> String {
    let lines: Vec<&str> = lyrics.lines.iter().map(|l| l.text.as_str()).collect();
    lines.join("\n")
}

/// `[m:ss] line` for synced results.
fn timed(lyrics: &Lyrics) -> String {
    lyrics
        .lines
        .iter()
        .map(|l| match l.start {
            Some(at) => format!("[{}] {}", format_time(at), l.text),
            None => l.text.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl App {
    /// The track named by `query`, or the one playing.
    async fn subject(&self, caller: Caller, invocation: &Invocation) -> Result<TrackInfo, Failed> {
        if invocation.text("query").is_none() {
            let current = match self.session(caller.guild).await {
                Some(session) => {
                    session
                        .run(|s, _| s.queue.current().map(|e| e.track.clone()))
                        .await?
                }
                None => None,
            };
            return match current {
                Some(track) => Ok(track),
                None => refuse("Nothing is playing; give a query."),
            };
        }
        // `provider` of `lyrics` names a lyrics catalog, so only the query counts.
        let query = invocation.text("query").unwrap_or_default();
        match self
            .services
            .resolver
            .resolve(query, &Default::default())
            .await?
        {
            Resolution::Track(track) => Ok(*track),
            Resolution::Choices(tracks) => match tracks.into_iter().next() {
                Some(track) => Ok(track),
                None => refuse("No results."),
            },
            Resolution::Collection(_) => refuse("Give a single track."),
        }
    }

    pub(super) async fn song_info(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let track = self.subject(caller, invocation).await?;
        let mut reply = Reply::info(format!("**{}**", escape(&truncate(&track.title, 200))))
            .field("Artists", escape(&track.artist_line()))
            .field("Source", self.source_label(track.provider))
            .field(
                "Length",
                if track.live {
                    "live".to_owned()
                } else {
                    track.duration.map(format_time).unwrap_or_default()
                },
            )
            .thumbnail(track.artwork.clone());
        for (name, value) in [
            ("Album", track.album.as_deref()),
            ("ISRC", track.isrc.as_deref()),
            ("Vocal language", track.language.as_deref()),
        ] {
            if let Some(value) = value {
                reply = reply.field(name, escape(value));
            }
        }
        if track.url.starts_with("https://") && track.provider != resonare::ProviderId::Direct {
            reply = reply.field("Link", format!("<{}>", track.url));
        }
        Ok(reply)
    }

    pub(super) async fn lyrics(&self, caller: Caller, invocation: &Invocation) -> Outcome {
        let Some(service) = &self.services.lyrics else {
            return refuse("Lyrics are disabled on this bot.");
        };
        let provider = match invocation.text("provider") {
            Some(name) => match name.parse::<LyricsProvider>() {
                Ok(provider) => Some(provider),
                Err(_) => return refuse("Unknown lyrics provider."),
            },
            None => None,
        };
        let format = match invocation.text("format") {
            Some("synced") => RequestedFormat::Synced,
            Some("plain") => RequestedFormat::Plain,
            Some(_) => RequestedFormat::Auto,
            None => {
                match self
                    .services
                    .store
                    .user_settings(caller.user)
                    .await?
                    .lyrics_format
                {
                    LyricsFormat::Synced => RequestedFormat::Synced,
                    LyricsFormat::Plain => RequestedFormat::Plain,
                    LyricsFormat::Auto => RequestedFormat::Auto,
                }
            }
        };
        let track = self.subject(caller, invocation).await?;
        let lyrics = service
            .fetch(&track, &LyricsRequest { provider, format })
            .await?;
        let title = truncate(&lyrics.matched.title, 200);
        if lyrics.instrumental {
            return Ok(Reply::info("This recording is instrumental.").title(title));
        }
        let text = if format == RequestedFormat::Synced {
            timed(&lyrics)
        } else {
            text_of(&lyrics)
        };
        let escaped = escape(&text);
        let long = escaped.chars().count() > DESCRIPTION_LIMIT;
        let mut reply = Reply::info(escaped).title(title).footer(format!(
            "{} · matched recording",
            lyrics.provider.display_name()
        ));
        if long {
            reply.file = Some(FileOut {
                name: "lyrics.txt".into(),
                bytes: text.into_bytes(),
            });
        }
        Ok(reply)
    }
}
