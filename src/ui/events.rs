//! The approved cards of `response_spec.md`: each event has one title and one
//! role. Titles live in the language file as `event.<name>`.

use super::reply::{Reply, Tone};

macro_rules! events {
    ($($name:ident = $key:literal, $tone:ident;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Event {
            $($name,)*
        }

        impl Event {
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            pub fn key(self) -> &'static str {
                match self {
                    $(Self::$name => concat!("event.", $key),)*
                }
            }

            pub fn tone(self) -> Tone {
                match self {
                    $(Self::$name => Tone::$tone,)*
                }
            }
        }
    };
}

events! {
    Paused = "paused", Success;
    Resumed = "resumed", Success;
    Skipped = "skipped", Success;
    Restarted = "restarted", Success;
    Forward = "forward", Success;
    Rewind = "rewind", Success;
    Stopped = "stopped", Success;
    Joined = "joined", Success;
    Moved = "moved", Success;
    Left = "left", Success;
    Stay = "stay", Success;
    Sleep = "sleep", Success;
    Loop = "loop", Success;
    FilterReset = "filter_reset", Success;
    FavoriteAdded = "favorite_added", Success;
    FavoriteRemoved = "favorite_removed", Success;
    PlaylistCreated = "playlist_created", Success;
    HistoryCleared = "history_cleared", Success;
    Added = "added", Info;
    Started = "started", Success;
    Preparing = "preparing", Loading;
    Advert = "advert", Info;
    Reconnecting = "reconnecting", Loading;
    VoteSkip = "vote_skip", Info;
    Queue = "queue", Info;
    Search = "search", Info;
    Playlists = "playlists", Info;
    Favorites = "favorites", Info;
    History = "history", Info;
    Filters = "filters", Info;
    UserSettings = "user_settings", Info;
    ServerSettings = "server_settings", Info;
    Quality = "quality", Info;
    Providers = "providers", Info;
    Statistics = "statistics", Info;
    Diagnostics = "diagnostics", Info;
    Help = "help", Info;
    About = "about", Info;
    SongInfo = "song_info", Info;
    Lyrics = "lyrics", Info;
    NoVoice = "no_voice", Warning;
    WrongVoice = "wrong_voice", Warning;
    NothingPlaying = "nothing_playing", Warning;
    NotAllowed = "not_allowed", Warning;
    MoveDenied = "move_denied", Warning;
    Expired = "expired", Warning;
    QueueFull = "queue_full", Warning;
    BadPosition = "bad_position", Warning;
    BadInput = "bad_input", Warning;
    EffectFailed = "effect_failed", Error;
    PlaybackFailed = "playback_failed", Error;
    Fallback = "fallback", Warning;
    QueueEnded = "queue_ended", Neutral;
    Idle = "idle", Neutral;
    EmptyRoom = "empty_room", Neutral;
    HeldPaused = "held_paused", Neutral;
    Muted = "muted", Warning;
    Disconnected = "disconnected", Neutral;
    VoiceLost = "voice_lost", Error;
    Unstable = "unstable", Warning;
    Calm = "calm", Info;
    SleepDone = "sleep_done", Neutral;
}

impl Event {
    pub fn title(self) -> String {
        crate::language::text(self.key(), &[])
    }

    /// The compact card: title, then one direct line.
    pub fn card(self, body: impl Into<String>) -> Reply {
        Reply::info(body).toned(self.tone()).title(self.title())
    }
}
