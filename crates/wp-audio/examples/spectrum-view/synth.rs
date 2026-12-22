//! Invented music and noise for judging and testing the bars. Mono, seeded,
//! the same on every run.

use std::f32::consts::TAU;

/// White noise in -1..1 (xorshift).
pub struct Noise(u32);

impl Noise {
    pub fn new(seed: u32) -> Self {
        Noise(seed | 1)
    }

    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// (Only the tests use it.)
#[allow(dead_code)]
pub fn sine(rate: f32, freq: f32, amp: f32, secs: f32) -> Vec<f32> {
    let step = f64::from(freq / rate);
    (0..(rate * secs) as usize)
        .map(|i| amp * ((i as f64 * step).fract() as f32 * TAU).sin())
        .collect()
}

pub fn white(rate: f32, amp: f32, secs: f32) -> Vec<f32> {
    let mut n = Noise::new(0x9E37_79B9);
    (0..(rate * secs) as usize)
        .map(|_| amp * n.next())
        .collect()
}

/// Pink noise (Paul Kellet's filter, made for 44.1 kHz).
pub fn pink(rate: f32, amp: f32, secs: f32) -> Vec<f32> {
    let mut b = [0f32; 6];
    let poles = [0.99886, 0.99332, 0.969, 0.8665, 0.55, -0.7616];
    let gains = [
        0.0555179, 0.0750759, 0.153852, 0.3104856, 0.5329522, -0.016898,
    ];
    white(rate, 1.0, secs)
        .into_iter()
        .map(|w| {
            for i in 0..6 {
                b[i] = poles[i] * b[i] + gains[i] * w;
            }
            amp * 0.15 * (b.iter().sum::<f32>() + w * 0.5362)
        })
        .collect()
}

/// A sweep from `from` to `to` Hz, equal time per octave.
pub fn sweep(rate: f32, from: f32, to: f32, amp: f32, secs: f32) -> Vec<f32> {
    let n = (rate * secs) as usize;
    let mut phase = 0f32;
    (0..n)
        .map(|i| {
            phase = (phase + from * (to / from).powf(i as f32 / n as f32) / rate).fract();
            amp * (phase * TAU).sin()
        })
        .collect()
}

/// A note with falling harmonics below 15 kHz.
fn note(rate: f32, freq: f32, t: f32, slope: f32, damping: f32) -> f32 {
    let count = ((15_000.0f32.min(rate * 0.45) / freq) as u32).min(40);
    (1..=count)
        .map(|h| {
            let h = h as f32;
            (TAU * (freq * h * t).fract()).sin() * h.powf(-slope) * (-damping * h * t).exp()
        })
        .sum()
}

const BEAT: f32 = 0.5; // 120 to the minute
const BASS: [f32; 4] = [55.0, 43.65, 65.41, 49.0];
const CHORDS: [[f32; 3]; 4] = [
    [220.0, 261.63, 329.63],
    [174.61, 220.0, 261.63],
    [261.63, 329.63, 392.0],
    [196.0, 246.94, 293.66],
];

/// Loud pop: kick, snare, hats, bass and chords, squashed to full scale.
pub fn pop(rate: f32, secs: f32) -> Vec<f32> {
    let mut noise = Noise::new(7);
    let mut last = 0.0;
    (0..(rate * secs) as usize)
        .map(|i| {
            let t = i as f32 / rate;
            let (beat, in_beat) = ((t / BEAT) as usize, t % BEAT);
            let bar = beat / 4 % 4;
            let n = noise.next();
            let high = n - last; // the noise with its lows taken out
            last = n;
            // The kick falls from 160 to 50 Hz.
            let kick_phase = 50.0 * in_beat + 110.0 / 30.0 * (1.0 - (-30.0 * in_beat).exp());
            let kick = (TAU * kick_phase).sin() * (-9.0 * in_beat).exp();
            let snare = if beat % 2 == 1 {
                (0.6 * n + 0.5 * (TAU * 190.0 * in_beat).sin()) * (-16.0 * in_beat).exp()
            } else {
                0.0
            };
            let hat = high * 0.14 * (-45.0 * (t % (BEAT / 2.0))).exp();
            let bass = note(rate, BASS[bar], t % (BEAT / 2.0), 1.4, 0.4);
            let chord: f32 = CHORDS[bar]
                .iter()
                .map(|&f| note(rate, f, t % (4.0 * BEAT), 1.2, 0.05))
                .sum();
            let mix = 0.9 * kick + 0.7 * snare + hat + 0.35 * bass + 0.14 * chord;
            (1.3 * mix).tanh() * 0.95
        })
        .collect()
}

/// Quiet acoustic music: one plucked string after another, peaks near
/// -20 dB, a little hiss.
pub fn acoustic(rate: f32, secs: f32) -> Vec<f32> {
    let mut noise = Noise::new(11);
    const PLUCK: f32 = 0.3;
    (0..(rate * secs) as usize)
        .map(|i| {
            let t = i as f32 / rate;
            let k = (t / PLUCK) as usize;
            // The last three notes ring on.
            let strings: f32 = (0..3.min(k + 1))
                .map(|back| {
                    let k = k - back;
                    let freq = CHORDS[k / 8 % 4][k % 3] * [0.5, 1.0, 1.0, 2.0][k % 4];
                    let since = t % PLUCK + back as f32 * PLUCK;
                    note(rate, freq, since, 1.5, 0.5) * (-2.0 * since).exp()
                })
                .sum();
            0.045 * strings + 0.0002 * noise.next()
        })
        .collect()
}

/// Bass-heavy dance music: a long low boom under a fast hat, little between.
pub fn bass(rate: f32, secs: f32) -> Vec<f32> {
    let mut noise = Noise::new(13);
    let mut last = 0.0;
    (0..(rate * secs) as usize)
        .map(|i| {
            let t = i as f32 / rate;
            let (beat, in_beat) = ((t / BEAT) as usize, t % BEAT);
            let n = noise.next();
            let high = n - last;
            last = n;
            // The boom falls from 90 to its note, and comes on two of three.
            let phase =
                BASS[beat / 8 % 4] * in_beat + 40.0 / 25.0 * (1.0 - (-25.0 * in_beat).exp());
            let boom = if beat % 3 < 2 {
                (TAU * phase).sin() * (-3.0 * in_beat).exp()
            } else {
                0.0
            };
            let clap = if beat % 4 == 2 {
                n * (-22.0 * in_beat).exp()
            } else {
                0.0
            };
            let hat = high * (-70.0 * (t % (BEAT / 4.0))).exp();
            (1.8 * (boom + 0.12 * clap + 0.04 * hat)).tanh() * 0.95
        })
        .collect()
}

/// Speech-like sound: syllables of a buzzing voice through three moving
/// resonances, hissing consonants between them, and a pause for breath.
pub fn speech(rate: f32, secs: f32) -> Vec<f32> {
    const SYLLABLE: f32 = 0.22;
    const VOWELS: [[f32; 3]; 4] = [
        [730.0, 1090.0, 2440.0],
        [270.0, 2290.0, 3010.0],
        [300.0, 870.0, 2240.0],
        [530.0, 1840.0, 2480.0],
    ];
    let mut noise = Noise::new(17);
    let mut last = 0.0;
    let mut phase = 0.0f32;
    (0..(rate * secs) as usize)
        .map(|i| {
            let t = i as f32 / rate;
            let (k, x) = ((t / SYLLABLE) as usize, (t / SYLLABLE).fract());
            let n = noise.next();
            let hiss = n - last;
            last = n;
            if k % 9 == 8 {
                return 0.0003 * n;
            }
            let pitch = 120.0 + 25.0 * (t * 2.1).sin() - 15.0 * x;
            phase = (phase + pitch / rate).fract();
            let vowel = VOWELS[k * 7 % 4];
            let count = (5_000.0 / pitch) as u32;
            let voice: f32 = (1..=count)
                .map(|h| {
                    let f = h as f32 * pitch;
                    let gain: f32 = vowel
                        .iter()
                        .zip([1.0, 0.5, 0.25])
                        .map(|(v, g)| g / (1.0 + ((f - v) / 90.0).powi(2)))
                        .sum();
                    (TAU * (h as f32 * phase).fract()).sin() * (gain + 0.02)
                })
                .sum();
            let open = ((x - 0.25) / 0.75).clamp(0.0, 1.0) * std::f32::consts::PI;
            let consonant = if x < 0.25 && k % 2 == 0 { 0.05 } else { 0.0 };
            0.25 * voice * open.sin() + consonant * hiss + 0.0003 * n
        })
        .collect()
}

/// A wall of sound: distorted chords and fast drums, squashed flat.
pub fn wall(rate: f32, secs: f32) -> Vec<f32> {
    let mut noise = Noise::new(19);
    let mut low = 0.0;
    (0..(rate * secs) as usize)
        .map(|i| {
            let t = i as f32 / rate;
            let (hit, in_hit) = ((t / 0.2) as usize, t % 0.2);
            let chord = BASS[(t / 2.0) as usize % 4] * 1.5;
            let guitars: f32 = [1.0, 1.4983, 2.0, 2.01]
                .iter()
                .map(|f| (TAU * (chord * f * t).fract()).sin())
                .sum();
            let n = noise.next();
            low += 0.3 * (n - low);
            let kick = (TAU * 60.0 * in_hit).sin() * (-14.0 * in_hit).exp();
            let snare = if hit % 2 == 1 {
                n * (-18.0 * in_hit).exp()
            } else {
                0.0
            };
            let mix = 0.6 * (4.0 * guitars).tanh() + kick + 0.8 * snare + 0.15 * low;
            (2.5 * mix).tanh() * 0.98
        })
        .collect()
}
