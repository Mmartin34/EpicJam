//! Practice: the musician hears their own inputs with their effects, without a server.
//!
//! Same audio streams, effects and tuner as a session, but nothing is sent and nobody is
//! there to be heard: the sound goes from the input to the output callback through the
//! local monitor, so its only delay is the sound card's, and the wait between the two
//! callbacks (none with one ASIO driver, see `audio::monitor_wait`). The streams of a session and of
//! practice cannot be open together (an ASIO driver serves one user at a time): the GUI
//! offers one or the other.

use crate::audio::{self, AudioControls, AudioOptions, AudioStreams, StreamInfo};
use crate::net::NetStats;
use crate::playback::{self, JitterPlayer};
use crate::tuner::Tuner;
use anyhow::Result;
use nmp_core::audio::FRAME_SIZE;
use nmp_core::jitter::JitterBuffer;
use nmp_core::tuner::TunerMode;
use std::sync::Arc;

/// Dropping it closes the sound card.
pub struct Practice {
    // Dropped in this order: the callbacks stop before the tuner they feed.
    streams: Option<AudioStreams>,
    tuner: Option<Tuner>,
    controls: Arc<AudioControls>,
}

impl Practice {
    /// Must be called on the thread that will own it, as `Session::start`.
    pub fn start(opts: &AudioOptions, controls: Arc<AudioControls>) -> Result<Self> {
        controls.clear_stream_error();
        let stats = Arc::new(NetStats::default());
        let mut streams = audio::start(opts, controls.clone(), None, nobody(), stats)?;
        let tuner = (streams.tuner.take())
            .map(|samples| Tuner::spawn(samples, streams.info.input_rate, controls.clone()))
            .transpose()?;
        tracing::info!(input_mode = ?opts.input_mode, "practice started");
        Ok(Self {
            streams: Some(streams),
            tuner,
            controls,
        })
    }

    /// Practice without a sound card, to test the window.
    #[cfg(test)]
    pub fn for_tests(controls: Arc<AudioControls>) -> Self {
        Self {
            streams: None,
            tuner: None,
            controls,
        }
    }

    pub fn stream_info(&self) -> Option<&StreamInfo> {
        self.streams.as_ref().map(|s| &s.info)
    }

    /// Fatal audio driver error: the caller must drop this (see
    /// `AudioControls::stream_error`).
    pub fn audio_error(&self) -> Option<String> {
        self.controls.stream_error()
    }

    /// Same as `Session::set_tuner`: the tuned input is silenced.
    pub fn set_tuner(&self, input: Option<usize>, mode: TunerMode) {
        if let Some(t) = &self.tuner {
            t.set(input, mode);
        }
    }

    pub fn tuner_pitch(&self) -> Option<f32> {
        self.tuner.as_ref().and_then(Tuner::pitch)
    }
}

impl Drop for Practice {
    fn drop(&mut self) {
        tracing::info!("practice stopped");
    }
}

/// The band's side of the playback: a jitter buffer that never receives anything.
fn nobody() -> JitterPlayer {
    // The smallest buffer there is.
    let (_, player, _) = playback::split(JitterBuffer::new(2 * FRAME_SIZE, 2, 4, 1), 4);
    player
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_is_silent() {
        let mut band = nobody();
        let mut frame = [1.0; 2 * FRAME_SIZE];
        for tick in 0..2000 {
            band.pop_at(&mut frame, tick * 1333);
            assert_eq!(frame, [0.0; 2 * FRAME_SIZE]);
            frame.fill(1.0);
        }
    }
}
