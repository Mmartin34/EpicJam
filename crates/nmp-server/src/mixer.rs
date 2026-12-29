//! Mixes: one for each musician, and the recording's.
//!
//! Each musician receives "everybody but me" (+ drums, sequence, clicks): hearing your own
//! instrument delayed by a network round trip is very disturbing, so musicians
//! monitor themselves locally (audio interface direct monitoring or the client's
//! software monitor) and the server removes their contribution.
//!
//! Each listener has their own volumes (`nmp_core::hear`). Done in O(N) instead of O(N²)
//! while they leave them at 0 dB: build the bus of everybody at 0 dB once, then for each
//! listener add only what differs ([`difference`]): their own signal removed, and the
//! musicians they turned up, down or to a side.
//!
//! The recording has a bus of its own, with the faders of the control room: nothing done
//! there is heard by the musicians, and nothing they do for themselves is recorded.
//!
//! Sources are interleaved stereo frames (mono uplinks arrive duplicated on both
//! sides). Panning uses a balance law (centre = unity on both sides): it places a mono
//! source and balances a stereo one, and a centred source in the mono fold-down
//! sounds exactly as before stereo existed.
//!
//! Each source is mixed through a 2x2 [`Gains`] matrix rather than one gain per side,
//! so a split uplink (two independent mono tracks on its left and right channels)
//! can place each track anywhere: 4 multiply-adds per sample instead of 2, no copy.

use nmp_core::dsp::{peak, soft_clip};
use nmp_core::hear::Source;

/// How a source's (left, right) input reaches the bus: `out[o] = Σ g[o][i] · in[i]`.
pub type Gains = [[f32; 2]; 2];

/// Silent source.
pub const MUTED: Gains = [[0.0; 2]; 2];

/// Gain of each [`Source`] in a mix.
pub type SourceGains = [f32; Source::COUNT];

/// Left/right gains of a source at `gain` and `pan` (-1 = left, +1 = right).
pub fn pan_gains(gain: f32, pan: f32) -> [f32; 2] {
    let pan = pan.clamp(-1.0, 1.0);
    [gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0)]
}

/// Matrix of a mono or stereo source: each side to its own side.
pub const fn stereo_gains([l, r]: [f32; 2]) -> Gains {
    [[l, 0.0], [0.0, r]]
}

/// Matrix of a split uplink: track 1 (left input) and track 2 (right input), each
/// with its own (left, right) pan gains.
pub fn split_gains(track1: [f32; 2], track2: [f32; 2]) -> Gains {
    [[track1[0], track2[0]], [track1[1], track2[1]]]
}

/// What to add to a mix holding a source at `from` so that it is heard at `to`.
pub fn difference(to: Gains, from: Gains) -> Gains {
    std::array::from_fn(|o| std::array::from_fn(|i| to[o][i] - from[o][i]))
}

/// Adds an interleaved stereo frame to `bus`.
fn add(bus: &mut [f32], frame: &[f32], g: &Gains) {
    if *g == MUTED {
        return;
    }
    let frame = frame.as_chunks::<2>().0;
    for (b, s) in bus.as_chunks_mut::<2>().0.iter_mut().zip(frame) {
        b[0] += g[0][0] * s[0] + g[0][1] * s[1];
        b[1] += g[1][0] * s[0] + g[1][1] * s[1];
    }
}

/// What the server itself plays in this tick, at 0 dB.
#[derive(Clone, Copy)]
pub struct Backing<'a> {
    /// Interleaved stereo.
    pub drums: &'a [f32],
    pub sequence: &'a [f32],
    /// Mono.
    pub sequence_click: &'a [f32],
    pub metronome: &'a [f32],
}

pub struct Mixer {
    /// Sum of all musicians at 0 dB, interleaved L/R.
    bus: Vec<f32>,
    /// The mix being made.
    mix: Vec<f32>,
    /// Scratch buffer holding the current output (mono or interleaved stereo).
    out: Vec<f32>,
}

impl Mixer {
    pub fn new(frame_size: usize) -> Self {
        Self {
            bus: vec![0.0; 2 * frame_size],
            mix: vec![0.0; 2 * frame_size],
            out: vec![0.0; 2 * frame_size],
        }
    }

