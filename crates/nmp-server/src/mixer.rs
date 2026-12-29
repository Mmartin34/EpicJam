//! N-1 mixer, stereo.
//!
//! Each musician receives "everybody but me" (+ sequence + clicks): hearing your own
//! instrument delayed by a network round trip is very disturbing, so musicians
//! monitor themselves locally (audio interface direct monitoring or the client's
//! software monitor) and the server removes their contribution.
//!
//! Done in O(N) instead of O(N²): build the full stereo bus once, then for each
//! listener subtract its own (panned) contribution. Each listener gets either the
//! stereo mix or its mono fold-down `(L + R) / 2`; an optional extra pass builds the
//! recording mix.
//!
//! Sources are interleaved stereo frames (mono uplinks arrive duplicated on both
//! sides). Panning uses a balance law (centre = unity on both sides): it places a mono
//! source and balances a stereo one, and a centred source in the mono fold-down
//! sounds exactly as before stereo existed.
//!
//! Each source is mixed through a 2x2 [`Gains`] matrix rather than one gain per side,
//! so a split uplink (two independent mono tracks on its left and right channels)
//! can place each track anywhere: 4 multiply-adds per sample instead of 2, no copy.

use nmp_core::dsp::soft_clip;

/// How a source's (left, right) input reaches the bus: `out[o] = Σ g[o][i] · in[i]`.
pub type Gains = [[f32; 2]; 2];

/// Silent source.
pub const MUTED: Gains = [[0.0; 2]; 2];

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

#[inline]
fn apply(g: &Gains, s: &[f32; 2]) -> [f32; 2] {
    [
        g[0][0] * s[0] + g[0][1] * s[1],
        g[1][0] * s[0] + g[1][1] * s[1],
    ]
}

pub struct Mixer {
    frame_size: usize,
    /// Sum of all musicians' contributions (gain/pan applied), interleaved L/R.
    bus: Vec<f32>,
    /// Sequence music and drum machine for this tick, interleaved L/R (goes through the master gain).
    music: Vec<f32>,
    /// Mono clicks heard by the musicians (metronome + sequence click), after master gain.
    click: Vec<f32>,
    /// The metronome part of `click`, removed for listeners playing a local click.
    metro: Vec<f32>,
    /// Scratch buffer holding the current output (mono or interleaved stereo).
    out: Vec<f32>,
}

impl Mixer {
    pub fn new(frame_size: usize) -> Self {
        Self {
            frame_size,
            bus: vec![0.0; 2 * frame_size],
            music: vec![0.0; 2 * frame_size],
            click: vec![0.0; frame_size],
            metro: vec![0.0; frame_size],
            out: vec![0.0; 2 * frame_size],
        }
    }

    /// Phase 1 (once per tick): sums every interleaved stereo `(frame, gains)` source
    /// and stores the stereo music (sequence, drum machine), the mono monitor click of this tick and
    /// its metronome part `metro`.
    pub fn begin<'a>(
        &mut self,
        sources: impl Iterator<Item = (&'a [f32], Gains)>,
        music: &[f32],
        click: &[f32],
        metro: &[f32],
    ) {
        self.bus.fill(0.0);
        for (frame, g) in sources {
            if g == MUTED {
                continue;
            }
            for (b, s) in self
                .bus
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(frame.as_chunks::<2>().0)
            {
                let [l, r] = apply(&g, s);
                b[0] += l;
                b[1] += r;
            }
        }
        self.music.copy_from_slice(music);
        self.click.copy_from_slice(click);
        self.metro.copy_from_slice(metro);
    }

    /// Peak of the musicians + sequence bus for the current tick (before master gain).
    pub fn bus_peak(&self) -> f32 {
        self.bus
            .iter()
            .zip(&self.music)
            .fold(0.0f32, |m, (b, s)| m.max((b + s).abs()))
    }

