//! Latency diagnosis: where do the milliseconds go, from sound card to sound card?
//!
//! The client runs a short on-demand measurement (see `nmp-client` `diag`) and
//! assembles a [`LatencyReport`]: its own figures ([`ClientDiag`]: sound card,
//! send time, first-hop RTT of its local link, RTT, per-direction queuing, jitter
//! buffer) and the server's ([`ServerDiag`]: server first-hop RTT, jitter buffer,
//! tick wait, mix time, uplink loss). [`LatencyReport::analyze`] turns it into an
//! ordered list of one-way [`Stage`]s and plain-language findings, shared by the
//! client GUI/CLI and the server web panel.
//!
//! One-way network delays cannot be measured exactly without synchronised clocks;
//! the path is split as: minimum RTT / 2 per direction (symmetric assumption) plus
//! the queuing measured in each direction (excess one-way delay over its minimum,
//! which needs no clock synchronisation), minus the local links (first-hop RTT / 2).
//!
//! Wire format: fixed-size little-endian `u32` fields; [`NA`] = not measured.

use serde::Serialize;
use std::collections::BTreeMap;

/// "Not available" marker for any field.
pub const NA: u32 = u32::MAX;

/// Declares a struct of `u32` fields with a fixed-size wire encoding.
macro_rules! wire_struct {
    ($(#[$meta:meta])* pub struct $name:ident { $($(#[$fmeta:meta])* pub $field:ident,)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
        pub struct $name {
            $($(#[$fmeta])* pub $field: u32,)*
        }

        impl Default for $name {
            fn default() -> Self {
                Self { $($field: NA,)* }
            }
        }

        impl $name {
            /// Encoded size in bytes.
            pub const WIRE_LEN: usize = 4 * [$(stringify!($field)),*].len();

            pub fn encode(&self, out: &mut Vec<u8>) {
                $(out.extend_from_slice(&self.$field.to_le_bytes());)*
            }

            /// `None` if `buf` does not have exactly [`Self::WIRE_LEN`] bytes.
            pub fn decode(buf: &[u8]) -> Option<Self> {
                if buf.len() != Self::WIRE_LEN {
                    return None;
                }
                let (words, _) = buf.as_chunks::<4>();
                let mut it = words.iter().map(|w| u32::from_le_bytes(*w));
                Some(Self { $($field: it.next()?,)* })
            }
        }
    };
}

wire_struct! {
    /// Server-side figures, measured since the diagnosis started (or averaged).
    pub struct ServerDiag {
        /// RTT to the server's first router hop (its own Ethernet/Wi-Fi link).
        pub lan_rtt_avg_us,
        pub lan_rtt_max_us,
        /// RFC 3550 inter-arrival jitter of the uplink.
        pub rx_jitter_us,
        /// Average time a frame waits in the server jitter buffer.
        pub jb_us,
        /// Average wait between a packet's arrival and the next mix tick.
        pub tick_wait_us,
        /// Average mix time of one tick.
        pub mix_us,
        /// Uplink counters during the diagnosis.
        pub received,
        pub lost,
        pub late,
        pub underruns,
        pub recovered,
        /// `LinkMode` wire values in use (see `crate::link`).
        pub up_mode,
        pub down_mode,
        /// Engine ticks that ran late during the diagnosis (each one is a glitch for
        /// everybody).
        pub late_ticks,
        /// Uplink clock drift compensated by the server jitter buffer ([`ppm_to_wire`]).
        pub drift_ppm,
    }
}

wire_struct! {
    /// Client-side figures.
    pub struct ClientDiag {
        /// 1 when the audio host is a low-latency one (ASIO, PipeWire, JACK).
        pub low_latency_host,
        /// 1 when a device runs at another rate than 48 kHz (resampled).
        pub resampling,
        /// Sound card input: driver-reported capture latency, or the buffer duration.
        pub input_us,
        /// Extra wait of the first sample of a network frame when the device block is
        /// smaller than a frame (the frame leaves when complete).
        pub pack_us,
        /// Sound card output: driver-reported playback latency, or the buffer duration.
        pub output_us,
        /// Average time to encode, sign and send one frame.
        pub send_us,
        /// RTT to the musician's first router hop (Ethernet/Wi-Fi link).
        pub lan_rtt_avg_us,
        pub lan_rtt_max_us,
        /// Ping RTT to the server.
        pub rtt_min_us,
        pub rtt_avg_us,
        pub rtt_max_us,
        /// Queuing per direction: one-way delay above its minimum.
        pub up_queue_avg_us,
        pub up_queue_max_us,
        pub down_queue_avg_us,
        pub down_queue_max_us,
        /// RFC 3550 inter-arrival jitter of the downlink.
        pub rx_jitter_us,
        /// Average time a frame waits in the client jitter buffer.
        pub jb_us,
        /// Downlink counters during the diagnosis.
        pub received,
        pub lost,
        pub late,
        pub underruns,
        pub recovered,
        /// Downlink clock drift compensated by the client jitter buffer ([`ppm_to_wire`]).
        pub drift_ppm,
    }
}

/// Wire value of a signed drift in ppm (0.01 ppm steps; never [`NA`]).
pub fn ppm_to_wire(ppm: f64) -> u32 {
    let v = (ppm * 100.0).round() as i64 + (1i64 << 31);
    v.clamp(0, NA as i64 - 1) as u32
}

/// Drift in ppm from its wire value (`None` for [`NA`]).
pub fn ppm_from_wire(v: u32) -> Option<f64> {
    known(v).map(|v| (v as i64 - (1i64 << 31)) as f64 / 100.0)
}

/// Complete result of one diagnosis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct LatencyReport {
    pub client: ClientDiag,
    pub server: ServerDiag,
}

impl LatencyReport {
    pub const WIRE_LEN: usize = ClientDiag::WIRE_LEN + ServerDiag::WIRE_LEN;

    pub fn encode(&self, out: &mut Vec<u8>) {
        self.client.encode(out);
        self.server.encode(out);
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() != Self::WIRE_LEN {
            return None;
        }
        let (c, s) = buf.split_at(ClientDiag::WIRE_LEN);
        Some(Self {
            client: ClientDiag::decode(c)?,
            server: ServerDiag::decode(s)?,
        })
    }
}

/// Direction of a stage on the mouth-to-ear path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Path {
    /// Musician -> server.
    Up,
    /// Server -> musician.
    Down,
}

/// One step of the path with its one-way delay.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stage {
    /// Finds its name in the language files.
    pub key: &'static str,
    /// Its name in English.
    pub name: &'static str,
    pub path: Path,
    /// `None` = not measured.
    pub us: Option<u32>,
    /// Flagged by a finding: this is where to look.
    pub warn: bool,
}

