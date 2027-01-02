//! The single command registry used by slash, prefix and component input.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Playback,
    Voice,
    Queue,
    Discovery,
    Audio,
    Playlist,
    Personal,
    Information,
    Automation,
    Settings,
    Provider,
    System,
    Administration,
}

impl Group {
    pub const ALL: [Group; 13] = [
        Self::Playback,
        Self::Voice,
        Self::Queue,
        Self::Discovery,
        Self::Audio,
        Self::Playlist,
        Self::Personal,
        Self::Information,
        Self::Automation,
        Self::Settings,
        Self::Provider,
        Self::System,
        Self::Administration,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::Voice => "Voice",
            Self::Queue => "Queue",
            Self::Discovery => "Discovery",
            Self::Audio => "Audio",
            Self::Playlist => "Playlist",
            Self::Personal => "Personal",
            Self::Information => "Information",
            Self::Automation => "Automation",
            Self::Settings => "Settings",
            Self::Provider => "Provider",
            Self::System => "System",
            Self::Administration => "Administration",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Integer,
    Boolean,
    User,
    Attachment,
}

#[derive(Debug, Clone, Copy)]
pub struct Opt {
    pub name: &'static str,
    pub description: &'static str,
    pub kind: Kind,
    pub required: bool,
    pub choices: &'static [&'static str],
}

const fn opt(name: &'static str, description: &'static str, kind: Kind) -> Opt {
    Opt {
        name,
        description,
        kind,
        required: false,
        choices: &[],
    }
}

impl Opt {
    const fn required(mut self) -> Self {
        self.required = true;
        self
    }

    const fn choices(mut self, choices: &'static [&'static str]) -> Self {
        self.choices = choices;
        self
    }
}

/// How prefix positionals map onto options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Positional {
    /// Option names in order; the last may be greedy (joins the rest).
    Named {
        order: &'static [&'static str],
        greedy_last: bool,
    },
    /// All positionals form a compact duration stored in `time`.
    Time,
}

const fn named(order: &'static [&'static str]) -> Positional {
    Positional::Named {
        order,
        greedy_last: false,
    }
}

const fn greedy(order: &'static [&'static str]) -> Positional {
    Positional::Named {
        order,
        greedy_last: true,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Command {
    /// Full path, e.g. `play` or `playlist add`.
    pub path: &'static str,
    pub group: Group,
    pub description: &'static str,
    pub options: &'static [Opt],
    pub positional: Positional,
    pub slash_only: bool,
    pub permission: &'static str,
}

impl Command {
    pub fn root(&self) -> &'static str {
        self.path.split(' ').next().unwrap_or(self.path)
    }

    pub fn sub(&self) -> Option<&'static str> {
        self.path.split_once(' ').map(|(_, sub)| sub)
    }

    pub fn option(&self, name: &str) -> Option<&'static Opt> {
        self.options.iter().find(|o| o.name == name)
    }

    /// Conceptual syntax used by help.
    pub fn syntax(&self) -> String {
        let mut out = self.path.to_owned();
        for option in self.options {
            let (open, close) = if option.required {
                ('<', '>')
            } else {
                ('[', ']')
            };
            out.push(' ');
            out.push(open);
            out.push_str(option.name);
            out.push(close);
        }
        out
    }
}

