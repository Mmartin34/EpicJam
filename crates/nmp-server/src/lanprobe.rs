//! Server side of the latency diagnosis: RTT to the server's own first router (its
//! Ethernet/Wi-Fi link), measured on a helper thread when a client starts a
//! diagnosis. The engine only touches atomics: it posts a request and later reads
//! the last result, never waiting for the probe (which blocks for ~0.5-1 s).

use nmp_core::diag::NA;
use nmp_netprobe::FirstHop;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::debug;

const PROBES: u32 = 10;
const PROBE_INTERVAL: Duration = Duration::from_millis(50);
/// How often the idle helper thread looks for a request.
const POLL: Duration = Duration::from_millis(100);
/// Bit marking a pending request in `request` (the low 32 bits hold the IPv4).
const PENDING: u64 = 1 << 32;

#[derive(Default)]
pub struct LanProbe {
    request: AtomicU64,
    avg_us: AtomicU32,
    max_us: AtomicU32,
}

impl LanProbe {
    /// Starts the helper thread; it exits when `shutdown` is set.
    pub fn spawn(shutdown: Arc<AtomicBool>) -> std::io::Result<Arc<Self>> {
        let probe = Arc::new(Self {
            request: AtomicU64::new(0),
            avg_us: AtomicU32::new(NA),
            max_us: AtomicU32::new(NA),
        });
        let worker = probe.clone();
        std::thread::Builder::new()
            .name("nmp-lan-probe".into())
            .spawn(move || {
                while !shutdown.load(Ordering::Relaxed) {
                    std::thread::sleep(POLL);
                    let r = worker.request.swap(0, Ordering::Relaxed);
                    if r & PENDING != 0 {
                        worker.measure(IpAddr::from((r as u32).to_be_bytes()));
                    }
                }
            })?;
        Ok(probe)
    }

    /// Non-blocking: asks for a measurement toward `client` (IPv4 only).
    pub fn request(&self, client: IpAddr) {
        let ip = match client {
            IpAddr::V4(ip) => ip,
            IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
                Some(ip) => ip,
                None => return,
            },
        };
        self.avg_us.store(NA, Ordering::Relaxed);
        self.max_us.store(NA, Ordering::Relaxed);
        self.request
            .store(PENDING | u32::from(ip) as u64, Ordering::Relaxed);
    }

    /// Last `(average, max)` first-hop RTT in µs, [`NA`] if unknown.
    pub fn result(&self) -> (u32, u32) {
        (
            self.avg_us.load(Ordering::Relaxed),
            self.max_us.load(Ordering::Relaxed),
        )
    }

    fn measure(&self, toward: IpAddr) {
        let (avg, max) = match nmp_netprobe::first_hop(toward, PROBES, PROBE_INTERVAL) {
            Ok(FirstHop::Measured(s)) if s.received > 0 => (s.avg_us, s.max_us),
            Ok(other) => {
                debug!(?other, "server first-hop probe: nothing to measure");
                (NA, NA)
            }
            Err(e) => {
                debug!("server first-hop probe failed: {e}");
                (NA, NA)
            }
        };
        self.avg_us.store(avg, Ordering::Relaxed);
        self.max_us.store(max, Ordering::Relaxed);
    }
}
