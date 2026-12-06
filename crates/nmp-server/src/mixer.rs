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

use nmp_core::dsp::soft_clip;

/// Left/right gains of a source at `gain` and `pan` (-1 = left, +1 = right).
pub fn pan_gains(gain: f32, pan: f32) -> [f32; 2] {
    let pan = pan.clamp(-1.0, 1.0);
    [gain * (1.0 - pan).min(1.0), gain * (1.0 + pan).min(1.0)]
}

pub struct Mixer {
    frame_size: usize,
    /// Sum of all musicians' contributions (gain/pan applied), interleaved L/R.
    bus: Vec<f32>,
    /// Sequence music for this tick, interleaved L/R (goes through the master gain).
    music: Vec<f32>,
    /// Mono clicks heard by the musicians (metronome + sequence click), after master gain.
    click: Vec<f32>,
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
            out: vec![0.0; 2 * frame_size],
        }
    }

    /// Phase 1 (once per tick): sums every interleaved stereo `(frame, [gain_l, gain_r])`
    /// source and stores the stereo sequence music and the mono monitor click of this tick.
    pub fn begin<'a>(
        &mut self,
        sources: impl Iterator<Item = (&'a [f32], [f32; 2])>,
        music: &[f32],
        click: &[f32],
    ) {
        self.bus.fill(0.0);
        for (frame, [gl, gr]) in sources {
            if gl == 0.0 && gr == 0.0 {
                continue;
            }
            for (b, s) in self
                .bus
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(frame.as_chunks::<2>().0)
            {
                b[0] += gl * s[0];
                b[1] += gr * s[1];
            }
        }
        self.music.copy_from_slice(music);
        self.click.copy_from_slice(click);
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
    /// unless `include_self`.
    /// The click is added after the master gain so its level stays independent.
    pub fn mix_for(
        &mut self,
        own: &[f32],
        own_gains: [f32; 2],
        include_self: bool,
        master_gain: f32,
        stereo: bool,
    ) -> &[f32] {
        let [rl, rr] = if include_self { [0.0; 2] } else { own_gains };
        let n = self.frame_size;
        let bus = self.bus.as_chunks::<2>().0;
        let music = self.music.as_chunks::<2>().0;
        let own = own.as_chunks::<2>().0;
        for i in 0..n {
            let l = (bus[i][0] + music[i][0] - rl * own[i][0]) * master_gain;
            let r = (bus[i][1] + music[i][1] - rr * own[i][1]) * master_gain;
            let c = self.click[i];
            if stereo {
                self.out[2 * i] = soft_clip(l + c);
                self.out[2 * i + 1] = soft_clip(r + c);
            } else {
                self.out[i] = soft_clip(0.5 * (l + r) + c);
            }
        }
        &self.out[..if stereo { 2 * n } else { n }]
    }

    /// Recording mix: every musician, the sequence music if `include_music`, and the
    /// given mono `click` (the clicks selected for recording, which can differ from
    /// the monitor click). Stereo (interleaved) or mono, like [`Self::mix_for`].
    pub fn record_mix(
        &mut self,
        include_music: bool,
        click: &[f32],
        master_gain: f32,
        stereo: bool,
    ) -> &[f32] {
        let mg = if include_music { 1.0 } else { 0.0 };
        let n = self.frame_size;
        let bus = self.bus.as_chunks::<2>().0;
        let music = self.music.as_chunks::<2>().0;
        for i in 0..n {
            let l = (bus[i][0] + mg * music[i][0]) * master_gain;
            let r = (bus[i][1] + mg * music[i][1]) * master_gain;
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

    const C: [f32; 2] = [1.0, 1.0];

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
        m.begin([(&a[..], C), (&b[..], C)].into_iter(), &zero4, &zero2);

        let for_a = m.mix_for(&a, C, false, 1.0, false).to_vec();
        assert!(close(&for_a, &[0.2, 0.2]), "{for_a:?}");
        let for_b_self = m.mix_for(&b, C, true, 1.0, false).to_vec();
        assert!(close(&for_b_self, &[0.3, 0.3]), "{for_b_self:?}");
    }

    #[test]
    fn muted_source_is_not_heard() {
        let mut m = Mixer::new(1);
        let a = mono(&[0.5]);
        let b = mono(&[0.5]);
        m.begin(
            [(&a[..], [0.0; 2]), (&b[..], C)].into_iter(),
            &[0.0; 2],
            &[0.0],
        );
        // Listener B hears A, which is muted -> silence.
        assert_eq!(m.mix_for(&b, C, false, 1.0, true), &[0.0, 0.0]);
    }

    #[test]
    fn pan_places_sources_and_n_minus_one_removes_panned_contribution() {
        assert_eq!(pan_gains(0.5, 0.0), [0.5, 0.5]);
        assert_eq!(pan_gains(1.0, -1.0), [1.0, 0.0]);
        assert_eq!(pan_gains(1.0, 0.5), [0.5, 1.0]);

        let mut m = Mixer::new(1);
        let (a, b) = (mono(&[0.2]), mono(&[0.4]));
        let (ga, gb) = (pan_gains(1.0, -1.0), pan_gains(1.0, 1.0));
        m.begin([(&a[..], ga), (&b[..], gb)].into_iter(), &[0.0; 2], &[0.0]);
        // A (hard left) hears only B, hard right.
        assert!(close(m.mix_for(&a, ga, false, 1.0, true), &[0.0, 0.4]));
        // B in mono hears A folded down: 0.2 / 2.
        assert!(close(m.mix_for(&b, gb, false, 1.0, false), &[0.1]));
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
        );
        // The bassist hears the keyboard's stereo image unchanged.
        assert!(close(m.mix_for(&bass, C, false, 1.0, true), &[0.3, -0.1]));
        // The keyboardist does not hear themself (N-1 per side).
        assert!(close(m.mix_for(&keys, C, false, 1.0, true), &[0.2, 0.2]));
    }

    #[test]
    fn sequence_reaches_everyone_and_recording_selects_sources() {
        let mut m = Mixer::new(1);
        let a = mono(&[0.1]);
        m.begin([(&a[..], C)].into_iter(), &[0.2, 0.0], &[0.3]);
        // Listener A: not themself, but stereo sequence music + click on both sides.
        assert!(close(m.mix_for(&a, C, false, 1.0, true), &[0.5, 0.3]));
        // Mono fold-down of the music.
        assert!(close(m.mix_for(&a, C, false, 1.0, false), &[0.4]));
        // Recording without music nor click: musicians only.
        assert!(close(m.record_mix(false, &[0.0], 1.0, true), &[0.1, 0.1]));
        // Recording with music and a different click selection.
        assert!(close(m.record_mix(true, &[0.05], 1.0, true), &[0.35, 0.15]));
    }
}
