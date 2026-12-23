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
    pub const GAIN_DIRECT: f32 = 0.82;
    pub const GAIN_CROSS: f32 = 0.55;
    /// SP01 early reflections per ear: (delay samples, gain, low-pass Hz).
    pub const REFLECTIONS_LEFT: [(usize, f32, f64); 4] = [
        (331, 0.12, 6000.0),
        (557, 0.09, 5000.0),
        (883, 0.07, 4000.0),
        (1327, 0.05, 3200.0),
    ];
    pub const REFLECTIONS_RIGHT: [(usize, f32, f64); 4] = [
        (379, 0.12, 6000.0),
        (613, 0.09, 5000.0),
        (947, 0.07, 4000.0),
        (1409, 0.05, 3200.0),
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

    /// SP02 STFT size / hop and coherence smoothing.
    pub const SURROUND_FFT: usize = 1024;
    pub const SURROUND_HOP: usize = 256;
    pub const SURROUND_COHERENCE_S: f64 = 0.05;
    pub const SURROUND_HPF_HZ: f64 = 200.0;
    /// Decorrelator all-pass sections (delay samples, coefficient).
    pub const DECORRELATOR_1: [(usize, f64); 3] = [(142, 0.5), (233, -0.45), (379, 0.4)];
    pub const DECORRELATOR_2: [(usize, f64); 3] = [(167, -0.5), (277, 0.45), (419, -0.4)];
    pub const SURROUND_PARTITION: usize = 256;
    /// Output trim after binaural summation.
    pub const SURROUND_GAIN: f32 = 0.7;
}

pub mod enhanced {
    pub const BASS_HZ: f64 = 110.0;
    pub const BASS_DB: f64 = 6.0;
    pub const BASS_SLOPE: f64 = 0.7;
    pub const BASS_TRIM_DB: f64 = -2.0;

    /// EN01 static filters (spec): (frequency, gain dB, S or Q).
    pub const TREBLE_SHELF_1: (f64, f64, f64) = (3500.0, 3.5, 0.8);
    pub const TREBLE_PEAK: (f64, f64, f64) = (6500.0, -1.0, 1.8);
    pub const TREBLE_SHELF_2: (f64, f64, f64) = (10500.0, 1.5, 0.8);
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

    /// EN02 (spec): Gaussian weighting (frequency, weight, sigma octaves).
    pub const VOCAL_WEIGHTS: [(f64, f64, f64); 3] = [
        (900.0, 0.25, 0.8),
        (1800.0, 0.45, 0.7),
        (3200.0, 0.30, 0.55),
    ];
    pub const VOCAL_MAX_DB: f64 = 4.0;
    pub const VOCAL_COHERENCE_POWER: f64 = 1.5;
    /// EN02 (spec): Mid EQ (frequency, gain dB, Q); side uses 25 % of the gain.
    pub const VOCAL_MID_EQ: [(f64, f64, f64); 3] =
        [(280.0, -2.0, 0.9), (1550.0, 1.8, 0.85), (3000.0, 2.8, 1.05)];
    pub const VOCAL_SIDE_RATIO: f64 = 0.25;
    pub const VOCAL_FFT: usize = 1024;
    pub const VOCAL_HOP: usize = 256;
    pub const VOCAL_COHERENCE_S: f64 = 0.05;

    /// EN03 static EQ: frequencies and gains from the spec, Q/S chosen here.
    pub const CLARITY_PEAKS: [(f64, f64, f64); 3] =
        [(260.0, -2.5, 1.0), (850.0, -0.8, 1.0), (2800.0, 1.8, 0.9)];
    pub const CLARITY_SHELF: (f64, f64, f64) = (9500.0, 1.8, 0.8);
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
    pub const OVERSAMPLE: usize = 4;
    pub const DC_BLOCK_HZ: f64 = 10.0;
    /// Reduced rate is `Fs / DECIMATION` = 24 kHz.
    pub const DECIMATION: usize = 2;
    pub const BITS: u32 = 12;
    pub const NOISE_BAND: (f64, f64) = (300.0, 6000.0);
    /// Noise floor in dBFS RMS (spec).
    pub const NOISE_DB: f64 = -60.0;
}

pub mod stereo {
    pub const WIDENER_SIDE: f32 = 1.5;
    pub const WIDENER_TRIM: f32 = 0.9;
    pub const NARROWER_SIDE: f32 = 0.5;
    /// ST01 side EQ (spec).
    pub const ENHANCER_LOW_SHELF: (f64, f64) = (180.0, -3.5);
    pub const ENHANCER_HIGH_SHELF: (f64, f64) = (1200.0, 2.0);
    pub const ENHANCER_PEAK: (f64, f64, f64) = (3500.0, 0.8, 1.0);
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