    /// Phase 2 (once per listener): returns the listener's personal mix, interleaved
    /// stereo (`2 * frame_size`) or mono (`frame_size`).
    ///
    /// `own` (interleaved stereo) / `own_gains` are the listener's contribution, removed
    /// unless `include_self`. `local_click`: the listener plays the metronome itself
    /// (latency-compensated), so the server's metronome click is left out.
    /// The click is added after the master gain so its level stays independent.
    pub fn mix_for(
        &mut self,
        own: &[f32],
        own_gains: Gains,
        include_self: bool,
        master_gain: f32,
        stereo: bool,
        local_click: bool,
    ) -> &[f32] {
        let g = if include_self { MUTED } else { own_gains };
        let metro_gain = if local_click { 1.0 } else { 0.0 };
        let n = self.frame_size;
        let bus = self.bus.as_chunks::<2>().0;
        let music = self.music.as_chunks::<2>().0;
        let own = own.as_chunks::<2>().0;
        for i in 0..n {
            let [ol, or] = apply(&g, &own[i]);
            let l = (bus[i][0] + music[i][0] - ol) * master_gain;
            let r = (bus[i][1] + music[i][1] - or) * master_gain;
            let c = self.click[i] - metro_gain * self.metro[i];
            if stereo {
                self.out[2 * i] = soft_clip(l + c);
                self.out[2 * i + 1] = soft_clip(r + c);
            } else {
                self.out[i] = soft_clip(0.5 * (l + r) + c);
            }
        }
        &self.out[..if stereo { 2 * n } else { n }]
    }

