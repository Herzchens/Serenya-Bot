//! Fixed preset constants. Formulas live in the processing modules; every
//! tunable number lives here. Values marked "spec" come from the DSP Formula
//! Specification v1.0, all others are calibration choices.

/// Output protection.
pub mod limiter {
    pub const CEILING: f32 = 0.98;
    /// Lookahead window in samples.
    pub const LOOKAHEAD: usize = 64;
    pub const RELEASE_S: f64 = 0.08;
}

pub mod spatial {
    /// SP01 virtual speaker angle in degrees (spec example).
    pub const SPEAKER_ANGLE_DEG: f64 = 30.0;
    /// SP01 head radius in metres and speed of sound (spec).
    pub const HEAD_RADIUS_M: f64 = 0.0875;
    pub const SOUND_SPEED: f64 = 343.0;
    /// Level of the sides at the near ear and at the far one. What is in the
    /// middle reaches both ears unchanged, so voices keep their colour.
    pub const GAIN_NEAR: f64 = 1.2;
    pub const GAIN_FAR: f64 = 0.5;
    /// Reflections carry no bass.
    pub const REFLECTION_HPF_HZ: f64 = 250.0;
    pub const THREE_D_TRIM_DB: f64 = -0.8;
    /// SP01 early reflections per ear: (delay samples, gain, low-pass Hz).
    pub const REFLECTIONS_LEFT: [(usize, f64, f64); 4] = [
        (331, 0.26, 6500.0),
        (557, 0.21, 5500.0),
        (883, 0.16, 4500.0),
        (1327, 0.12, 3600.0),
    ];
    pub const REFLECTIONS_RIGHT: [(usize, f64, f64); 4] = [
        (379, 0.26, 6500.0),
        (613, 0.21, 5500.0),
        (947, 0.16, 4500.0),
        (1409, 0.12, 3600.0),
    ];

    /// 8D: the legacy production chain
    /// `apulsator=hz=0.08:amount=0.85,aecho=0.8:0.88:40:0.4`.
    pub const EIGHT_D_HZ: f64 = 0.08;
    pub const EIGHT_D_AMOUNT: f64 = 0.85;
    pub const EIGHT_D_ECHO_IN: f32 = 0.8;
    pub const EIGHT_D_ECHO_OUT: f32 = 0.88;
    pub const EIGHT_D_ECHO_DELAY: usize = 1920;
    pub const EIGHT_D_ECHO_DECAY: f32 = 0.4;

    pub const AUTOPAN_HZ: f64 = 0.2;
    pub const AUTOPAN_DEPTH: f64 = 0.8;

    /// SP02: the rear speakers get the sides and a little of the middle above
    /// this frequency, later than the front.
    pub const SURROUND_HPF_HZ: f64 = 200.0;
    pub const SURROUND_DELAY: usize = 720;
    pub const SURROUND_REAR_SIDE: f64 = 0.6;
    pub const SURROUND_REAR_MID: f64 = 0.28;
    /// Level of the front sides at the near ear and at the far one.
    pub const SURROUND_NEAR: f32 = 1.15;
    pub const SURROUND_FAR: f32 = 0.6;
    /// Decorrelator all-pass sections (delay samples, coefficient).
    pub const DECORRELATOR_1: [(usize, f64); 3] = [(142, 0.5), (233, -0.45), (379, 0.4)];
    pub const DECORRELATOR_2: [(usize, f64); 3] = [(167, -0.5), (277, 0.45), (419, -0.4)];
    pub const SURROUND_PARTITION: usize = 256;
    /// Taps kept of a response after equalisation.
    pub const SURROUND_TAPS: usize = 512;
    pub const SURROUND_TRIM_DB: f64 = -1.0;
}

/// 16D.
pub mod orbit {
    use super::reverb::{SMALL, Space};

    /// Turns per second of the middle, and of the rest the other way round.
    pub const MIDDLE_HZ: f64 = 0.07;
    pub const REST_HZ: f64 = 0.045;
    /// Below this everything stays in the middle of the head.
    pub const BASS_HZ: f64 = 130.0;
    pub const MIDDLE: f64 = 0.95;
    pub const REST: f64 = 1.1;
    /// Part of the middle that goes with the rest.
    pub const SPILL: f64 = 0.28;
    /// Samples before the first ear hears anything.
    pub const LEAD: f64 = 2.0;
    /// Treble above this is lost behind the head, and behind the ears.
    pub const SHADOW_HZ: f64 = 1400.0;
    pub const BEHIND_HZ: f64 = 3500.0;
    /// How much of it, and the change of level at either ear.
    pub const FAR_HIGH: f64 = 0.8;
    pub const FAR_LOW: f64 = 0.35;
    pub const NEAR_LOW: f64 = 0.2;
    pub const NEAR_HIGH: f64 = 0.5;
    pub const BEHIND: f64 = 0.5;
    pub const ROOM: Space = Space {
        wet_db: -8.0,
        ..SMALL
    };
    pub const TRIM_DB: f64 = -1.0;
}