    pub const VOCODER_FFT: usize = 2048;
    pub const VOCODER_HOP: usize = 512;
    /// 20 ms segments, overlapped by half.
    pub const WSOLA_FRAME: usize = 960;
    /// A segment may move 15 ms either way to line up with the previous one.
    pub const WSOLA_SEARCH: usize = 720;
    /// Resampler half width in taps and table phases.
    pub const SINC_HALF: usize = 32;
    pub const SINC_PHASES: usize = 512;
    /// Fixed latency of the pitch shifter node.
    pub const PITCH_LATENCY: usize = 4096;
}

pub mod reverb {
    /// FDN-16 base delays in samples (spec).
    pub const BASE_DELAYS: [usize; 16] = [
        1429, 1553, 1667, 1789, 1907, 2027, 2143, 2267, 2389, 2503, 2617, 2741, 2857, 2971, 3089,
        3203,
    ];

    /// RV05 (spec): decay, damping; bandwidth and mix are chosen here.
    pub const PLATE_DECAY: f64 = 0.62;
    pub const PLATE_DAMPING_HZ: f64 = 8000.0;
    pub const PLATE_BANDWIDTH_HZ: f64 = 12000.0;
    pub const PLATE_MOD_HZ: f64 = 1.0;
    pub const PLATE_DRY: f32 = 0.85;
    pub const PLATE_WET: f32 = 0.4;

    /// RV06 (spec): crossover and the two branches
    /// (delay s, sections M, stretch K, coefficient a, RT60 s).
    pub const SPRING_CROSSOVER_HZ: f64 = 3200.0;
    pub const SPRING_LOW: (f64, usize, usize, f64, f64) = (0.045, 32, 7, -0.52, 2.2);
    pub const SPRING_HIGH: (f64, usize, usize, f64, f64) = (0.029, 18, 1, 0.58, 1.2);
    /// Loop low-pass and reference frequency per branch.
    pub const SPRING_LOW_LOOP_HZ: f64 = 4000.0;
    pub const SPRING_HIGH_LOOP_HZ: f64 = 9000.0;
    pub const SPRING_LOW_REF_HZ: f64 = 1000.0;
    pub const SPRING_HIGH_REF_HZ: f64 = 5000.0;
    pub const SPRING_DRY: f32 = 0.85;
    pub const SPRING_WET: f32 = 0.35;

    /// RV07 gate thresholds and hold (spec); ramp times chosen here.
    pub const GATE_OPEN_DB: f64 = -30.0;
    pub const GATE_HOLD_DB: f64 = -38.0;
    pub const GATE_HOLD_S: f64 = 0.18;
    pub const GATE_ENVELOPE_S: f64 = 0.01;
    pub const GATE_ATTACK_S: f64 = 0.005;
    pub const GATE_RELEASE_S: f64 = 0.06;
    pub const GATE_DRY: f32 = 0.85;
    pub const GATE_WET: f32 = 0.6;

    /// RV08: IR length and partition size (spec); decay, tone and mix chosen.
    pub const REVERSE_IR: usize = 36000;
    pub const REVERSE_BLOCK: usize = 256;
    pub const REVERSE_RT60_S: f64 = 0.75;
    pub const REVERSE_IR_LPF_HZ: f64 = 7000.0;
    pub const REVERSE_MIX: f32 = 0.35;

    /// RV09: cascade weight (spec); reverb and mix chosen here.
    pub const SHIMMER_BETA: f32 = 0.55;
    pub const SHIMMER_SEMITONES: f64 = 12.0;
    pub const SHIMMER_T60: [f64; 3] = [2.8, 2.5, 1.5];
    pub const SHIMMER_DRY: f32 = 0.75;
    pub const SHIMMER_WET: f32 = 0.3;

    /// RV10: FDN scale and RT60 (spec); buildup time chosen here.
    pub const AMBIENT_SCALE: f64 = 1.3;
    pub const AMBIENT_T60: [f64; 3] = [7.0, 6.0, 3.8];
    pub const AMBIENT_BUILDUP_S: f64 = 0.35;
    pub const AMBIENT_DRY: f32 = 0.75;
    pub const AMBIENT_WET: f32 = 0.45;

    /// RV11 (spec): `A_i = base + step * i` s, `f_i = base + step * i` Hz.
    pub const MOD_DEPTH_S: (f64, f64) = (0.00018, 0.000015);
    pub const MOD_RATE_HZ: (f64, f64) = (0.13, 0.037);