pub const PROVIDERS: &[&str] = &[
    "youtube",
    "youtubemusic",
    "spotify",
    "soundcloud",
    "applemusic",
    "deezer",
    "netease",
    "qqmusic",
    "bilibili",
    "niconico",
    "audius",
    "jamendo",
    "audiomack",
    "bandcamp",
    "hearthis",
    "archive",
    "gdrive",
    "facebook",
    "tiktok",
    "twitch",
    "radio",
    "direct",
];
pub const VERSIONS: &[&str] = &[
    "original",
    "cover",
    "remix",
    "live",
    "instrumental",
    "sped-up",
    "slowed",
    "acoustic",
];
/// Vocal languages offered, as code and the name shown for it. Discord allows
/// at most 25 choices.
pub const LANGUAGES: [(&str, &str); 24] = [
    ("vi", "Tiếng Việt (Vietnamese)"),
    ("en", "English"),
    ("zh", "中文 普通话 (Mandarin)"),
    ("yue", "中文 粵語 (Cantonese)"),
    ("ja", "日本語 (Japanese)"),
    ("ko", "한국어 (Korean)"),
    ("th", "ไทย (Thai)"),
    ("id", "Bahasa Indonesia"),
    ("ms", "Bahasa Melayu (Malay)"),
    ("tl", "Filipino"),
    ("km", "ខ្មែរ (Khmer)"),
    ("lo", "ລາວ (Lao)"),
    ("hi", "हिन्दी (Hindi)"),
    ("es", "Español (Spanish)"),
    ("pt", "Português (Portuguese)"),
    ("fr", "Français (French)"),
    ("de", "Deutsch (German)"),
    ("it", "Italiano (Italian)"),
    ("ru", "Русский (Russian)"),
    ("ar", "العربية (Arabic)"),
    ("tr", "Türkçe (Turkish)"),
    ("pl", "Polski (Polish)"),
    ("nl", "Nederlands (Dutch)"),
    ("my", "မြန်မာ (Burmese)"),
];
const LANGUAGE_CODES: &[&str] = &{
    let mut codes = [""; LANGUAGES.len()];
    let mut i = 0;
    while i < LANGUAGES.len() {
        codes[i] = LANGUAGES[i].0;
        i += 1;
    }
    codes
};
/// The value of a preference that leaves it to the bot or to the server.
pub const AUTO: &str = "auto";
const fn or_auto<const N: usize>(choices: &[&'static str]) -> [&'static str; N] {
    assert!(choices.len() + 1 == N);
    let mut all = [AUTO; N];
    let mut i = 0;
    while i < choices.len() {
        all[i + 1] = choices[i];
        i += 1;
    }
    all
}
/// The languages the bot itself speaks.
const DISPLAY_LANGUAGES: &[&str] = &[AUTO, "en", "vi"];
const OWN_LANGUAGES: &[&str] = &or_auto::<{ LANGUAGE_CODES.len() + 1 }>(LANGUAGE_CODES);
const OWN_PROVIDERS: &[&str] = &or_auto::<{ PROVIDERS.len() + 1 }>(PROVIDERS);
const OWN_QUALITIES: &[&str] = &or_auto::<{ QUALITIES.len() + 1 }>(QUALITIES);
/// A preference that is on, off or left to the server.
pub const OWN_SWITCH: &[&str] = &[AUTO, "on", "off"];
pub const MODES: &[&str] = &["strict", "exact", "best"];
pub const SELECTS: &[&str] = &["auto", "manual"];
pub const UNITS: &[&str] = &["second", "minute", "hour"];
pub const LOOPS: &[&str] = &["off", "track", "queue", "all", "status"];
/// Forms of the player panel.
pub const PANELS: &[&str] = &["detailed", "compact"];
const OWN_PANELS: &[&str] = &[AUTO, "detailed", "compact"];
pub const QUALITIES: &[&str] = &[
    "performance",
    "turbo",
    "balanced",
    "quality",
    "premium",
    "max",
];
pub const SWITCH: &[&str] = &["on", "off", "status"];
pub const FILTER_MODES: &[&str] = &["on", "off", "toggle"];
pub const VISIBILITY: &[&str] = &["private", "unlisted", "public"];

/// Filter categories and their effect keys (COMMAND_SPEC section 6).
pub const FILTERS: &[(&str, &[&str])] = &[
    ("spatial", &["3d", "8d", "16d", "surround", "autopan"]),
    (
        "enhanced",
        &[
            "bassboost",
            "trebleboost",
            "vocalboost",
            "clarity",
            "denoise",
            "lofi",
        ],
    ),
    (
        "reverb",
        &[
            "small",
            "medium",
            "large",
            "bathroom",
            "chamber",
            "concert",
            "church",
            "cathedral",
            "arena",
            "cave",
            "plate",
            "spring",
            "gated",
            "reverse",
            "shimmer",
            "ambient",
            "modulated",
            "infinite",
            "vocal",
        ],
    ),
    (
        "stereo",
        &[
            "widener", "narrower", "enhancer", "swap", "mono", "left", "right",
        ],
    ),
    (
        "speed",
        &[
            "nightcore",
            "daycore",
            "slowed",
            "super-slowed",
            "sped-up",
            "tempo",
            "pitch",
            "slowed-reverb",
        ],
    ),
    (
        "transition",
        &["fade-in", "fade-out", "smooth", "crossfade", "smart-mix"],
    ),
];

/// Direct prefix shortcuts that would shadow a command or be too generic.
const SHORTCUT_NAMES: &[(&str, &str)] = &[
    ("small", "smallroom"),
    ("medium", "mediumroom"),
    ("large", "largeroom"),
    ("vocal", "vocalreverb"),
    ("reverse", "reversereverb"),
    ("swap", "channelswap"),
    ("left", "leftpan"),
    ("right", "rightpan"),
];

const ALIASES: &[(&str, &[&str])] = &[
    ("play", &["p"]),
    ("pause", &["pa"]),
    ("resume", &["res"]),
    ("stop", &["st"]),
    ("skip", &["s", "next"]),
    ("previous", &["pv", "prev", "back"]),
    ("replay", &["rp"]),
    ("fw", &["forward"]),
    ("rw", &["rewind"]),
    ("join", &["j"]),
    ("leave", &["l", "dc"]),
    ("reconnect", &["rc"]),
    ("247", &["24/7"]),
    ("queue", &["q"]),
    ("remove", &["r", "rm"]),
    ("move", &["mv"]),
    ("swap", &["sw"]),
    ("jump", &["jp"]),
    ("clear", &["cl"]),
    ("shuffle", &["sh"]),
    ("loop", &["repeat", "lp"]),
    ("deduplicate", &["dedup"]),
    ("search", &["find"]),
    ("volume", &["vol", "v"]),
    ("quality", &["qual"]),
    ("playlist", &["pl"]),
    ("favorite", &["fav"]),
    ("history", &["hist"]),
    ("nowplaying", &["np"]),
    ("songinfo", &["si"]),
    ("lyrics", &["ly"]),
    ("autoplay", &["ap"]),
    ("settings", &["setting"]),
    ("help", &["h", "?"]),
    ("cleanup", &["clean"]),
];

const PROVIDER: Opt = opt("provider", "Source provider", Kind::Text).choices(PROVIDERS);
const LANGUAGE: Opt =
    opt("language", "Original vocal language", Kind::Text).choices(LANGUAGE_CODES);
const VERSION: Opt = opt("version", "Recording version", Kind::Text).choices(VERSIONS);
const MODE: Opt = opt("mode", "Matching mode", Kind::Text).choices(MODES);
const SELECT: Opt = opt(
    "select",
    "Choose from the results (manual) or let the bot pick (auto)",
    Kind::Text,
)
.choices(SELECTS);
const PAGE: Opt = opt("page", "Page number", Kind::Integer);
const POSITIONS: Opt = opt("positions", "Positions such as 2,5-8,12", Kind::Text);
const FROM: Opt = opt("from", "Current position", Kind::Integer).required();
const TO: Opt = opt("to", "New position", Kind::Integer).required();
const POS1: Opt = opt("position1", "First position", Kind::Integer).required();
const POS2: Opt = opt("position2", "Second position", Kind::Integer).required();
const PLAYLIST: Opt = opt("playlist", "Playlist name or ID", Kind::Text).required();
const NAME: Opt = opt("name", "Playlist name", Kind::Text).required();
const QUERY: Opt = opt("query", "Search text or link", Kind::Text);
const ATTACHMENT: Opt = opt("attachment", "Audio file", Kind::Attachment);
const SHUFFLE: Opt = opt("shuffle", "Shuffle the new order", Kind::Boolean);

const PLAY: &[Opt] = &[QUERY, ATTACHMENT, PROVIDER, LANGUAGE, VERSION, MODE, SELECT];
const RADIO: &[Opt] = &[
    opt("name", "Station name", Kind::Text),
    opt("genre", "Genre, such as jazz", Kind::Text),
    opt("country", "Country name or two-letter code", Kind::Text),
    opt("language", "Spoken language, in English", Kind::Text),
];
const SEEK: &[Opt] = &[
    opt("amount", "Amount", Kind::Integer),
    opt("unit", "Unit", Kind::Text).choices(UNITS),
    opt("amount2", "Second amount", Kind::Integer),
    opt("unit2", "Second unit", Kind::Text).choices(UNITS),
    opt("amount3", "Third amount", Kind::Integer),
    opt("unit3", "Third unit", Kind::Text).choices(UNITS),
];
/// `tempo` takes a number where the others take a switch.
const SPEED_FILTER: &[Opt] = &[
    opt("effect", "Effect", Kind::Text).required(),
    opt(
        "mode",
        "on, off, toggle; for tempo a speed from 0.1 to 3.0",
        Kind::Text,
    ),
];

const FILTER: &[Opt] = &[
    // The effect choices are filled per category at registration.
    opt("effect", "Effect", Kind::Text).required(),
    opt("mode", "on, off or toggle", Kind::Text).choices(FILTER_MODES),
];

macro_rules! commands {
    ($($path:literal, $group:ident, $desc:literal, $opts:expr, $pos:expr, $perm:literal $(, $slash:ident)?;)*) => {
        pub const COMMANDS: &[Command] = &[$(Command {
            path: $path,
            group: Group::$group,
            description: $desc,
            options: $opts,
            positional: $pos,
            slash_only: !<[&str]>::is_empty(&[$(stringify!($slash))?]),
            permission: $perm,
        }),*];
    };
}

commands! {
    "play", Playback, "Play or queue a song or collection", PLAY, greedy(&["query"]), "Voice member";
    "radio", Playback, "Play an internet radio station", RADIO, greedy(&["name"]), "Voice member";
    "pause", Playback, "Pause playback", &[], named(&[]), "Track owner, session owner, admin";
    "resume", Playback, "Resume playback", &[], named(&[]), "Track owner, session owner, admin";
    "stop", Playback, "Stop and clear the queue", &[], named(&[]), "Session owner, admin";
    "skip", Playback, "Skip tracks", &[opt("amount", "How many", Kind::Integer), opt("force", "Skip without a vote", Kind::Boolean)], named(&["amount"]), "Owner or vote";
    "previous", Playback, "Go back in session history", &[opt("amount", "How many", Kind::Integer)], named(&["amount"]), "Authorized for the current track";
    "replay", Playback, "Restart the current or last track", &[], named(&[]), "Authorized for the current track";
    "seek", Playback, "Jump to a time", SEEK, Positional::Time, "Track owner, admin";
    "fw", Playback, "Fast forward", SEEK, Positional::Time, "Track owner, admin";
    "rw", Playback, "Rewind", SEEK, Positional::Time, "Track owner, admin";
    "steer", Playback, "Insert or play a track at a position",
        &[opt("query", "Search text or link", Kind::Text).required(), opt("position", "now, next or a queue number", Kind::Text).required(), PROVIDER, LANGUAGE, VERSION, MODE, SELECT],
        greedy(&["position", "query"]), "Queue rights";
    "join", Voice, "Join or move to a voice channel",
        &[opt("channel", "Channel, picked with # or given as a link", Kind::Text), opt("keep_session", "Keep the queue when moving", Kind::Boolean)], greedy(&["channel"]), "Voice member; move is bot owner only";
    "leave", Voice, "Disconnect and clear the session", &[], named(&[]), "Session owner, admin";
    "reconnect", Voice, "Reconnect the voice session", &[], named(&[]), "Session owner, admin";
    "247", Voice, "Stay connected when idle and go on with a radio station after a restart", &[opt("mode", "on, off or status; switches over without it", Kind::Text).choices(SWITCH)], named(&["mode"]), "Admin to change";
    "queue", Queue, "Show the queue", &[PAGE], named(&["page"]), "Everyone";
    "remove", Queue, "Remove queued tracks", &[POSITIONS, opt("owner", "Remove all of this user", Kind::User)], greedy(&["positions"]), "Entry owner, admin";
    "move", Queue, "Move a queued track", &[FROM, TO], named(&["from", "to"]), "Entry owner, admin";
    "swap", Queue, "Swap two queued tracks", &[POS1, POS2], named(&["position1", "position2"]), "Entry owner, admin";
    "jump", Queue, "Play a queued track now", &[opt("position", "Queue position", Kind::Integer).required()], named(&["position"]), "Owner of all passed tracks, admin";
    "clear", Queue, "Clear waiting tracks", &[], named(&[]), "Session owner, admin";
    "shuffle", Queue, "Shuffle waiting tracks", &[], named(&[]), "Session owner, admin";
    "loop", Queue, "Set looping", &[opt("mode", "off, track, queue, all or status; the next one without it", Kind::Text).choices(LOOPS)], named(&["mode"]), "Session owner, admin";
    "deduplicate", Queue, "Remove identical recordings", &[], named(&[]), "Session owner, admin";
    "search", Discovery, "Search without queueing",
        &[opt("query", "Search text", Kind::Text).required(), PROVIDER, LANGUAGE, opt("type", "Result type", Kind::Text).choices(&["track", "album", "artist", "playlist", "video"]), VERSION],
        greedy(&["query"]), "Everyone";
    "filter spatial", Audio, "Spatial effects", FILTER, named(&["effect", "mode"]), "Own profile";
    "filter enhanced", Audio, "Enhancement effects", FILTER, named(&["effect", "mode"]), "Own profile";
    "filter reverb", Audio, "Reverb effects", FILTER, named(&["effect", "mode"]), "Own profile";
    "filter stereo", Audio, "Stereo effects", FILTER, named(&["effect", "mode"]), "Own profile";
    "filter speed", Audio, "Speed and pitch effects", SPEED_FILTER, named(&["effect", "mode"]), "Own profile";
    "filter transition", Audio, "Transitions", FILTER, named(&["effect", "mode"]), "Own profile";
    "filter panel", Audio, "Open the filter panel", &[], named(&[]), "Own profile";
    "filter reset", Audio, "Reset your filters", &[opt("category", "Only this category", Kind::Text).choices(&["spatial", "enhanced", "reverb", "stereo", "speed", "transition"])], named(&["category"]), "Own profile";
    "volume", Audio, "Set how loud the bot plays", &[opt("percent", "0 to 1000, where 100 is normal; shows the volume without it", Kind::Integer)], named(&["percent"]), "Session owner, admin";
    "quality", Audio, "Show or set the output quality", &[opt("preset", "Quality preset", Kind::Text).choices(QUALITIES)], named(&["preset"]), "Everyone (own preference)";
    "playlist create", Playlist, "Create a playlist", &[NAME, opt("from_queue", "Snapshot the current queue", Kind::Boolean)], greedy(&["name"]), "Everyone";
    "playlist delete", Playlist, "Delete a playlist", &[PLAYLIST], greedy(&["playlist"]), "Playlist owner";
    "playlist rename", Playlist, "Rename a playlist", &[PLAYLIST, NAME], greedy(&["playlist", "name"]), "Playlist owner";
    "playlist list", Playlist, "List playlists", &[opt("user", "Another user's public playlists", Kind::User), PAGE], named(&["page"]), "Everyone";
    "playlist info", Playlist, "Show a playlist", &[PLAYLIST, PAGE], named(&["playlist", "page"]), "Visibility";
    "playlist add", Playlist, "Add to a playlist", &[PLAYLIST, QUERY, ATTACHMENT, PROVIDER, LANGUAGE, VERSION, MODE, SELECT], greedy(&["playlist", "query"]), "Playlist owner";
    "playlist remove", Playlist, "Remove from a playlist", &[PLAYLIST, opt("positions", "Positions such as 2,5-8", Kind::Text).required()], greedy(&["playlist", "positions"]), "Playlist owner";
    "playlist move", Playlist, "Move within a playlist", &[PLAYLIST, FROM, TO], named(&["playlist", "from", "to"]), "Playlist owner";
    "playlist swap", Playlist, "Swap within a playlist", &[PLAYLIST, POS1, POS2], named(&["playlist", "position1", "position2"]), "Playlist owner";
    "playlist shuffle", Playlist, "Shuffle the stored order", &[PLAYLIST], greedy(&["playlist"]), "Playlist owner";
    "playlist deduplicate", Playlist, "Remove identical recordings", &[PLAYLIST], greedy(&["playlist"]), "Playlist owner";
    "playlist play", Playlist, "Play a playlist", &[PLAYLIST, SHUFFLE], greedy(&["playlist"]), "Visibility";
    "playlist import", Playlist, "Import a snapshot", &[opt("link", "Playlist link", Kind::Text), ATTACHMENT, opt("name", "Playlist name", Kind::Text)], named(&["link"]), "Everyone";
    "playlist export", Playlist, "Export a playlist", &[PLAYLIST, opt("format", "File format", Kind::Text).choices(&["json", "txt"])], named(&["playlist", "format"]), "Visibility";
    "playlist clone", Playlist, "Copy a playlist", &[PLAYLIST, opt("name", "New name", Kind::Text)], named(&["playlist", "name"]), "Visibility";
    "playlist visibility", Playlist, "Show or change visibility", &[PLAYLIST, opt("mode", "Visibility", Kind::Text).choices(VISIBILITY)], named(&["playlist", "mode"]), "Playlist owner";
    "favorite add", Personal, "Add a favorite", &[QUERY], greedy(&["query"]), "Everyone";
    "favorite remove", Personal, "Remove favorites", &[opt("positions", "Positions such as 2,5-8", Kind::Text).required()], greedy(&["positions"]), "Everyone";
    "favorite list", Personal, "List favorites", &[PAGE], named(&["page"]), "Everyone";
    "favorite play", Personal, "Play your favorites", &[SHUFFLE], named(&[]), "Voice member";
    "history show", Personal, "Show your history", &[PAGE], named(&["page"]), "Own history";
    "history replay", Personal, "Queue an item from history", &[opt("position", "History position", Kind::Integer).required()], named(&["position"]), "Voice member";
    "history clear", Personal, "Clear your history", &[], named(&[]), "Own history";
    "nowplaying", Information, "Show the current track", &[], named(&[]), "Everyone";
    "songinfo", Information, "Recording details", &[QUERY], greedy(&["query"]), "Everyone";
    "lyrics", Information, "Show lyrics", &[QUERY, opt("provider", "Lyrics provider", Kind::Text), opt("format", "Lyrics format", Kind::Text).choices(&["auto", "synced", "plain"])], greedy(&["query"]), "Everyone";
    "autoplay", Automation, "Continue with related tracks", &[opt("mode", "on, off or status; switches over without it", Kind::Text).choices(SWITCH)], named(&["mode"]), "Session owner, admin";
    "sleep set", Automation, "Stop after a timer", &[opt("amount", "Duration", Kind::Integer).required(), opt("unit", "Unit", Kind::Text).choices(UNITS)], Positional::Time, "Session owner, admin";
    "sleep cancel", Automation, "Cancel the sleep timer", &[], named(&[]), "Session owner, admin";
    "settings user", Settings, "Your preferences", &[opt("display", "Language the bot answers you in", Kind::Text).choices(DISPLAY_LANGUAGES), opt("language", "Preferred vocal language", Kind::Text).choices(OWN_LANGUAGES), opt("provider", "Source provider", Kind::Text).choices(OWN_PROVIDERS), MODE, opt("history", "Keep listening history", Kind::Boolean), opt("lyrics", "Lyrics format", Kind::Text).choices(&["auto", "synced", "plain"]), opt("quality", "Quality preference", Kind::Text).choices(OWN_QUALITIES), opt("autoplay", "Autoplay preference", Kind::Text).choices(OWN_SWITCH), opt("panel", "How much the player panel shows for your songs", Kind::Text).choices(OWN_PANELS)], named(&[]), "Everyone";
    "settings guild", Settings, "Server settings", &[opt("prefix", "Command prefix", Kind::Text), opt("announce", "Announce tracks", Kind::Boolean), opt("vote_percent", "Votes needed, percent", Kind::Integer), opt("allowed_channels", "Text channel IDs, or `all`", Kind::Text), opt("queue_limit", "Maximum queue length", Kind::Integer), opt("voice_timeout", "Idle seconds before leaving", Kind::Integer), opt("quality", "Default quality", Kind::Text).choices(QUALITIES), opt("autoplay", "Default autoplay", Kind::Boolean), opt("music_only", "Leave out what is not music in YouTube videos", Kind::Boolean), opt("hints", "Tell now and then what else the bot can do", Kind::Boolean), opt("panel", "How much the player panel shows", Kind::Text).choices(PANELS)], named(&[]), "Admin";
    "settings reset", Settings, "Reset settings", &[opt("scope", "user or guild", Kind::Text).choices(&["user", "guild"])], named(&["scope"]), "Own, or admin for guild";
    "provider list", Provider, "Enabled providers", &[], named(&[]), "Everyone";
    "provider status", Provider, "Provider health", &[PROVIDER], named(&["provider"]), "Everyone";
    "provider info", Provider, "Provider details", &[opt("provider", "Provider", Kind::Text).required().choices(PROVIDERS)], named(&["provider"]), "Everyone";
    "help", System, "Command help", &[opt("command", "Command name", Kind::Text)], greedy(&["command"]), "Everyone";
    "ping", System, "Latency", &[], named(&[]), "Everyone";
    "stats", System, "Runtime statistics", &[], named(&[]), "Everyone";
    "about", System, "About Serenya", &[], named(&[]), "Everyone";
    "invite", System, "Invite link", &[], named(&[]), "Everyone";
    "support", System, "Support link", &[], named(&[]), "Everyone";
    "cleanup", Administration, "Delete recent bot and command messages", &[opt("amount", "Messages to check (1-2000)", Kind::Integer)], named(&["amount"]), "Manage Messages";
    "diagnostics guild", Administration, "Server diagnostics", &[], named(&[]), "Admin", slash_only;
    "diagnostics voice", Administration, "Voice diagnostics", &[], named(&[]), "Admin", slash_only;
    "admin reload", Administration, "Reload configuration", &[], named(&[]), "Bot owner", slash_only;
    "admin diagnostics", Administration, "Host diagnostics", &[], named(&[]), "Bot owner", slash_only;
    "admin provider-test", Administration, "Test providers", &[PROVIDER], named(&["provider"]), "Bot owner", slash_only;
    "admin cache", Administration, "Cache status or clear", &[opt("action", "status or clear", Kind::Text).choices(&["status", "clear"])], named(&["action"]), "Bot owner", slash_only;
    "admin sessions", Administration, "Active sessions", &[], named(&[]), "Bot owner", slash_only;
    "admin preflight", Administration, "Run capability checks", &[], named(&[]), "Bot owner", slash_only;
    "admin maintenance", Administration, "Maintenance mode", &[opt("mode", "on, off or status; switches over without it", Kind::Text).choices(SWITCH)], named(&["mode"]), "Bot owner", slash_only;
    "server list", Administration, "Servers the bot is in", &[PAGE], named(&["page"]), "Bot owner", slash_only;
    "benchmark", Administration, "Measure memory, CPU and speed", &[opt("seconds", "How long to measure, 1-300", Kind::Integer).required(), opt("probes", "Then test the providers and audio processing", Kind::Boolean)], named(&["seconds"]), "Bot owner", slash_only;
}

pub fn find(path: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.path == path)
}

/// What a prefix word refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
    Root(&'static str),
    /// Direct filter shortcut: category and effect.
    Effect(&'static str, &'static str),
}

/// Case-insensitive names, aliases and filter shortcuts. Fails on any
/// collision so ambiguity is caught at startup.
pub fn prefix_words() -> Result<HashMap<&'static str, Word>, String> {
    let mut words: HashMap<&'static str, Word> = HashMap::new();
    let mut insert = |name: &'static str, word: Word| match words.insert(name, word) {
        Some(previous) if previous != word => Err(format!("command word `{name}` is ambiguous")),
        _ => Ok(()),
    };
    for command in COMMANDS.iter().filter(|c| !c.slash_only) {
        insert(command.root(), Word::Root(command.root()))?;
    }
    for (root, aliases) in ALIASES {
        for alias in *aliases {
            insert(alias, Word::Root(root))?;
        }
    }
    for (category, effects) in FILTERS {
        for effect in *effects {
            let shortcut = SHORTCUT_NAMES
                .iter()
                .find(|(key, _)| key == effect)
                .map_or(*effect, |(_, name)| *name);
            // `slowed` etc. are unique; anything colliding fails here.
            insert(shortcut, Word::Effect(category, effect))?;
        }
    }
    Ok(words)
}