/// Reduction of background noise.
pub mod denoise {
    pub const FFT: usize = 2048;
    pub const HOP: usize = 512;
    pub const POWER_S: f64 = 0.08;
    /// The noise is the least of `PARTS` times `PART_FRAMES` frames, 8 s.
    pub const PARTS: usize = 8;
    pub const PART_FRAMES: usize = 94;
    pub const SETTLE_FRAMES: usize = 30;
    /// The minimum of a fluctuating power is below its mean by this factor.
    pub const BIAS: f32 = 2.2;
    pub const BAND_RATIO: f64 = 1.26;
    pub const BAND_BINS: usize = 8;
    /// Noise is at least this far below the loudest the band has been, which
    /// is forgotten slowly, unless it is as quiet as `ALWAYS_DB` (full scale).
    pub const LIMIT_DB: f64 = -17.0;
    pub const LOUDEST_S: f64 = 20.0;
    pub const ALWAYS_DB: f64 = -42.0;
    /// Bins below this hold no sound at all.
    pub const SILENCE: f32 = 1.0e-9;
    /// Weight of the last frame in the ratio of signal to noise.
    pub const DIRECTED: f32 = 0.96;
    pub const PRIOR_MIN: f32 = 0.003;
    /// What is left of the noise, so that the background does not pump.
    pub const FLOOR_DB: f64 = -18.0;
}

pub mod enhanced {
    pub const BASS_HZ: f64 = 110.0;
    pub const BASS_DB: f64 = 9.0;
    pub const BASS_SLOPE: f64 = 0.9;
    /// Clears the room above the bass that a shelf alone would muddy.
    pub const BASS_MUD: (f64, f64, f64) = (320.0, -2.0, 0.8);
    /// Below hearing, where a boost would only take headroom.
    pub const BASS_RUMBLE_HZ: f64 = 24.0;
    pub const BASS_TRIM_DB: f64 = -3.5;

    /// EN01 static filters: (frequency, gain dB, S or Q).
    pub const TREBLE_SHELF_1: (f64, f64, f64) = (3500.0, 4.5, 0.8);
    pub const TREBLE_PEAK: (f64, f64, f64) = (6500.0, -1.0, 1.8);
    pub const TREBLE_SHELF_2: (f64, f64, f64) = (10500.0, 3.0, 0.8);
    pub const TREBLE_TRIM_DB: f64 = -1.0;
    /// EN01 de-esser (spec).
    pub const DEESS_BAND: (f64, f64) = (5000.0, 9000.0);
    pub const DEESS_PEAK_HZ: f64 = 7000.0;
    pub const DEESS_PEAK_Q: f64 = 2.2;
    pub const DEESS_MAX_DB: f64 = 4.0;
    pub const DEESS_RATIO: f64 = 0.6;
    pub const DEESS_OFFSET_DB: f64 = 8.0;
    pub const DEESS_ENERGY_S: f64 = 0.01;
    pub const DEESS_ATTACK_S: f64 = 0.003;
    pub const DEESS_RELEASE_S: f64 = 0.08;
    pub const CONTROL_BLOCK: usize = 32;

    /// EN02: (frequency, gain dB, Q) for the middle.
    pub const VOCAL_EQ: [(f64, f64, f64); 3] =
        [(280.0, -3.0, 0.9), (2800.0, 3.5, 0.8), (6500.0, 1.0, 1.2)];
    /// Where a voice can be told from everything else.
    pub const VOICE_BAND: (f64, f64) = (350.0, 5000.0);
    pub const VOICE_LIFT_DB: f64 = 4.0;
    pub const VOICE_ROOM_DB: f64 = 6.0;
    /// This far below its usual level the voice is taken to pause.
    pub const VOICE_PAUSE_DB: f64 = 20.0;
    pub const VOICE_SILENCE_DB: f64 = -60.0;
    pub const VOCAL_GLIDE_S: f64 = 0.02;
    pub const VOCAL_TRIM_DB: f64 = -1.0;

