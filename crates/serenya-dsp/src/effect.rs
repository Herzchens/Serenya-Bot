//! The 48 candidate effects and their declarative metadata.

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
    ($($variant:ident, $cat:ident, $key:literal, $name:literal, [$($claim:ident),+], $cost:literal, $valid:literal;)+) => {
        /// All candidate effects, in `COMMAND_SPEC.md` order.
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

            /// Implemented and covered by numerical tests. Only validated
            /// effects can be enabled.
            pub const fn validated(self) -> bool {
                match self { $(Effect::$variant => $valid,)+ }
            }
        }
    };
}

effects! {
    ThreeD, Spatial, "3d", "3D Audio", [Spatial], 4, true;
    EightD, Spatial, "8d", "8D Audio", [Spatial, Pan, Reverb], 4, true;
    Surround, Spatial, "surround", "Virtual Surround", [Spatial, Stereo], 20, true;
    AutoPan, Spatial, "autopan", "Auto Panner", [Spatial, Pan], 4, true;
    BassBoost, Enhanced, "bassboost", "Bass Boost", [Enhanced], 3, true;
    TrebleBoost, Enhanced, "trebleboost", "Treble Boost", [Enhanced], 4, true;
    VocalBoost, Enhanced, "vocalboost", "Vocal Boost", [Enhanced], 12, true;
    Clarity, Enhanced, "clarity", "Clarity", [Enhanced], 5, true;
    Lofi, Enhanced, "lofi", "Lo-fi", [Enhanced], 42, true;
    SmallRoom, Reverb, "small", "Small Room", [Reverb], 10, true;
    MediumRoom, Reverb, "medium", "Medium Room", [Reverb], 10, true;
    LargeRoom, Reverb, "large", "Large Room", [Reverb], 10, true;
    Bathroom, Reverb, "bathroom", "Bathroom", [Reverb], 13, true;
    Chamber, Reverb, "chamber", "Chamber", [Reverb], 10, true;
    ConcertHall, Reverb, "concert", "Concert Hall", [Reverb], 14, true;
    ChurchHall, Reverb, "church", "Church Hall", [Reverb], 12, true;
    Cathedral, Reverb, "cathedral", "Cathedral", [Reverb], 12, true;
    Arena, Reverb, "arena", "Arena", [Reverb], 10, true;
    Cave, Reverb, "cave", "Cave", [Reverb], 10, true;
    Plate, Reverb, "plate", "Plate", [Reverb], 6, true;
    Spring, Reverb, "spring", "Spring", [Reverb], 12, true;
    Gated, Reverb, "gated", "Gated Reverb", [Reverb], 6, true;
    Reverse, Reverb, "reverse", "Reverse Reverb", [Reverb], 15, true;
    Shimmer, Reverb, "shimmer", "Shimmer", [Reverb], 54, true;
    Ambient, Reverb, "ambient", "Ambient", [Reverb], 20, true;
    Modulated, Reverb, "modulated", "Modulated Reverb", [Reverb], 19, true;
    Infinite, Reverb, "infinite", "Infinite Reverb", [Reverb], 8, true;
    VocalReverb, Reverb, "vocal", "Vocal Reverb", [Reverb], 10, true;
    Widener, Stereo, "widener", "Stereo Widener", [Stereo], 3, true;
    Narrower, Stereo, "narrower", "Stereo Narrower", [Stereo], 3, true;
    Enhancer, Stereo, "enhancer", "Stereo Enhancer", [Stereo], 4, true;
    Swap, Stereo, "swap", "Channel Swap", [Stereo], 3, true;
    Mono, Stereo, "mono", "Mono", [Stereo, Spatial], 3, true;
    LeftPan, Stereo, "left", "Left Panner", [Stereo, Pan], 3, true;
    RightPan, Stereo, "right", "Right Panner", [Stereo, Pan], 3, true;
    Nightcore, Speed, "nightcore", "Nightcore", [Speed], 6, true;
    Daycore, Speed, "daycore", "Daycore", [Speed], 6, true;
    Slowed, Speed, "slowed", "Slowed", [Speed], 60, true;
    SuperSlowed, Speed, "super-slowed", "Super Slowed", [Speed], 70, true;
    SpedUp, Speed, "sped-up", "Sped Up", [Speed], 51, true;
    Tempo, Speed, "tempo", "Tempo Changer", [Speed], 55, true;
    Pitch, Speed, "pitch", "Pitch Shifter", [Speed], 15, true;
    SlowedReverb, Speed, "slowed-reverb", "Slowed & Reverb", [Speed, Reverb], 70, true;
    FadeIn, Transition, "fade-in", "Fade In", [FadeIn], 1, true;
    FadeOut, Transition, "fade-out", "Fade Out", [FadeOut], 2, true;
    Smooth, Transition, "smooth", "Smooth Transition", [FadeIn, FadeOut, Mix], 2, true;
    Crossfade, Transition, "crossfade", "Crossfade", [FadeIn, FadeOut, Mix], 2, true;
    SmartMix, Transition, "smart-mix", "Smart Mix", [FadeIn, FadeOut, Mix, Speed], 2, false;
}

/// Extra budget units while [`BeatStretch`](crate::BeatStretch) runs.
pub const BEAT_STRETCH_UNITS: u32 = 51;

impl Effect {
    /// Built but not validated: usable only where a host opts in.
    pub const fn experimental(self) -> bool {
        matches!(self, Effect::SmartMix)
    }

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