/// Something to know about the measure, and what to do.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    /// Finds the sentence in the language files; its `values` go in it by name.
    pub key: &'static str,
    pub values: BTreeMap<&'static str, String>,
    /// The whole sentence in English: for the command line, and for a language without it.
    pub text: String,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

/// Human-readable outcome of a report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Analysis {
    pub stages: Vec<Stage>,
    /// Sum of the measured stages: estimated mouth-to-ear latency through the server.
    pub total_us: u32,
    pub findings: Vec<Finding>,
    pub up_codec: &'static str,
    pub down_codec: &'static str,
    /// Loss per direction during the diagnosis (frames missing at playout or rebuilt
    /// from a copy), in percent of the frames.
    pub up_loss_pct: f64,
    pub down_loss_pct: f64,
    /// Clock drift compensated per direction (ppm, sender vs receiver), if known.
    pub up_drift_ppm: Option<f64>,
    pub down_drift_ppm: Option<f64>,
}

/// Sound card delay (one way) above which buffers are worth reducing.
const SOUND_CARD_WARN_US: u32 = 6_000;
/// First-hop RTT that reveals a slow local link (Wi-Fi typically 2-10 ms, Ethernet < 1 ms).
const LAN_AVG_WARN_US: u32 = 3_000;
/// First-hop RTT spread that reveals an unstable local link.
const LAN_SPREAD_WARN_US: u32 = 5_000;
/// Average queuing per direction that reveals a saturated link (bufferbloat).
const QUEUE_WARN_US: u32 = 5_000;
/// One-way internet delay above which a closer server would help.
const DISTANCE_WARN_US: u32 = 30_000;
/// Jitter buffer delay that shows a jittery direction.
const JB_WARN_US: u32 = 8_000;
const LOSS_WARN_PCT: f64 = 0.5;
/// Server mix time that leaves too little margin in a 1.33 ms tick.
const MIX_WARN_US: u32 = 1_000;
/// Clock drift (ppm) worth mentioning: sound card clocks are normally within ±100 ppm.
const DRIFT_WARN_PPM: f64 = 300.0;
/// Input device delay that reveals large device blocks: packets leave in bursts.
const BURST_INPUT_US: u32 = 5_000;