    /// EN03 static EQ: frequencies and gains from the spec, Q/S chosen here.
    pub const CLARITY_PEAKS: [(f64, f64, f64); 3] =
        [(260.0, -3.0, 1.0), (850.0, -0.8, 1.0), (3200.0, 3.0, 0.8)];
    pub const CLARITY_SHELF: (f64, f64, f64) = (8500.0, 3.5, 0.8);
    pub const CLARITY_LOW_BAND: (f64, f64) = (180.0, 500.0);
    pub const CLARITY_HIGH_BAND: (f64, f64) = (1500.0, 4500.0);
    pub const CLARITY_MAX_DB: f64 = 3.0;
    pub const CLARITY_RATIO: f64 = 0.4;
    pub const CLARITY_OFFSET_DB: f64 = 3.0;
    pub const CLARITY_ATTACK_S: f64 = 0.02;
    pub const CLARITY_RELEASE_S: f64 = 0.15;
    pub const CLARITY_FFT: usize = 1024;
    pub const CLARITY_HOP: usize = 512;

    /// EN04 wow and flutter (amplitudes in seconds).
    pub const WOW_HZ: f64 = 0.6;
    pub const WOW_S: f64 = 0.0006;
    pub const FLUTTER_HZ: f64 = 7.3;
    pub const FLUTTER_S: f64 = 0.00004;
    /// Base delay in samples; at least `Fs * (WOW_S + FLUTTER_S) + 1`.
    pub const WOW_BASE_DELAY: usize = 48;
    /// Band limits (spec).
    pub const LOFI_LPF_HZ: f64 = 7600.0;
    pub const LOFI_HPF_HZ: f64 = 90.0;
    pub const SATURATION_DRIVE: f64 = 1.6;
    pub const SATURATION_BIAS: f64 = 0.12;
    /// Nothing above `LOFI_LPF_HZ` goes in, so twice the rate leaves room for
    /// every harmonic that can be heard.
    pub const OVERSAMPLE: usize = 2;
    pub const DC_BLOCK_HZ: f64 = 10.0;
    /// Gives back what the saturation takes.
    pub const LOFI_MAKEUP: f64 = 1.3;
    pub const BITS: u32 = 12;
    pub const NOISE_BAND: (f64, f64) = (300.0, 6000.0);
    /// Noise floor in dBFS RMS (spec).
    pub const NOISE_DB: f64 = -60.0;
}

pub mod stereo {
    /// Side gain above this frequency; the bass stays in the middle.
    pub const WIDENER_SHELF: (f64, f64) = (300.0, 6.0);
    /// Level of the diffuse copy of the middle that is added to the sides,
    /// which also widens music that is nearly mono.
    pub const WIDENER_DIFFUSE: f64 = 0.32;
    pub const DIFFUSE_HPF_HZ: f64 = 400.0;
    pub const WIDENER_TRIM_DB: f64 = -1.5;
    pub const NARROWER_SIDE: f32 = 0.5;
    /// ST01 side EQ (spec).
    pub const ENHANCER_LOW_SHELF: (f64, f64) = (180.0, -3.5);
    pub const ENHANCER_HIGH_SHELF: (f64, f64) = (1200.0, 4.5);
    pub const ENHANCER_PEAK: (f64, f64, f64) = (3500.0, 1.5, 1.0);
    pub const ENHANCER_DIFFUSE: f64 = 0.12;
    pub const ENHANCER_SLOPE: f64 = 0.8;
    pub const ENHANCER_CORRELATION_S: f64 = 0.1;
    /// Fixed pan position of the left/right panners in [-1, 1].
    pub const PAN_POSITION: f64 = 0.6;
}

pub mod speed {
    /// SD01/SD02 as exact ratios (source frames per output frame).
    pub const NIGHTCORE: (u32, u32) = (5, 4);
    pub const DAYCORE: (u32, u32) = (17, 20);
    /// SD03–SD05 speed factors (spec).
    pub const SLOWED: f64 = 0.85;
    pub const SUPER_SLOWED: f64 = 0.70;
    pub const SPED_UP: f64 = 1.25;
    pub const TEMPO: f64 = 1.10;
    pub const PITCH_SEMITONES: f64 = 2.0;

