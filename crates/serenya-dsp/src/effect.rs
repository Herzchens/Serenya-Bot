//! The 50 effects and their declarative metadata.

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
    /// The lows, where bass boost works.
    Bass,
    /// Where a voice is understood: two lifts there make it shrill.
    Presence,
    /// The highs: two lifts add up, and lo-fi takes away what they lift.
    Treble,
    /// The background of the recording.
    Noise,
    /// One room at a time.
    Reverb,
    /// Stereo-field processing (surround also claims it).
    Stereo,
    /// A panner moving or placing the image.
    Pan,
    /// Which channel is heard on which side.
    Sides,
    /// Playback speed.
    Speed,
    Pitch,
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
            pub const ALL: [Effect; 50] = [$(Effect::$variant,)+];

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
    ThreeD, Spatial, "3d", "3D Audio", [Spatial], 2;
    EightD, Spatial, "8d", "8D Audio", [Spatial, Pan], 2;
    SixteenD, Spatial, "16d", "16D Audio", [Spatial, Pan], 14;
    Surround, Spatial, "surround", "Virtual Surround", [Spatial, Stereo], 3;
    AutoPan, Spatial, "autopan", "Auto Panner", [Spatial, Pan], 2;
    BassBoost, Enhanced, "bassboost", "Bass Boost", [Bass], 2;
    TrebleBoost, Enhanced, "trebleboost", "Treble Boost", [Treble], 3;
    VocalBoost, Enhanced, "vocalboost", "Vocal Boost", [Presence], 2;
    Clarity, Enhanced, "clarity", "Clarity", [Presence, Treble], 2;
    Denoise, Enhanced, "denoise", "Noise Reduction", [Noise], 3;
    Lofi, Enhanced, "lofi", "Lo-fi", [Treble], 17;
    SmallRoom, Reverb, "small", "Small Room", [Reverb], 8;
    MediumRoom, Reverb, "medium", "Medium Room", [Reverb], 8;
    LargeRoom, Reverb, "large", "Large Room", [Reverb], 8;
    Bathroom, Reverb, "bathroom", "Bathroom", [Reverb], 8;
    Chamber, Reverb, "chamber", "Chamber", [Reverb], 8;
    ConcertHall, Reverb, "concert", "Concert Hall", [Reverb], 9;
    ChurchHall, Reverb, "church", "Church Hall", [Reverb], 9;
    Cathedral, Reverb, "cathedral", "Cathedral", [Reverb], 9;
    Arena, Reverb, "arena", "Arena", [Reverb], 9;
    Cave, Reverb, "cave", "Cave", [Reverb], 10;
    Plate, Reverb, "plate", "Plate", [Reverb], 5;
    Spring, Reverb, "spring", "Spring", [Reverb], 12;
    Gated, Reverb, "gated", "Gated Reverb", [Reverb], 6;
    Reverse, Reverb, "reverse", "Reverse Reverb", [Reverb], 10;
    Shimmer, Reverb, "shimmer", "Shimmer", [Reverb], 30;
    Ambient, Reverb, "ambient", "Ambient", [Reverb], 11;
    Modulated, Reverb, "modulated", "Modulated Reverb", [Reverb], 11;
    Infinite, Reverb, "infinite", "Infinite Reverb", [Reverb], 8;
    VocalReverb, Reverb, "vocal", "Vocal Reverb", [Reverb], 9;
    Widener, Stereo, "widener", "Stereo Widener", [Stereo], 2;
    Narrower, Stereo, "narrower", "Stereo Narrower", [Stereo], 2;
    Enhancer, Stereo, "enhancer", "Stereo Enhancer", [Stereo], 2;
    Swap, Stereo, "swap", "Channel Swap", [Sides], 2;
    Mono, Stereo, "mono", "Mono", [Stereo, Spatial], 2;
    LeftPan, Stereo, "left", "Left Panner", [Stereo, Pan], 2;
    RightPan, Stereo, "right", "Right Panner", [Stereo, Pan], 2;
    Nightcore, Speed, "nightcore", "Nightcore", [Speed], 5;
    Daycore, Speed, "daycore", "Daycore", [Speed], 4;
    Slowed, Speed, "slowed", "Slowed", [Speed], 8;
    SuperSlowed, Speed, "super-slowed", "Super Slowed", [Speed], 9;
    SpedUp, Speed, "sped-up", "Sped Up", [Speed], 9;
    Tempo, Speed, "tempo", "Tempo Changer", [Speed], 9;
    Pitch, Speed, "pitch", "Pitch Shifter", [Pitch], 14;
    SlowedReverb, Speed, "slowed-reverb", "Slowed & Reverb", [Speed, Reverb], 17;
    FadeIn, Transition, "fade-in", "Fade In", [FadeIn], 2;
    FadeOut, Transition, "fade-out", "Fade Out", [FadeOut], 2;
    Smooth, Transition, "smooth", "Smooth Transition", [FadeIn, FadeOut, Mix], 2;
    Crossfade, Transition, "crossfade", "Crossfade", [FadeIn, FadeOut, Mix], 2;
    SmartMix, Transition, "smart-mix", "Smart Mix", [FadeIn, FadeOut, Mix], 2;
}

/// Extra budget units while [`BeatStretch`](crate::BeatStretch) runs.
pub const BEAT_STRETCH_UNITS: u32 = 9;

impl Effect {
    /// Looks up an effect by command key (case-insensitive).
    pub fn from_key(key: &str) -> Option<Effect> {
        Effect::ALL
            .into_iter()
            .find(|e| e.key().eq_ignore_ascii_case(key))
    }

    /// Whether it sounds otherwise for a while when it starts anew within a
    /// track: it goes around, has a long tail, or cuts the sound into pieces
    /// that then lie elsewhere.
    pub fn remembers(self) -> bool {
        use Effect::*;
        self.category() == Category::Reverb
            || matches!(
                self,
                EightD
                    | SixteenD
                    | AutoPan
                    | Lofi
                    | Slowed
                    | SuperSlowed
                    | SpedUp
                    | Tempo
                    | Pitch
                    | SlowedReverb
            )
    }

    /// Whether the two effects cannot be active together.
    pub fn conflicts_with(self, other: Effect) -> bool {
        self != other && self.claims().iter().any(|c| other.claims().contains(c))
    }
}