    /// Once per tick, before the listeners' mixes: sums every interleaved stereo source
    /// `(frame, gains)`, as heard by someone who changed nothing.
    pub fn begin<'a>(&mut self, sources: impl Iterator<Item = (&'a [f32], Gains)>) {
        self.bus.fill(0.0);
        for (frame, g) in sources {
            add(&mut self.bus, frame, &g);
        }
    }

    /// Once per listener: their mix, interleaved stereo or its mono fold-down.
    /// `changes`: what differs for them from the common bus (see [`difference`]).
    pub fn mix_for<'a>(
        &mut self,
        changes: impl Iterator<Item = (&'a [f32], Gains)>,
        backing: &Backing<'_>,
        gains: &SourceGains,
        stereo: bool,
    ) -> &[f32] {
        self.mix.copy_from_slice(&self.bus);
        for (frame, g) in changes {
            add(&mut self.mix, frame, &g);
        }
        self.add_music(backing, gains);
        self.finish(backing, gains, stereo)
    }

    /// The recording: `sources` with the gains of the control room. Returns it with its peak
    /// before the clicks and the limiter, for the master's meter.
    pub fn record_mix<'a>(
        &mut self,
        sources: impl Iterator<Item = (&'a [f32], Gains)>,
        backing: &Backing<'_>,
        gains: &SourceGains,
        master_gain: f32,
        stereo: bool,
    ) -> (&[f32], f32) {
        self.mix.fill(0.0);
        for (frame, g) in sources {
            add(&mut self.mix, frame, &g);
        }
        self.add_music(backing, gains);
        for s in &mut self.mix {
            *s *= master_gain;
        }
        let level = peak(&self.mix);
        (self.finish(backing, gains, stereo), level)
    }

    fn add_music(&mut self, backing: &Backing<'_>, gains: &SourceGains) {
        for (source, buf) in [
            (Source::Drums, backing.drums),
            (Source::Sequence, backing.sequence),
        ] {
            let g = gains[source as usize];
            add(&mut self.mix, buf, &stereo_gains([g, g]));
        }
    }

    /// Adds the clicks, after the master gain so that their level stays independent.
    fn finish(&mut self, backing: &Backing<'_>, gains: &SourceGains, stereo: bool) -> &[f32] {
        let metronome = gains[Source::Metronome as usize];
        let sequence_click = gains[Source::SequenceClick as usize];
        let clicks = backing.metronome.iter().zip(backing.sequence_click);
        let clicks = clicks.map(|(m, s)| metronome * m + sequence_click * s);
        let mix = self.mix.as_chunks::<2>().0;
        if stereo {
            let out = self.out.as_chunks_mut::<2>().0;
            for ((o, [l, r]), c) in out.iter_mut().zip(mix).zip(clicks) {
                *o = [soft_clip(l + c), soft_clip(r + c)];
            }
            &self.out
        } else {
            for ((o, [l, r]), c) in self.out.iter_mut().zip(mix).zip(clicks) {
                *o = soft_clip(0.5 * (l + r) + c);
            }
            &self.out[..mix.len()]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: Gains = stereo_gains([1.0, 1.0]);
    /// Removes a listener's own signal, centred at 0 dB in the bus.
    const NOT_ME: Gains = stereo_gains([-1.0, -1.0]);
    const HEARD: SourceGains = [1.0; Source::COUNT];
    const QUIET: Backing<'static> = Backing {
        drums: &[0.0; 2],
        sequence: &[0.0; 2],
        sequence_click: &[0.0],
        metronome: &[0.0],
    };

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    /// Interleaved stereo frame of a mono source (as sessions store them).
    fn mono(v: f32) -> [f32; 2] {
        [v, v]
    }

    /// Mix, on one sample, of a listener whose bus differs by `changes`.
    fn hears(m: &mut Mixer, changes: &[(&[f32], Gains)], stereo: bool) -> Vec<f32> {
        m.mix_for(changes.iter().copied(), &QUIET, &HEARD, stereo)
            .to_vec()
    }

    #[test]
    fn nobody_hears_themselves_unless_they_ask() {
        let mut m = Mixer::new(1);
        let (a, b) = (mono(0.1), mono(0.2));
        m.begin([(&a[..], C), (&b[..], C)].into_iter());
        assert!(close(&hears(&mut m, &[(&a, NOT_ME)], false), &[0.2]));
        assert!(close(&hears(&mut m, &[], false), &[0.3]), "self monitor");
    }

    #[test]
    fn a_personal_volume_changes_one_mix_only() {
        let mut m = Mixer::new(1);
        let (voice, guitar, bass) = (mono(0.1), mono(0.2), mono(0.4));
        m.begin([(&voice[..], C), (&guitar[..], C), (&bass[..], C)].into_iter());
        // The bassist wants half of the guitar, on the left, and none of the voice.
        let guitar_left = stereo_gains(pan_gains(0.5, -1.0));
        let changes = [
            (&bass[..], NOT_ME),
            (&guitar[..], difference(guitar_left, C)),
            (&voice[..], difference(MUTED, C)),
        ];
        assert!(close(&hears(&mut m, &changes, true), &[0.1, 0.0]));
        // The singer changed nothing: nothing changed.
        assert!(close(
            &hears(&mut m, &[(&voice, NOT_ME)], true),
            &[0.6, 0.6]
        ));
    }

    #[test]
    fn pan_places_a_source() {
        assert_eq!(pan_gains(0.5, 0.0), [0.5, 0.5]);
        assert_eq!(pan_gains(1.0, -1.0), [1.0, 0.0]);
        assert_eq!(pan_gains(1.0, 0.5), [0.5, 1.0]);
    }

    #[test]
    fn a_stereo_source_keeps_its_sides() {
        let mut m = Mixer::new(1);
        let keys = [0.3f32, -0.1]; // a stereo keyboard: different L and R
        let bass = mono(0.2);
        m.begin([(&keys[..], C), (&bass[..], C)].into_iter());
        assert!(close(
            &hears(&mut m, &[(&bass, NOT_ME)], true),
            &[0.3, -0.1]
        ));
        assert!(close(&hears(&mut m, &[(&keys, NOT_ME)], true), &[0.2, 0.2]));
    }

    #[test]
    fn split_tracks_have_their_own_volume_and_place() {
        let mut m = Mixer::new(1);
        // Voice on the left input, guitar on the right one: both centred.
        let duo = [0.4f32, 0.2];
        let centred = split_gains(pan_gains(1.0, 0.0), pan_gains(1.0, 0.0));
        let bass = mono(0.1);
        m.begin([(&duo[..], centred), (&bass[..], C)].into_iter());
        assert!(close(&hears(&mut m, &[(&bass, NOT_ME)], true), &[0.6, 0.6]));
        assert!(
            close(
                &hears(&mut m, &[(&duo, difference(MUTED, centred))], true),
                &[0.1, 0.1]
            ),
            "the duo does not hear itself"
        );
        // Voice at half volume on the left, guitar on the right.
        let g = split_gains(pan_gains(0.5, -1.0), pan_gains(1.0, 1.0));
        let changes = [(&bass[..], NOT_ME), (&duo[..], difference(g, centred))];
        assert!(close(&hears(&mut m, &changes, true), &[0.2, 0.2]));
    }

    #[test]
    fn each_mix_has_its_own_volumes_of_the_server_sources() {
        let mut m = Mixer::new(1);
        let a = mono(0.1);
        m.begin([(&a[..], C)].into_iter());
        let backing = Backing {
            drums: &[0.1, 0.1],
            sequence: &[0.2, 0.0],
            sequence_click: &[0.2],
            metronome: &[0.1],
        };
        let not_me = [(&a[..], NOT_ME)];
        let all = m
            .mix_for(not_me.into_iter(), &backing, &HEARD, true)
            .to_vec();
        assert!(close(&all, &[0.6, 0.4]));
        // A mono listener: half of the drums, no metronome (their client plays it).
        let mine = [0.5, 1.0, 1.0, 0.0];
        let mix = m.mix_for(not_me.into_iter(), &backing, &mine, false);
        assert!(close(mix, &[0.35]));
    }

    #[test]
    fn the_recording_has_its_own_faders() {
        let mut m = Mixer::new(1);
        let a = mono(0.2);
        m.begin([(&a[..], C)].into_iter());
        let backing = Backing {
            drums: &[0.1, 0.1],
            sequence: &[0.2, 0.0],
            sequence_click: &[0.2],
            metronome: &[0.1],
        };
        let half = stereo_gains([0.5, 0.5]);
        // The musician and the sequence, then the metronome; no drums.
        let gains = [0.0, 1.0, 0.0, 1.0];
        let (mix, level) = m.record_mix([(&a[..], half)].into_iter(), &backing, &gains, 0.5, true);
        assert!(close(mix, &[0.25, 0.15]), "clicks after the master");
        assert!((level - 0.15).abs() < 1e-6);
        // The musicians hear nothing of it.
        assert!(close(&hears(&mut m, &[], true), &[0.2, 0.2]));
    }
}