fn known(v: u32) -> Option<u32> {
    (v != NA).then_some(v)
}

fn us_to_ms(us: u32) -> f64 {
    us as f64 / 1000.0
}

/// Milliseconds, as a finding says them.
fn ms(us: u32) -> String {
    format!("{:.1}", us_to_ms(us))
}

/// `text`: the English sentence, with the names of the `values` where they go.
fn finding<const N: usize>(
    key: &'static str,
    text: &str,
    values: [(&'static str, String); N],
) -> Finding {
    let shown: Vec<(&str, &dyn std::fmt::Display)> = values
        .iter()
        .map(|(name, value)| (*name, value as &dyn std::fmt::Display))
        .collect();
    Finding {
        key,
        text: crate::text::fill(text, &shown),
        values: BTreeMap::from(values),
    }
}

fn loss_pct(received: u32, lost: u32, recovered: u32) -> f64 {
    let [received, lost, recovered] =
        [received, lost, recovered].map(|v| known(v).unwrap_or(0) as f64);
    let frames = received + lost;
    if frames > 0.0 {
        100.0 * (lost + recovered) / frames
    } else {
        0.0
    }
}

impl LatencyReport {
    /// Builds the stage list and the findings (allocates: never call it on an audio thread).
    pub fn analyze(&self) -> Analysis {
        let c = &self.client;
        let s = &self.server;
        let lan_c = known(c.lan_rtt_avg_us).map(|v| v / 2);
        let lan_s = known(s.lan_rtt_avg_us).map(|v| v / 2);
        let lans = lan_c.unwrap_or(0) + lan_s.unwrap_or(0);
        let base = known(c.rtt_min_us).map(|v| v / 2);
        let internet =
            |queue: u32| base.map(|b| (b + known(queue).unwrap_or(0)).saturating_sub(lans));
        let server_rx = match (known(s.jb_us), known(s.tick_wait_us)) {
            (Some(a), Some(b)) => Some(a + b),
            (a, b) => a.or(b),
        };
        let stages = vec![
            stage(
                "card_input",
                "Sound card input",
                Path::Up,
                known(c.input_us),
            ),
            stage("packing", "Frame packing", Path::Up, known(c.pack_us)),
            stage("client_send", "Client send", Path::Up, known(c.send_us)),
            stage(
                "musician_link",
                "Musician's link (Ethernet/Wi-Fi)",
                Path::Up,
                lan_c,
            ),
            stage(
                "uplink",
                "Internet uplink",
                Path::Up,
                internet(c.up_queue_avg_us),
            ),
            stage("server_link", "Server's link", Path::Up, lan_s),
            stage(
                "server_buffer",
                "Server jitter buffer + tick",
                Path::Up,
                server_rx,
            ),
            stage("server_mix", "Server mix", Path::Up, known(s.mix_us)),
            stage("server_link", "Server's link", Path::Down, lan_s),
            stage(
                "downlink",
                "Internet downlink",
                Path::Down,
                internet(c.down_queue_avg_us),
            ),
            stage(
                "musician_link",
                "Musician's link (Ethernet/Wi-Fi)",
                Path::Down,
                lan_c,
            ),
            stage(
                "client_buffer",
                "Client jitter buffer",
                Path::Down,
                known(c.jb_us),
            ),
            stage(
                "card_output",
                "Sound card output",
                Path::Down,
                known(c.output_us),
            ),
        ];
        let total_us = stages.iter().filter_map(|s| s.us).sum();
        let up_loss_pct = loss_pct(s.received, s.lost, s.recovered);
        let down_loss_pct = loss_pct(c.received, c.lost, c.recovered);

        let mut n = Notes {
            stages,
            findings: Vec::new(),
        };
        if c.low_latency_host == 0 {
            n.flag(
                &["card_input", "card_output"],
                finding(
                    "card_driver",
                    "Not using a low-latency audio driver: select ASIO (Windows) or \
                     PipeWire/JACK (Linux) in the audio settings.",
                    [],
                ),
            );
        }
        let card = known(c.input_us).unwrap_or(0) + known(c.output_us).unwrap_or(0);
        if card > 2 * SOUND_CARD_WARN_US {
            n.flag(
                &["card_input", "card_output"],
                finding(
                    "card_buffer",
                    "The sound card adds {ms} ms (input + output): lower its buffer size \
                     (64-128 samples).",
                    [("ms", ms(card))],
                ),
            );
        }
        for (avg, max, stage, key, text) in [
            (
                c.lan_rtt_avg_us,
                c.lan_rtt_max_us,
                "musician_link",
                "musician_link",
                "Musician's link (Ethernet/Wi-Fi): {average} ms average to the first router, up \
                 to {most} ms. Likely Wi-Fi: use Ethernet (or 5 GHz with Wi-Fi power saving off).",
            ),
            (
                s.lan_rtt_avg_us,
                s.lan_rtt_max_us,
                "server_link",
                "server_link",
                "Server's link: {average} ms average to the first router, up to {most} ms. Check \
                 the server's network connection.",
            ),
        ] {
            let (Some(avg), Some(max)) = (known(avg), known(max)) else {
                continue;
            };
            if avg > LAN_AVG_WARN_US || max > avg + LAN_SPREAD_WARN_US {
                let values = [("average", ms(avg)), ("most", ms(max))];
                n.flag(&[stage], finding(key, text, values));
            }
        }
        for (queue, max, stage, key, text) in [
            (
                c.up_queue_avg_us,
                c.up_queue_max_us,
                "uplink",
                "upload_queue",
                "Queuing on the upload: +{average} ms on average, up to +{most} ms (saturated \
                 link, bufferbloat). Stop other transfers or enable SQM/QoS on the router.",
            ),
            (
                c.down_queue_avg_us,
                c.down_queue_max_us,
                "downlink",
                "download_queue",
                "Queuing on the download: +{average} ms on average, up to +{most} ms (saturated \
                 link, bufferbloat). Stop other transfers or enable SQM/QoS on the router.",
            ),
        ] {
            if let (Some(q), Some(m)) = (known(queue), known(max)) {
                if q > QUEUE_WARN_US {
                    let values = [("average", ms(q)), ("most", ms(m))];
                    n.flag(&[stage], finding(key, text, values));
                }
            }
        }
        if let Some(b) = base {
            let one_way = b.saturating_sub(lans);
            if one_way > DISTANCE_WARN_US {
                n.flag(
                    &["uplink", "downlink"],
                    finding(
                        "distance",
                        "Network distance: ~{ms} ms one way even without queuing. A server \
                         closer to the musicians would help.",
                        [("ms", format!("{:.0}", us_to_ms(one_way)))],
                    ),
                );
            }
        }
        if let (Some(min), Some(max)) = (known(c.rtt_min_us), known(c.rtt_max_us)) {
            if max > min + 4 * QUEUE_WARN_US {
                n.findings.push(finding(
                    "spikes",
                    "RTT spikes from {least} to {most} ms: the link is unstable.",
                    [("least", ms(min)), ("most", ms(max))],
                ));
            }
        }
        if known(s.jb_us).is_some_and(|v| v > JB_WARN_US) {
            // A device block of several frames sends packets in bursts: the server
            // buffer then absorbs the sound card, not the network.
            let bursty = known(c.input_us).is_some_and(|v| v > BURST_INPUT_US);
            let (key, text) = if bursty {
                (
                    "server_buffer_bursts",
                    "The server jitter buffer holds {ms} ms: the sound card delivers audio in \
                     large blocks, sent in bursts (WASAPI shared mode: 10 ms); a low-latency \
                     driver with a 64-128-sample buffer fixes it.",
                )
            } else {
                (
                    "server_buffer_network",
                    "The server jitter buffer holds {ms} ms: the uplink is jittery or lossy.",
                )
            };
            n.flag(
                &["server_buffer"],
                finding(key, text, [("ms", ms(s.jb_us))]),
            );
        }
        if known(c.jb_us).is_some_and(|v| v > JB_WARN_US) {
            n.flag(
                &["client_buffer"],
                finding(
                    "client_buffer",
                    "The client jitter buffer holds {ms} ms: the downlink is jittery or lossy.",
                    [("ms", ms(c.jb_us))],
                ),
            );
        }
        for (pct, stage, key, text) in [
            (
                up_loss_pct,
                "uplink",
                "upload_loss",
                "Packet loss on the uplink: {percent} % of the frames.",
            ),
            (
                down_loss_pct,
                "downlink",
                "download_loss",
                "Packet loss on the downlink: {percent} % of the frames.",
            ),
        ] {
            if pct > LOSS_WARN_PCT {
                let values = [("percent", format!("{pct:.1}"))];
                n.flag(&[stage], finding(key, text, values));
            }
        }
        if known(s.mix_us).is_some_and(|v| v > MIX_WARN_US) {
            n.flag(
                &["server_mix"],
                finding(
                    "server_overloaded",
                    "The server needs {ms} ms per mix tick: it is overloaded.",
                    [("ms", format!("{:.2}", us_to_ms(s.mix_us)))],
                ),
            );
        }
        if let Some(late) = known(s.late_ticks).filter(|&v| v > 0) {
            n.flag(
                &["server_mix"],
                finding(
                    "server_late",
                    "The server engine ran late {count} time(s) during the measure (a glitch for \
                     everyone each time): give it real-time priority (rtprio) and a host that \
                     is not overloaded; a VM or Docker Desktop adds timer jitter.",
                    [("count", late.to_string())],
                ),
            );
        }
        let up_drift_ppm = ppm_from_wire(s.drift_ppm);
        let down_drift_ppm = ppm_from_wire(c.drift_ppm);
        for (ppm, key, text) in [
            (
                up_drift_ppm,
                "musician_clock",
                "The musician's sound card clock is off by {ppm} ppm (compensated). Check the \
                 sound card sample rate and clock source.",
            ),
            (
                down_drift_ppm,
                "server_clock",
                "The server clock is off by {ppm} ppm (compensated). Check the sound card sample \
                 rate and clock source.",
            ),
        ] {
            if let Some(p) = ppm.filter(|p| p.abs() > DRIFT_WARN_PPM) {
                n.findings
                    .push(finding(key, text, [("ppm", format!("{p:+.0}"))]));
            }
        }
        if n.findings.is_empty() {
            n.findings.push(finding(
                "none",
                "No obvious bottleneck: latency comes from distance and buffers.",
                [],
            ));
        }
        let codec = |v: u32| crate::link::LinkMode::from_wire(v.min(255) as u8).label();
        Analysis {
            stages: n.stages,
            total_us,
            findings: n.findings,
            up_codec: known(s.up_mode).map_or("?", codec),
            down_codec: known(s.down_mode).map_or("?", codec),
            up_loss_pct,
            down_loss_pct,
            up_drift_ppm,
            down_drift_ppm,
        }
    }
}

/// Findings being collected, with the stages they point at.
struct Notes {
    stages: Vec<Stage>,
    findings: Vec<Finding>,
}

impl Notes {
    fn flag(&mut self, stages: &[&str], finding: Finding) {
        for st in self.stages.iter_mut().filter(|st| stages.contains(&st.key)) {
            st.warn = true;
        }
        self.findings.push(finding);
    }
}

fn stage(key: &'static str, name: &'static str, path: Path, us: Option<u32>) -> Stage {
    Stage {
        key,
        name,
        path,
        us,
        warn: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> LatencyReport {
        LatencyReport {
            client: ClientDiag {
                low_latency_host: 1,
                resampling: 0,
                input_us: 2_700,
                pack_us: 0,
                output_us: 2_700,
                send_us: 30,
                lan_rtt_avg_us: 400,
                lan_rtt_max_us: 900,
                rtt_min_us: 20_000,
                rtt_avg_us: 21_000,
                rtt_max_us: 24_000,
                up_queue_avg_us: 300,
                up_queue_max_us: 2_000,
                down_queue_avg_us: 200,
                down_queue_max_us: 1_500,
                rx_jitter_us: 300,
                jb_us: 5_300,
                received: 1_875,
                lost: 0,
                late: 0,
                underruns: 0,
                recovered: 0,
                drift_ppm: ppm_to_wire(-12.5),
            },
            server: ServerDiag {
                lan_rtt_avg_us: NA,
                lan_rtt_max_us: NA,
                rx_jitter_us: 400,
                jb_us: 2_700,
                tick_wait_us: 1_300,
                mix_us: 40,
                received: 1_875,
                lost: 0,
                late: 0,
                underruns: 0,
                recovered: 0,
                up_mode: 0,
                down_mode: 0,
                late_ticks: 0,
                drift_ppm: ppm_to_wire(40.0),
            },
        }
    }

    #[test]
    fn report_roundtrips_on_the_wire() {
        let r = healthy();
        let mut buf = Vec::new();
        r.encode(&mut buf);
        assert_eq!(buf.len(), LatencyReport::WIRE_LEN);
        assert_eq!(LatencyReport::decode(&buf), Some(r));
        assert_eq!(LatencyReport::decode(&buf[1..]), None);
    }

    #[test]
    fn healthy_link_has_no_finding_and_splits_the_path() {
        let a = healthy().analyze();
        assert_eq!(a.findings.len(), 1, "{:?}", a.findings);
        assert!(a.stages.iter().all(|s| !s.warn));
        let up = a
            .stages
            .iter()
            .find(|s| s.name == "Internet uplink")
            .unwrap();
        // 20 ms / 2 + 0.3 ms queuing - 0.2 ms of musician's link.
        assert_eq!(up.us, Some(10_100));
        assert_eq!(a.up_codec, "PCM");
        assert_eq!(
            (a.up_drift_ppm, a.down_drift_ppm),
            (Some(40.0), Some(-12.5))
        );
        assert!(a.total_us > 25_000 && a.total_us < 40_000, "{}", a.total_us);
    }

    #[test]
    fn wifi_and_saturated_uplink_are_pointed_out() {
        let mut r = healthy();
        r.client.lan_rtt_avg_us = 6_000;
        r.client.lan_rtt_max_us = 40_000;
        r.client.up_queue_avg_us = 12_000;
        r.server.lost = 40;
        r.server.up_mode = crate::link::LinkMode::DEGRADED.to_wire() as u32;
        let a = r.analyze();
        let warned: Vec<_> = a.stages.iter().filter(|s| s.warn).map(|s| s.name).collect();
        assert!(warned.contains(&"Musician's link (Ethernet/Wi-Fi)"));
        assert!(warned.contains(&"Internet uplink"));
        assert!(!warned.contains(&"Internet downlink"));
        assert!(a.findings.iter().any(|f| f.text.contains("Wi-Fi")));
        assert!(a.findings.iter().any(|f| f.text.contains("upload")));
        assert!(a.up_loss_pct > 2.0);
        assert_eq!(a.up_codec, "ADPCM+2");
    }

    #[test]
    fn late_server_ticks_and_frame_packing_are_reported() {
        let mut r = healthy();
        r.server.late_ticks = 3;
        r.client.pack_us = 1_333;
        let a = r.analyze();
        assert!(a
            .findings
            .iter()
            .any(|f| f.text.contains("ran late 3 time")));
        let pack = a.stages.iter().find(|s| s.name == "Frame packing").unwrap();
        assert_eq!(pack.us, Some(1_333));
        assert_eq!(ppm_from_wire(NA), None);
        assert_eq!(ppm_from_wire(ppm_to_wire(-0.01)), Some(-0.01));
    }

    #[test]
    fn deep_server_buffer_is_blamed_on_a_bursty_sound_card() {
        let mut r = healthy();
        r.server.jb_us = 15_000;
        let calm = r.analyze();
        assert!(calm
            .findings
            .iter()
            .any(|f| f.text.contains("uplink is jittery")));
        r.client.input_us = 10_000;
        let bursty = r.analyze();
        assert!(bursty.findings.iter().any(|f| f.text.contains("bursts")));
    }
}