    /// RV12 cycle in seconds: capture, transition, freeze, transition.
    pub const FREEZE_CAPTURE_S: f64 = 4.0;
    pub const FREEZE_TRANSITION_S: f64 = 0.5;
    pub const FREEZE_HOLD_S: f64 = 6.0;
    pub const FREEZE_T60: [f64; 3] = [4.0, 3.5, 2.2];
    pub const FREEZE_DRY: f32 = 0.85;
    pub const FREEZE_WET: f32 = 0.35;

    /// FDN attenuation shelf corner frequencies.
    pub const SHELF_LOW_HZ: f64 = 400.0;
    pub const SHELF_HIGH_HZ: f64 = 4000.0;

    /// Air absorption in nepers per metre at the low and high shelf ends.
    pub const AIR_LOW: f64 = 0.0003;
    pub const AIR_HIGH: f64 = 0.006;
    /// Shelf corner used for per-reflection filters.
    pub const REFLECTION_SHELF_HZ: f64 = 2000.0;
    pub const DIFFUSION_COEFFICIENT: f64 = 0.6;
    /// Diffuser delays; a preset uses a prefix of this list.
    pub const DIFFUSION_DELAYS: [usize; 6] = [113, 241, 353, 467, 613, 797];

    /// Shoebox room for the image-source method (metres, absorption).
    #[derive(Clone, Copy)]
    pub struct Room {
        pub size: [f64; 3],
        pub source: [f64; 3],
        pub listener: [f64; 3],
        pub absorption: (f64, f64),
        pub order: u32,
    }

    /// A reverb built from early reflections, diffusion and FDN-16.
    #[derive(Clone, Copy)]
    pub struct Preset {
        /// FDN delay scale `k`.
        pub scale: f64,
        /// (low, mid, high) RT60 in seconds.
        pub t60: [f64; 3],
        pub room: Option<Room>,
        pub diffusers: usize,
        pub pre_delay_ms: f64,
        /// Input high-pass / low-pass in Hz (0 disables).
        pub input_band: (f64, f64),
        pub dry: f32,
        pub wet: f32,
        /// Weights of early reflections and late tail inside the wet signal.
        pub early: f32,
        pub late: f32,
    }

    const fn room(size: [f64; 3], absorption: (f64, f64), order: u32) -> Option<Room> {
        Some(Room {
            size,
            source: [size[0] * 0.37, size[1] * 0.71, size[2] * 0.43],
            listener: [size[0] * 0.55, size[1] * 0.29, size[2] * 0.4],
            absorption,
            order,
        })
    }