    /// Frame length and range in Hz of each band of the time stretch, the
    /// longest first; every length divides the one before it.
    pub const STRETCH_BANDS: [(usize, f64, f64); 3] = [
        (4096, 0.0, 800.0),
        (2048, 800.0, 4000.0),
        (1024, 4000.0, 24000.0),
    ];
    /// Rise of the high frequencies that counts as an attack.
    pub const STRETCH_ATTACK: f32 = 6.0;
    /// Resampler half width in taps and table phases.
    pub const SINC_HALF: usize = 32;
    pub const SINC_PHASES: usize = 512;
    /// Fixed latency of the pitch shifter node.
    pub const PITCH_LATENCY: usize = 4608;
}

pub mod reverb {
    /// RV05 after Dattorro; bandwidth and mix are chosen here.
    pub const PLATE_DECAY: f64 = 0.62;
    pub const PLATE_DAMPING_HZ: f64 = 8000.0;
    pub const PLATE_SEND: (f64, f64) = (130.0, 12000.0);
    pub const PLATE_MOD_HZ: f64 = 1.0;
    pub const PLATE_DRY: f32 = 0.85;
    pub const PLATE_WET: f32 = 0.45;

    /// RV06: crossover and the two branches
    /// (delay s, sections M, stretch K, coefficient a, RT60 s).
    pub const SPRING_CROSSOVER_HZ: f64 = 3200.0;
    pub const SPRING_LOW: (f64, usize, usize, f64, f64) = (0.045, 32, 7, -0.52, 2.2);
    pub const SPRING_HIGH: (f64, usize, usize, f64, f64) = (0.029, 18, 1, 0.58, 1.2);
    /// Length of the spring of each channel, relative to those delays: two
    /// springs that are never the same.
    pub const SPRING_LENGTHS: [f64; 2] = [1.0, 0.87];
    pub const SPRING_SEND_HZ: f64 = 150.0;
    /// Loop low-pass and reference frequency per branch.
    pub const SPRING_LOW_LOOP_HZ: f64 = 4000.0;
    pub const SPRING_HIGH_LOOP_HZ: f64 = 9000.0;
    pub const SPRING_LOW_REF_HZ: f64 = 1000.0;
    pub const SPRING_HIGH_REF_HZ: f64 = 5000.0;
    pub const SPRING_DRY: f32 = 0.85;
    pub const SPRING_WET: f32 = 0.32;

    /// RV07 gate thresholds, hold and ramp times.
    pub const GATE_OPEN_DB: f64 = -30.0;
    pub const GATE_HOLD_DB: f64 = -38.0;
    pub const GATE_HOLD_S: f64 = 0.18;
    pub const GATE_ENVELOPE_S: f64 = 0.01;
    pub const GATE_ATTACK_S: f64 = 0.005;
    pub const GATE_RELEASE_S: f64 = 0.06;
    pub const GATE_DRY: f32 = 0.75;
    pub const GATE_WET: f32 = 0.6;

    /// RV08: IR length, partition size, decay, tone and mix.
    pub const REVERSE_IR: usize = 36000;
    pub const REVERSE_BLOCK: usize = 256;
    pub const REVERSE_RT60_S: f64 = 0.75;
    pub const REVERSE_IR_LPF_HZ: f64 = 7000.0;
    pub const REVERSE_WET_DB: f64 = -4.5;

    /// RV09: the tail, an octave higher, goes back in with this gain.
    pub const SHIMMER_FEEDBACK: f64 = 0.5;
    pub const SHIMMER_SEMITONES: f64 = 12.0;

    /// RV12 cycle in seconds: capture, transition, freeze, transition.
    pub const FREEZE_CAPTURE_S: f64 = 4.0;
    pub const FREEZE_TRANSITION_S: f64 = 0.5;
    pub const FREEZE_HOLD_S: f64 = 6.0;

    /// FDN attenuation shelf corner frequencies.
    pub const SHELF_LOW_HZ: f64 = 400.0;
    pub const SHELF_HIGH_HZ: f64 = 4000.0;
    /// Rate of the drift of line `i`: the first plus `i` times the second.
    pub const DRIFT_HZ: f64 = 0.31;
    pub const DRIFT_HZ_STEP: f64 = 0.037;