    /// Recording mix: every musician, plus the stereo `music` and the mono `click`
    /// selected for the recording, which can differ from what the musicians hear. Stereo (interleaved) or mono, like [`Self::mix_for`].
    pub fn record_mix(
        &mut self,
        music: &[f32],
        click: &[f32],
        master_gain: f32,
        stereo: bool,
    ) -> &[f32] {
        let n = self.frame_size;
        let bus = self.bus.as_chunks::<2>().0;
        let music = music.as_chunks::<2>().0;
        for i in 0..n {
            let l = (bus[i][0] + music[i][0]) * master_gain;
            let r = (bus[i][1] + music[i][1]) * master_gain;
            if stereo {
                self.out[2 * i] = soft_clip(l + click[i]);
                self.out[2 * i + 1] = soft_clip(r + click[i]);
            } else {
                self.out[i] = soft_clip(0.5 * (l + r) + click[i]);
            }
        }
        &self.out[..if stereo { 2 * n } else { n }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: Gains = stereo_gains([1.0, 1.0]);

    fn close(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    /// Interleaved stereo frame of a mono source (as sessions store them).
    fn mono(v: &[f32]) -> Vec<f32> {
        v.iter().flat_map(|&s| [s, s]).collect()
    }

    #[test]
    fn n_minus_one_excludes_listener_unless_self_monitor() {
        let mut m = Mixer::new(2);
        let (zero2, zero4) = ([0.0f32; 2], [0.0f32; 4]);
        let a = mono(&[0.1, 0.1]);
        let b = mono(&[0.2, 0.2]);
        m.begin(
            [(&a[..], C), (&b[..], C)].into_iter(),
            &zero4,
            &zero2,
            &zero2,
        );

        let for_a = m.mix_for(&a, C, false, 1.0, false, false).to_vec();
        assert!(close(&for_a, &[0.2, 0.2]), "{for_a:?}");
        let for_b_self = m.mix_for(&b, C, true, 1.0, false, false).to_vec();
        assert!(close(&for_b_self, &[0.3, 0.3]), "{for_b_self:?}");
    }

    #[test]
    fn muted_source_is_not_heard() {
        let mut m = Mixer::new(1);
        let a = mono(&[0.5]);
        let b = mono(&[0.5]);
        m.begin(
            [(&a[..], MUTED), (&b[..], C)].into_iter(),
            &[0.0; 2],
            &[0.0],
            &[0.0],
        );
        // Listener B hears A, which is muted -> silence.
        assert_eq!(m.mix_for(&b, C, false, 1.0, true, false), &[0.0, 0.0]);
    }

    #[test]
    fn pan_places_sources_and_n_minus_one_removes_panned_contribution() {
        assert_eq!(pan_gains(0.5, 0.0), [0.5, 0.5]);
        assert_eq!(pan_gains(1.0, -1.0), [1.0, 0.0]);
        assert_eq!(pan_gains(1.0, 0.5), [0.5, 1.0]);

        let mut m = Mixer::new(1);
        let (a, b) = (mono(&[0.2]), mono(&[0.4]));
        let (ga, gb) = (
            stereo_gains(pan_gains(1.0, -1.0)),
            stereo_gains(pan_gains(1.0, 1.0)),
        );
        m.begin(
            [(&a[..], ga), (&b[..], gb)].into_iter(),
            &[0.0; 2],
            &[0.0],
            &[0.0],
        );
        // A (hard left) hears only B, hard right.
        assert!(close(
            m.mix_for(&a, ga, false, 1.0, true, false),
            &[0.0, 0.4]
        ));
        // B in mono hears A folded down: 0.2 / 2.
        assert!(close(m.mix_for(&b, gb, false, 1.0, false, false), &[0.1]));
    }

    #[test]
    fn stereo_source_keeps_its_sides_and_is_removed_for_its_owner() {
        let mut m = Mixer::new(1);
        let keys = [0.3f32, -0.1]; // a stereo keyboard: different L and R
        let bass = mono(&[0.2]);
        m.begin(
            [(&keys[..], C), (&bass[..], C)].into_iter(),
            &[0.0; 2],
            &[0.0],
            &[0.0],
        );
        // The bassist hears the keyboard's stereo image unchanged.
        assert!(close(
            m.mix_for(&bass, C, false, 1.0, true, false),
            &[0.3, -0.1]
        ));
        // The keyboardist does not hear themself (N-1 per side).
        assert!(close(
            m.mix_for(&keys, C, false, 1.0, true, false),
            &[0.2, 0.2]
        ));
    }

    #[test]
    fn split_tracks_are_placed_independently_and_removed_for_their_owner() {
        let mut m = Mixer::new(1);
        // Voice (left input) panned hard left at 0.5, guitar (right input) hard right.
        let duo = [0.4f32, 0.2];
        let g = split_gains(pan_gains(0.5, -1.0), pan_gains(1.0, 1.0));
        let bass = mono(&[0.1]);
        m.begin(
            [(&duo[..], g), (&bass[..], C)].into_iter(),
            &[0.0; 2],
            &[0.0],
            &[0.0],
        );
        assert!(close(
            m.mix_for(&bass, C, false, 1.0, true, false),
            &[0.2, 0.2]
        ));
        // Both tracks centred: they sum on each side instead of staying apart.
        let centred = split_gains(pan_gains(1.0, 0.0), pan_gains(1.0, 0.0));
        m.begin(
            [(&duo[..], centred), (&bass[..], C)].into_iter(),
            &[0.0; 2],
            &[0.0],
            &[0.0],
        );
        assert!(close(
            m.mix_for(&bass, C, false, 1.0, true, false),
            &[0.6, 0.6]
        ));
        // The duo does not hear itself, only the bass.
        assert!(close(
            m.mix_for(&duo, centred, false, 1.0, true, false),
            &[0.1, 0.1]
        ));
    }

    #[test]
    fn sequence_reaches_everyone_and_recording_selects_sources() {
        let mut m = Mixer::new(1);
        let a = mono(&[0.1]);
        m.begin([(&a[..], C)].into_iter(), &[0.2, 0.0], &[0.3], &[0.1]);
        // Listener A: not themself, but stereo sequence music + click on both sides.
        assert!(close(
            m.mix_for(&a, C, false, 1.0, true, false),
            &[0.5, 0.3]
        ));
        // Playing a local click: the server's metronome part (0.1) is left out.
        assert!(close(m.mix_for(&a, C, false, 1.0, true, true), &[0.4, 0.2]));
        // Mono fold-down of the music.
        assert!(close(m.mix_for(&a, C, false, 1.0, false, false), &[0.4]));
        // Recording without music nor click: musicians only.
        assert!(close(
            m.record_mix(&[0.0; 2], &[0.0], 1.0, true),
            &[0.1, 0.1]
        ));
        // Recording with music and a different click selection.
        assert!(close(
            m.record_mix(&[0.2, 0.0], &[0.05], 1.0, true),
            &[0.35, 0.15]
        ));
    }
}