    pub const SMALL: Preset = Preset {
        scale: 0.4,
        t60: [0.45, 0.4, 0.28],
        room: room([4.0, 3.4, 2.6], (0.18, 0.35), 2),
        diffusers: 4,
        pre_delay_ms: 0.0,
        input_band: (0.0, 0.0),
        dry: 0.85,
        wet: 0.3,
        early: 0.55,
        late: 0.45,
    };
    pub const MEDIUM: Preset = Preset {
        scale: 0.6,
        t60: [0.85, 0.75, 0.5],
        room: room([7.0, 5.5, 3.2], (0.15, 0.3), 2),
        diffusers: 4,
        pre_delay_ms: 6.0,
        input_band: (0.0, 0.0),
        dry: 0.83,
        wet: 0.32,
        early: 0.45,
        late: 0.55,
    };
    pub const LARGE: Preset = Preset {
        scale: 0.85,
        t60: [1.5, 1.35, 0.85],
        room: room([13.0, 10.0, 4.5], (0.14, 0.3), 2),
        diffusers: 4,
        pre_delay_ms: 12.0,
        input_band: (0.0, 0.0),
        dry: 0.82,
        wet: 0.33,
        early: 0.4,
        late: 0.6,
    };
    pub const BATHROOM: Preset = Preset {
        scale: 0.35,
        t60: [1.0, 0.95, 0.7],
        room: room([2.4, 1.9, 2.4], (0.04, 0.08), 3),
        diffusers: 4,
        pre_delay_ms: 0.0,
        input_band: (0.0, 0.0),
        dry: 0.8,
        wet: 0.32,
        early: 0.6,
        late: 0.4,
    };
    /// RV01: order, RT60 and 0.4/0.6 weights from the spec.
    pub const CHAMBER: Preset = Preset {
        scale: 1.0,
        t60: [1.35, 1.15, 0.70],
        room: room([8.0, 6.0, 4.0], (0.12, 0.28), 2),
        diffusers: 4,
        pre_delay_ms: 0.0,
        input_band: (0.0, 0.0),
        dry: 0.82,
        wet: 0.33,
        early: 0.4,
        late: 0.6,
    };
    /// RV02: order, RT60 and 0.28/0.72 weights from the spec.
    pub const CONCERT: Preset = Preset {
        scale: 1.3,
        t60: [3.0, 2.6, 1.65],
        room: room([24.0, 36.0, 14.0], (0.12, 0.26), 3),
        diffusers: 6,
        pre_delay_ms: 0.0,
        input_band: (0.0, 0.0),
        dry: 0.8,
        wet: 0.35,
        early: 0.28,
        late: 0.72,
    };
    pub const CHURCH: Preset = Preset {
        scale: 1.6,
        t60: [4.2, 3.6, 2.0],
        room: room([20.0, 34.0, 15.0], (0.08, 0.2), 2),
        diffusers: 6,
        pre_delay_ms: 25.0,
        input_band: (0.0, 0.0),
        dry: 0.8,
        wet: 0.35,
        early: 0.3,
        late: 0.7,
    };
    pub const CATHEDRAL: Preset = Preset {
        scale: 1.8,
        t60: [6.8, 5.8, 2.8],
        room: room([32.0, 62.0, 28.0], (0.06, 0.18), 2),
        diffusers: 6,
        pre_delay_ms: 40.0,
        input_band: (0.0, 0.0),
        dry: 0.78,
        wet: 0.36,
        early: 0.25,
        late: 0.75,
    };
    /// RV03: scale, RT60 and 0.38/0.62 weights from the spec.
    pub const ARENA: Preset = Preset {
        scale: 1.6,
        t60: [5.2, 4.0, 2.0],
        room: None,
        diffusers: 2,
        pre_delay_ms: 0.0,
        input_band: (0.0, 0.0),
        dry: 0.8,
        wet: 0.34,
        early: 0.38,
        late: 0.62,
    };
    /// RV04: scale and RT60 from the spec.
    pub const CAVE: Preset = Preset {
        scale: 1.8,
        t60: [7.0, 5.2, 1.25],
        room: None,
        diffusers: 2,
        pre_delay_ms: 0.0,
        input_band: (0.0, 0.0),
        dry: 0.78,
        wet: 0.36,
        early: 0.45,
        late: 0.55,
    };
    pub const MODULATED: Preset = Preset {
        scale: 1.0,
        t60: [2.6, 2.3, 1.4],
        room: None,
        diffusers: 4,
        pre_delay_ms: 0.0,
        input_band: (0.0, 0.0),
        dry: 0.82,
        wet: 0.35,
        early: 0.0,
        late: 1.0,
    };
    pub const VOCAL: Preset = Preset {
        scale: 0.8,
        t60: [1.5, 1.4, 0.95],
        room: room([6.0, 5.0, 3.5], (0.15, 0.25), 2),
        diffusers: 4,
        pre_delay_ms: 22.0,
        input_band: (220.0, 9000.0),
        dry: 0.88,
        wet: 0.26,
        early: 0.3,
        late: 0.7,
    };
    /// Reverb used by Slowed & Reverb.
    pub const SLOWED_REVERB: Preset = Preset {
        scale: 1.3,
        t60: [2.8, 2.4, 1.3],
        room: None,
        diffusers: 4,
        pre_delay_ms: 20.0,
        input_band: (0.0, 0.0),
        dry: 0.78,
        wet: 0.34,
        early: 0.0,
        late: 1.0,
    };

    /// RV03 sparse reflections: (delay ms, gain, pan position).
    pub const ARENA_REFLECTIONS: [(f64, f64, f64); 8] = [
        (23.0, 0.60, -0.7),
        (37.0, 0.52, 0.6),
        (53.0, 0.46, -0.3),
        (71.0, 0.40, 0.8),
        (89.0, 0.34, -0.9),
        (113.0, 0.30, 0.2),
        (139.0, 0.25, -0.5),
        (167.0, 0.21, 0.5),
    ];
    /// RV04 reflections: (delay ms, gain, pan position, all-pass delay).
    pub const CAVE_REFLECTIONS: [(f64, f64, f64, usize); 9] = [
        (13.0, 0.55, -0.4, 89),
        (29.0, 0.50, 0.7, 131),
        (47.0, 0.44, -0.8, 173),
        (71.0, 0.40, 0.3, 211),
        (101.0, 0.34, -0.2, 263),
        (139.0, 0.30, 0.9, 307),
        (179.0, 0.25, -0.7, 353),
        (233.0, 0.21, 0.4, 401),
        (293.0, 0.17, -0.5, 449),
    ];
    pub const CAVE_ALLPASS: f64 = 0.5;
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