    /// A room. The sizes set how fast echoes follow each other, `t60` how long
    /// the sound stays.
    #[derive(Clone, Copy)]
    pub struct Space {
        /// Longest line of the network in samples.
        pub longest: usize,
        /// (low, mid, high) RT60 in seconds.
        pub t60: [f64; 3],
        /// Time over which a sound is spread before it circulates.
        pub diffusion_ms: f64,
        pub pre_delay_ms: f64,
        /// High-pass and low-pass in Hz of what goes in.
        pub send: (f64, f64),
        /// Level of the wet signal against the dry one.
        pub wet_db: f64,
        /// Level of the first echoes against the tail.
        pub early: f32,
        /// Every how many lines drift, and by how many samples.
        pub drift: (usize, f64),
        /// Distinct echoes: (delay ms, gain, pan, low-pass Hz).
        pub echoes: &'static [(f64, f64, f64, f64)],
    }

    pub const SMALL: Space = Space {
        longest: 1900,
        t60: [0.5, 0.45, 0.3],
        diffusion_ms: 18.0,
        pre_delay_ms: 0.0,
        send: (180.0, 11000.0),
        wet_db: -7.0,
        early: 1.0,
        drift: (4, 5.0),
        echoes: &[],
    };
    pub const MEDIUM: Space = Space {
        longest: 2400,
        t60: [1.0, 0.9, 0.6],
        diffusion_ms: 32.0,
        pre_delay_ms: 6.0,
        wet_db: -6.5,
        early: 0.8,
        ..SMALL
    };
    pub const LARGE: Space = Space {
        longest: 2900,
        t60: [1.8, 1.6, 1.0],
        diffusion_ms: 50.0,
        pre_delay_ms: 14.0,
        wet_db: -6.0,
        early: 0.7,
        ..SMALL
    };
    /// Hard tiles: short, bright and close.
    pub const BATHROOM: Space = Space {
        longest: 1700,
        t60: [1.0, 1.15, 0.95],
        diffusion_ms: 12.0,
        send: (260.0, 15000.0),
        wet_db: -4.5,
        early: 1.1,
        ..SMALL
    };
    pub const CHAMBER: Space = Space {
        longest: 2500,
        t60: [1.5, 1.35, 0.8],
        diffusion_ms: 36.0,
        pre_delay_ms: 10.0,
        send: (160.0, 9000.0),
        wet_db: -6.0,
        early: 0.5,
        ..SMALL
    };
    pub const CONCERT: Space = Space {
        longest: 3700,
        t60: [2.7, 2.4, 1.5],
        diffusion_ms: 70.0,
        pre_delay_ms: 22.0,
        send: (140.0, 10000.0),
        wet_db: -5.5,
        early: 0.5,
        ..SMALL
    };
    pub const CHURCH: Space = Space {
        longest: 4300,
        t60: [4.2, 3.6, 1.9],
        diffusion_ms: 90.0,
        pre_delay_ms: 28.0,
        send: (150.0, 8000.0),
        wet_db: -4.5,
        early: 0.4,
        ..SMALL
    };
    pub const CATHEDRAL: Space = Space {
        longest: 5300,
        t60: [7.0, 6.0, 2.8],
        diffusion_ms: 130.0,
        pre_delay_ms: 40.0,
        send: (150.0, 7000.0),
        wet_db: -3.5,
        early: 0.3,
        ..SMALL
    };
    pub const ARENA: Space = Space {
        longest: 5000,
        t60: [4.6, 3.8, 1.8],
        diffusion_ms: 80.0,
        pre_delay_ms: 45.0,
        send: (170.0, 7500.0),
        wet_db: -4.5,
        early: 0.3,
        drift: (4, 6.0),
        // The far stands answer one after the other.
        echoes: &[
            (61.0, 0.42, -0.7, 6500.0),
            (83.0, 0.38, 0.6, 6000.0),
            (127.0, 0.32, -0.3, 5200.0),
            (171.0, 0.27, 0.8, 4600.0),
            (239.0, 0.2, -0.8, 3800.0),
        ],
    };
    /// Dark, with single echoes from the depth.
    pub const CAVE: Space = Space {
        longest: 5600,
        t60: [6.0, 4.8, 1.2],
        diffusion_ms: 110.0,
        pre_delay_ms: 20.0,
        send: (120.0, 4200.0),
        wet_db: -2.5,
        early: 0.5,
        drift: (4, 6.0),
        echoes: &[
            (97.0, 0.5, -0.6, 3600.0),
            (193.0, 0.42, 0.7, 2900.0),
            (311.0, 0.33, -0.3, 2300.0),
            (467.0, 0.24, 0.4, 1800.0),
        ],
    };
    pub const MODULATED: Space = Space {
        longest: 3100,
        t60: [2.8, 2.5, 1.6],
        diffusion_ms: 60.0,
        pre_delay_ms: 10.0,
        send: (180.0, 10000.0),
        wet_db: -4.5,
        early: 0.3,
        drift: (1, 34.0),
        echoes: &[],
    };
    pub const VOCAL: Space = Space {
        longest: 2600,
        t60: [1.5, 1.6, 1.1],
        diffusion_ms: 40.0,
        pre_delay_ms: 45.0,
        send: (320.0, 9000.0),
        wet_db: -6.0,
        early: 0.2,
        ..SMALL
    };
    /// Swells: the diffusion is long enough to be heard as a slow start.
    pub const AMBIENT: Space = Space {
        longest: 4700,
        t60: [7.0, 6.5, 3.6],
        diffusion_ms: 420.0,
        pre_delay_ms: 0.0,
        send: (200.0, 7000.0),
        wet_db: -2.5,
        early: 0.0,
        drift: (4, 9.0),
        echoes: &[],
    };
    pub const SHIMMER: Space = Space {
        longest: 3900,
        t60: [3.6, 3.4, 2.2],
        diffusion_ms: 120.0,
        pre_delay_ms: 0.0,
        send: (300.0, 9000.0),
        wet_db: -5.5,
        early: 0.0,
        drift: (4, 9.0),
        echoes: &[],
    };
    pub const INFINITE: Space = Space {
        longest: 3900,
        t60: [4.0, 3.6, 2.4],
        diffusion_ms: 110.0,
        pre_delay_ms: 0.0,
        send: (220.0, 7000.0),
        wet_db: -4.0,
        early: 0.0,
        drift: (4, 6.0),
        echoes: &[],
    };
    /// Reverb used by Slowed & Reverb.
    pub const SLOWED_REVERB: Space = Space {
        longest: 4100,
        t60: [3.2, 2.8, 1.5],
        diffusion_ms: 90.0,
        pre_delay_ms: 20.0,
        send: (170.0, 7500.0),
        wet_db: -5.0,
        early: 0.3,
        ..SMALL
    };
}

