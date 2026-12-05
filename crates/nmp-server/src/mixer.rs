//! N-1 mixer.
//!
//! Each musician receives "everybody but me" (+ metronome): hearing your own
//! instrument delayed by a network round trip is very disturbing, so musicians
//! monitor themselves locally (audio interface direct monitoring or the client's
//! software monitor) and the server removes their contribution.
//!
//! Done in O(N) instead of O(N²): build the full bus once, then for each listener
//! subtract its own contribution.

use nmp_core::dsp::soft_clip;
use nmp_core::metronome::Metronome;

pub struct Mixer {
    /// Sum of all musicians' contributions (gain applied).
    bus: Vec<f32>,
    /// Metronome click for this frame.
    click: Vec<f32>,
    /// Scratch buffer holding the current listener's mix.
    out: Vec<f32>,
}

impl Mixer {
    pub fn new(frame_size: usize) -> Self {
        Self {
            bus: vec![0.0; frame_size],
            click: vec![0.0; frame_size],
            out: vec![0.0; frame_size],
        }
    }

    /// Phase 1 (once per tick): sums every `(frame, gain)` source and renders the click.
    pub fn begin<'a>(
        &mut self,
        sources: impl Iterator<Item = (&'a [f32], f32)>,
        metronome: &mut Metronome,
    ) {
        self.bus.fill(0.0);
        for (frame, gain) in sources {
            if gain == 0.0 {
                continue;
            }
            for (b, &s) in self.bus.iter_mut().zip(frame) {
                *b += gain * s;
            }
        }
        self.click.fill(0.0);
        metronome.render_add(&mut self.click);
    }

    /// Phase 2 (once per listener): returns the listener's personal mix.
    ///
    /// `own`/`own_gain` are the listener's contribution, removed unless `include_self`.
    /// The click is added after the master gain so its level stays independent.
    pub fn mix_for(
        &mut self,
        own: &[f32],
        own_gain: f32,
        include_self: bool,
        master_gain: f32,
    ) -> &[f32] {
        let remove = if include_self { 0.0 } else { own_gain };
        for (((o, &b), &s), &c) in self.out.iter_mut().zip(&self.bus).zip(own).zip(&self.click) {
            *o = soft_clip((b - remove * s) * master_gain + c);
        }
        &self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nmp_core::metronome::MetronomeSettings;

    #[test]
    fn n_minus_one_excludes_listener_unless_self_monitor() {
        let mut m = Mixer::new(2);
        let mut metro = Metronome::new(48_000, MetronomeSettings::default());
        let a = [0.1f32, 0.1];
        let b = [0.2f32, 0.2];
        m.begin([(&a[..], 1.0), (&b[..], 1.0)].into_iter(), &mut metro);

        let for_a = m.mix_for(&a, 1.0, false, 1.0).to_vec();
        assert!(for_a.iter().all(|&x| (x - 0.2).abs() < 1e-6), "{for_a:?}");

        let for_b_self = m.mix_for(&b, 1.0, true, 1.0).to_vec();
        assert!(
            for_b_self.iter().all(|&x| (x - 0.3).abs() < 1e-6),
            "{for_b_self:?}"
        );
    }

    #[test]
    fn muted_source_is_not_heard() {
        let mut m = Mixer::new(1);
        let mut metro = Metronome::new(48_000, MetronomeSettings::default());
        let a = [0.5f32];
        let b = [0.5f32];
        m.begin([(&a[..], 0.0), (&b[..], 1.0)].into_iter(), &mut metro);
        // Listener B hears A, which is muted -> silence.
        assert_eq!(m.mix_for(&b, 1.0, false, 1.0), &[0.0]);
    }
}
