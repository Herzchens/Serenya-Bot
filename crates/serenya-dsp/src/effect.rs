//! The 48 effects and their declarative metadata.

/// Effect category, matching the `/filter <category>` subcommands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Spatial,
    Enhanced,
    Reverb,
    Stereo,
    Speed,
    Transition,
}

impl Category {
    pub const ALL: [Category; 6] = [
        Category::Spatial,
        Category::Enhanced,
        Category::Reverb,
        Category::Stereo,
        Category::Speed,
        Category::Transition,
    ];

    /// Command key of the category.
    pub const fn key(self) -> &'static str {
        match self {
            Category::Spatial => "spatial",
            Category::Enhanced => "enhanced",
            Category::Reverb => "reverb",
            Category::Stereo => "stereo",
            Category::Speed => "speed",
            Category::Transition => "transition",
        }
    }
}

/// Exclusive resource claimed by an effect. Two different effects conflict when
/// their claim sets intersect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Claim {
    /// Spatial image (one spatial preset at a time; mono also claims it).
    Spatial,
    /// The single enhancement preset.
    Enhanced,
    Reverb,
    /// Stereo-field processing (surround also claims it).
    Stereo,
    /// A panner moving or placing the image.
    Pan,
    /// Playback speed or pitch.
    Speed,
    FadeIn,
    FadeOut,
    /// Overlapping two tracks.
    Mix,
}

macro_rules! effects {
    ($($variant:ident, $cat:ident, $key:literal, $name:literal, [$($claim:ident),+], $cost:literal;)+) => {
        /// All effects, in `COMMAND_SPEC.md` order.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum Effect {
            $($variant,)+
        }

        impl Effect {
            pub const ALL: [Effect; 48] = [$(Effect::$variant,)+];

            pub const fn category(self) -> Category {
                match self { $(Effect::$variant => Category::$cat,)+ }
            }

            /// Command argument, unique across all categories.
            pub const fn key(self) -> &'static str {
                match self { $(Effect::$variant => $key,)+ }
            }

            pub const fn display_name(self) -> &'static str {
                match self { $(Effect::$variant => $name,)+ }
            }

            pub const fn claims(self) -> &'static [Claim] {
                match self { $(Effect::$variant => &[$(Claim::$claim),+],)+ }
            }

            /// Estimated cost in budget units: one unit is about 0.1 % of one
            /// CPU core in real time on the reference benchmark
            /// (`cargo run --release --example bench`).
            pub const fn cost_units(self) -> u32 {
                match self { $(Effect::$variant => $cost,)+ }
            }
        }
    };
}

effects! {
    ThreeD, Spatial, "3d", "3D Audio", [Spatial], 4;
    EightD, Spatial, "8d", "8D Audio", [Spatial, Pan, Reverb], 4;
    Surround, Spatial, "surround", "Virtual Surround", [Spatial, Stereo], 20;
    AutoPan, Spatial, "autopan", "Auto Panner", [Spatial, Pan], 4;
    BassBoost, Enhanced, "bassboost", "Bass Boost", [Enhanced], 3;
    TrebleBoost, Enhanced, "trebleboost", "Treble Boost", [Enhanced], 4;
    VocalBoost, Enhanced, "vocalboost", "Vocal Boost", [Enhanced], 12;
    Clarity, Enhanced, "clarity", "Clarity", [Enhanced], 5;
    Lofi, Enhanced, "lofi", "Lo-fi", [Enhanced], 42;
    SmallRoom, Reverb, "small", "Small Room", [Reverb], 10;
    MediumRoom, Reverb, "medium", "Medium Room", [Reverb], 10;
    LargeRoom, Reverb, "large", "Large Room", [Reverb], 10;
    Bathroom, Reverb, "bathroom", "Bathroom", [Reverb], 13;
    Chamber, Reverb, "chamber", "Chamber", [Reverb], 10;
    ConcertHall, Reverb, "concert", "Concert Hall", [Reverb], 14;
    ChurchHall, Reverb, "church", "Church Hall", [Reverb], 12;
    Cathedral, Reverb, "cathedral", "Cathedral", [Reverb], 12;
    Arena, Reverb, "arena", "Arena", [Reverb], 10;
    Cave, Reverb, "cave", "Cave", [Reverb], 10;
    Plate, Reverb, "plate", "Plate", [Reverb], 6;
    Spring, Reverb, "spring", "Spring", [Reverb], 12;
    Gated, Reverb, "gated", "Gated Reverb", [Reverb], 6;
    Reverse, Reverb, "reverse", "Reverse Reverb", [Reverb], 15;
    Shimmer, Reverb, "shimmer", "Shimmer", [Reverb], 54;
    Ambient, Reverb, "ambient", "Ambient", [Reverb], 20;
    Modulated, Reverb, "modulated", "Modulated Reverb", [Reverb], 19;
    Infinite, Reverb, "infinite", "Infinite Reverb", [Reverb], 8;
    VocalReverb, Reverb, "vocal", "Vocal Reverb", [Reverb], 10;
    Widener, Stereo, "widener", "Stereo Widener", [Stereo], 3;
    Narrower, Stereo, "narrower", "Stereo Narrower", [Stereo], 3;
    Enhancer, Stereo, "enhancer", "Stereo Enhancer", [Stereo], 4;
    Swap, Stereo, "swap", "Channel Swap", [Stereo], 3;
    Mono, Stereo, "mono", "Mono", [Stereo, Spatial], 3;
    LeftPan, Stereo, "left", "Left Panner", [Stereo, Pan], 3;
    RightPan, Stereo, "right", "Right Panner", [Stereo, Pan], 3;
    Nightcore, Speed, "nightcore", "Nightcore", [Speed], 6;
    Daycore, Speed, "daycore", "Daycore", [Speed], 6;
    Slowed, Speed, "slowed", "Slowed", [Speed], 60;
    SuperSlowed, Speed, "super-slowed", "Super Slowed", [Speed], 70;
    SpedUp, Speed, "sped-up", "Sped Up", [Speed], 51;
    Tempo, Speed, "tempo", "Tempo Changer", [Speed], 55;
    Pitch, Speed, "pitch", "Pitch Shifter", [Speed], 15;
    SlowedReverb, Speed, "slowed-reverb", "Slowed & Reverb", [Speed, Reverb], 70;
    FadeIn, Transition, "fade-in", "Fade In", [FadeIn], 1;
    FadeOut, Transition, "fade-out", "Fade Out", [FadeOut], 2;
    Smooth, Transition, "smooth", "Smooth Transition", [FadeIn, FadeOut, Mix], 2;
    Crossfade, Transition, "crossfade", "Crossfade", [FadeIn, FadeOut, Mix], 2;
    SmartMix, Transition, "smart-mix", "Smart Mix", [FadeIn, FadeOut, Mix, Speed], 2;
}

/// Extra budget units while [`BeatStretch`](crate::BeatStretch) runs.
pub const BEAT_STRETCH_UNITS: u32 = 51;

impl Effect {
    /// Looks up an effect by command key (case-insensitive).
    pub fn from_key(key: &str) -> Option<Effect> {
        Effect::ALL
            .into_iter()
            .find(|e| e.key().eq_ignore_ascii_case(key))
    }

    /// Whether the two effects cannot be active together.
    pub fn conflicts_with(self, other: Effect) -> bool {
        self != other && self.claims().iter().any(|c| other.claims().contains(c))
    }
}