pub mod transition {
    pub const FADE_IN_S: f64 = 3.0;
    pub const FADE_OUT_S: f64 = 5.0;
    pub const CROSSFADE_S: f64 = 5.0;
    pub const SMOOTH_S: f64 = 8.0;
    /// Smoothing of the power/correlation estimates and of the gain `c`.
    pub const METER_S: f64 = 0.05;
    pub const GAIN_S: f64 = 0.02;
}

pub mod smart_mix {
    pub const LOW_BAND_HZ: f64 = 150.0;
    pub const HIGH_BAND_HZ: f64 = 4_000.0;
    /// Fade between the plain and the band-split mix at either end.
    pub const EDGE_S: f64 = 0.02;
    /// Tempo and loudness are taken from this much audio, bars from more.
    pub const TEMPO_S: f64 = 30.0;
    pub const BARS_S: f64 = 60.0;
    pub const MIN_SECONDS: f64 = 8.0;
    pub const MIN_BPM: f64 = 60.0;
    pub const MAX_BPM: f64 = 200.0;
    pub const PREFERRED_BPM: f64 = 120.0;
    /// `c_min`: below this the tempo is not trusted. Of 229 stretches of 29
    /// known songs, the wrong ones stay below 0.16.
    pub const MIN_CONFIDENCE: f64 = 0.2;
    /// What the snare and a change of the sound count next to the kick drum
    /// when looking for the first beat of a bar, and drums that fall together
    /// when two tracks are lined up.
    pub const BACKBEAT: f64 = 0.25;
    pub const CHANGE: f64 = 3.0;
    pub const DRUMS: f64 = 4.0;
    /// `s_max`.
    pub const MAX_STRETCH: f64 = 0.06;
    /// `N_beats`.
    pub const BEATS: f64 = 16.0;
    /// Limit of the loudness match.
    pub const MAX_GAIN_DB: f64 = 6.0;
}

/// Runtime graph management.
pub mod engine {
    /// Crossfade length when swapping graphs.
    pub const SWAP_FADE: usize = 1920;
    /// Source history replayed into a new graph before the switch point.
    pub const SWAP_WARMUP: usize = 24000;
    /// Longest rendered tail after the end of a track, in frames.
    pub const MAX_TAIL: usize = 48000 * 8;
    /// Tail rendering stops after `QUIET_FRAMES` below this peak.
    pub const QUIET_PEAK: f32 = 1.0e-4;
    pub const QUIET_FRAMES: usize = 12000;
}
