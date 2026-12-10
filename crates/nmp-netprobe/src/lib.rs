//! First-hop probe: round trip to the first router toward a destination.
//!
//! On a home connection the first hop is the box/router, so this RTT isolates the
//! machine's own link (Ethernet or Wi-Fi) from the internet path: Ethernet answers in
//! well under 1 ms, Wi-Fi typically in 1-10 ms with spikes. Used on demand by the
//! latency diagnosis on both the client and the server, never on an audio thread
//! (each probe blocks up to [`TIMEOUT`]).
//!
//! No privileges needed: Windows uses the IP Helper ICMP API, Linux and macOS an
//! unprivileged ICMP datagram socket (Linux: allowed by `net.ipv4.ping_group_range`,
//! which systemd and Docker open by default). IPv4 only.
//!
//! In a Docker bridge network the first hop is the Docker bridge, not the LAN router:
//! the result then only covers the container's virtual link.

use std::io;
use std::net::{IpAddr, Ipv4Addr};
use std::time::{Duration, Instant};

/// Maximum wait for one echo reply.
pub const TIMEOUT: Duration = Duration::from_millis(1000);

/// RTT statistics to the first router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HopStats {
    pub gateway: Ipv4Addr,
    pub sent: u32,
    pub received: u32,
    pub min_us: u32,
    pub avg_us: u32,
    pub max_us: u32,
}

/// Outcome of a first-hop probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstHop {
    /// The destination is this machine or on the local network: no router in between.
    OnLink,
    /// Echo statistics of the first router (`received` may be 0 if it ignores pings).
    Measured(HopStats),
}

/// Finds the first router toward `dest` and sends it `count` echo requests,
/// `interval` apart. Blocks for about `count * interval`.
pub fn first_hop(dest: IpAddr, count: u32, interval: Duration) -> io::Result<FirstHop> {
    let IpAddr::V4(dest) = dest else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "IPv6 is not supported by the first-hop probe",
        ));
    };
    if dest.is_loopback() || dest.is_unspecified() {
        return Ok(FirstHop::OnLink);
    }
    let Some(gateway) = sys::gateway_toward(dest)? else {
        return Ok(FirstHop::OnLink);
    };
    let mut pinger = sys::Pinger::new(gateway)?;
    let mut rtts = Vec::with_capacity(count as usize);
    for seq in 0..count {
        if seq > 0 {
            std::thread::sleep(interval);
        }
        let start = Instant::now();
        if pinger.echo(seq as u16)? {
            rtts.push(start.elapsed().as_micros().min(u32::MAX as u128) as u32);
        }
    }
    Ok(FirstHop::Measured(stats(gateway, count, &rtts)))
}

fn stats(gateway: Ipv4Addr, sent: u32, rtts: &[u32]) -> HopStats {
    let received = rtts.len() as u32;
    let sum: u64 = rtts.iter().map(|&r| r as u64).sum();
    HopStats {
        gateway,
        sent,
        received,
        min_us: rtts.iter().copied().min().unwrap_or(0),
        avg_us: if received > 0 {
            (sum / received as u64) as u32
        } else {
            0
        },
        max_us: rtts.iter().copied().max().unwrap_or(0),
    }
}

/// ICMP echo request: type 8, code 0, checksum, identifier, sequence, payload.
#[cfg(unix)]
fn echo_request(id: u16, seq: u16) -> [u8; 25] {
    let mut p = [0u8; 25];
    p[0] = 8;
    p[4..6].copy_from_slice(&id.to_be_bytes());
    p[6..8].copy_from_slice(&seq.to_be_bytes());
    p[8..].copy_from_slice(b"EpicJam first hop");
    let sum = checksum(&p);
    p[2..4].copy_from_slice(&sum.to_be_bytes());
    p
}

/// Internet checksum (RFC 1071).
#[cfg(unix)]
fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = data
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]) as u32)
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// True if `reply` is the echo reply to sequence `seq`. macOS returns the IP header
/// on ICMP datagram sockets, Linux does not.
#[cfg(unix)]
fn is_reply(mut reply: &[u8], seq: u16) -> bool {
    if reply.first().is_some_and(|b| b >> 4 == 4) {
        let ihl = (reply[0] & 0x0f) as usize * 4;
        reply = reply.get(ihl..).unwrap_or(&[]);
    }
    reply.len() >= 8 && reply[0] == 0 && reply[6..8] == seq.to_be_bytes()
}

#[cfg(unix)]
mod sys {
    use super::{echo_request, is_reply, TIMEOUT};
    use socket2::{Domain, Protocol, SockAddr, Socket, Type};
    use std::io::{self, Read};
    use std::net::{Ipv4Addr, SocketAddrV4};
    use std::time::Instant;

    pub struct Pinger {
        socket: Socket,
        to: SockAddr,
    }

    impl Pinger {
        pub fn new(gateway: Ipv4Addr) -> io::Result<Self> {
            let socket =
                Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4)).map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!(
                            "cannot open an ICMP socket ({e}); on Linux, allow it with \
                             sysctl net.ipv4.ping_group_range"
                        ),
                    )
                })?;
            socket.set_read_timeout(Some(TIMEOUT))?;
            Ok(Self {
                socket,
                to: SocketAddrV4::new(gateway, 0).into(),
            })
        }

        /// Sends one echo request; `Ok(false)` on timeout.
        pub fn echo(&mut self, seq: u16) -> io::Result<bool> {
            self.socket
                .send_to(&echo_request(std::process::id() as u16, seq), &self.to)?;
            let deadline = Instant::now() + TIMEOUT;
            let mut buf = [0u8; 512];
            while Instant::now() < deadline {
                match self.socket.read(&mut buf) {
                    Ok(n) if is_reply(&buf[..n], seq) => return Ok(true),
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        return Ok(false)
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(false)
        }
    }

    /// Next-hop router toward `dest` from the kernel routing table (see
    /// [`super::choose_gateway`]); `None` when `dest` is on the local network.
    #[cfg(target_os = "linux")]
    pub fn gateway_toward(dest: Ipv4Addr) -> io::Result<Option<Ipv4Addr>> {
        let table = std::fs::read_to_string("/proc/net/route")?;
        Ok(super::choose_gateway(
            &super::parse_proc_route(&table),
            dest,
        ))
    }

    /// Next-hop router toward `dest` as reported by `route -n get`.
    #[cfg(not(target_os = "linux"))]
    pub fn gateway_toward(dest: Ipv4Addr) -> io::Result<Option<Ipv4Addr>> {
        let out = std::process::Command::new("route")
            .args(["-n", "get", &dest.to_string()])
            .output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        Ok(text
            .lines()
            .find_map(|l| l.trim().strip_prefix("gateway:"))
            .and_then(|g| g.trim().parse().ok()))
    }
}

/// Parses `/proc/net/route` (hex fields in host byte order).
#[cfg(any(target_os = "linux", test))]
fn parse_proc_route(table: &str) -> Vec<Route> {
    const RTF_UP: u32 = 0x1;
    const RTF_GATEWAY: u32 = 0x2;
    let hex = |s: &str| u32::from_str_radix(s, 16).ok();
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let net = hex(f.get(1)?)?;
            let gw = hex(f.get(2)?)?;
            let flags = hex(f.get(3)?)?;
            let metric = f.get(6)?.parse().ok()?;
            let mask = hex(f.get(7)?)?;
            (flags & RTF_UP != 0).then(|| Route {
                net: Ipv4Addr::from(net.to_ne_bytes()),
                mask: Ipv4Addr::from(mask.to_ne_bytes()),
                gateway: (flags & RTF_GATEWAY != 0).then(|| Ipv4Addr::from(gw.to_ne_bytes())),
                metric,
            })
        })
        .collect()
}

/// One IPv4 route of the kernel table.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
struct Route {
    net: Ipv4Addr,
    mask: Ipv4Addr,
    /// `None` for a directly connected (on-link) route.
    gateway: Option<Ipv4Addr>,
    metric: u32,
}

/// Prefix length below which an on-link route is a tunnel (VPN default route, or
/// OpenVPN's 0/1 + 128/1 split), not a LAN.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
const MIN_LAN_PREFIX: u32 = 8;

/// Router of the first *physical* hop toward `dest`; `None` = on the local network.
///
/// Longest prefix, then lowest metric. If that route is a VPN tunnel (on-link, very
/// short prefix), the tunnel hides the physical link: the best default route with a
/// router is probed instead, which is the Ethernet/Wi-Fi link the tunnel runs over.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn choose_gateway(routes: &[Route], dest: Ipv4Addr) -> Option<Ipv4Addr> {
    let bits = |ip: Ipv4Addr| u32::from(ip);
    let prefix = |r: &Route| bits(r.mask).count_ones();
    let best = routes
        .iter()
        .filter(|r| bits(dest) & bits(r.mask) == bits(r.net) & bits(r.mask))
        .max_by_key(|r| (prefix(r), u32::MAX - r.metric))?;
    if best.gateway.is_some() || prefix(best) >= MIN_LAN_PREFIX {
        return best.gateway;
    }
    routes
        .iter()
        .filter(|r| prefix(r) == 0 && r.gateway.is_some())
        .min_by_key(|r| r.metric)
        .and_then(|r| r.gateway)
}

#[cfg(windows)]
mod sys {
    use super::{Route, TIMEOUT};
    use std::ffi::c_void;
    use std::io;
    use std::net::Ipv4Addr;
    use windows_sys::Win32::Foundation::{
        ERROR_INSUFFICIENT_BUFFER, HANDLE, INVALID_HANDLE_VALUE, NO_ERROR,
    };
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetIpForwardTable, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY,
        MIB_IPFORWARDROW, MIB_IPFORWARDTABLE,
    };

    /// `MIB_IPROUTE_TYPE_DIRECT`: the destination is on a directly connected network.
    const ROUTE_DIRECT: u32 = 3;
    /// `IP_SUCCESS` status of an echo reply.
    const IP_SUCCESS: u32 = 0;

    /// IPv4 address as the IP Helper API wants it (network byte order in memory).
    fn ip_addr(ip: Ipv4Addr) -> u32 {
        u32::from_ne_bytes(ip.octets())
    }

    fn ipv4(v: u32) -> Ipv4Addr {
        Ipv4Addr::from(v.to_ne_bytes())
    }

    pub fn gateway_toward(dest: Ipv4Addr) -> io::Result<Option<Ipv4Addr>> {
        Ok(super::choose_gateway(&routes()?, dest))
    }

    fn routes() -> io::Result<Vec<Route>> {
        let mut size = 0u32;
        // u64 storage keeps the table 8-aligned.
        let mut buf: Vec<u64> = Vec::new();
        loop {
            let table = buf.as_mut_ptr() as *mut MIB_IPFORWARDTABLE;
            // SAFETY: `size` is the byte capacity of `buf` (0 on the sizing call).
            let err = unsafe { GetIpForwardTable(table, &mut size, 0) };
            match err {
                NO_ERROR => break,
                ERROR_INSUFFICIENT_BUFFER => buf = vec![0; (size as usize).div_ceil(8)],
                e => return Err(io::Error::from_raw_os_error(e as i32)),
            }
        }
        let table = buf.as_ptr() as *const MIB_IPFORWARDTABLE;
        // SAFETY: on NO_ERROR the buffer holds `dwNumEntries` consecutive rows.
        let rows: &[MIB_IPFORWARDROW] = unsafe {
            let n = (*table).dwNumEntries as usize;
            std::slice::from_raw_parts((*table).table.as_ptr(), n)
        };
        Ok(rows
            .iter()
            .map(|r| {
                // SAFETY: plain u32 view of the route type union.
                let direct = unsafe { r.Anonymous1.dwForwardType } == ROUTE_DIRECT;
                Route {
                    net: ipv4(r.dwForwardDest),
                    mask: ipv4(r.dwForwardMask),
                    gateway: (!direct && r.dwForwardNextHop != 0).then(|| ipv4(r.dwForwardNextHop)),
                    metric: r.dwForwardMetric1,
                }
            })
            .collect())
    }

    pub struct Pinger {
        handle: HANDLE,
        to: u32,
    }

    impl Pinger {
        pub fn new(gateway: Ipv4Addr) -> io::Result<Self> {
            // SAFETY: no preconditions; the handle is checked and closed in Drop.
            let handle = unsafe { IcmpCreateFile() };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                handle,
                to: ip_addr(gateway),
            })
        }

        /// Sends one echo request; `Ok(false)` on timeout or error reply.
        pub fn echo(&mut self, _seq: u16) -> io::Result<bool> {
            let data = *b"EpicJam first hop";
            // Reply struct + echoed data + room for an ICMP error (8 bytes), 8-aligned.
            let mut reply = [0u64; 16];
            debug_assert!(
                std::mem::size_of_val(&reply)
                    >= std::mem::size_of::<ICMP_ECHO_REPLY>() + data.len() + 8
            );
            // SAFETY: valid handle, input and output buffers with their exact sizes.
            let n = unsafe {
                IcmpSendEcho(
                    self.handle,
                    self.to,
                    data.as_ptr() as *const c_void,
                    data.len() as u16,
                    std::ptr::null(),
                    reply.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(&reply) as u32,
                    TIMEOUT.as_millis() as u32,
                )
            };
            if n == 0 {
                return Ok(false);
            }
            // SAFETY: on success the buffer starts with an ICMP_ECHO_REPLY (8-aligned).
            let r = unsafe { &*(reply.as_ptr() as *const ICMP_ECHO_REPLY) };
            Ok(r.Status == IP_SUCCESS)
        }
    }

    impl Drop for Pinger {
        fn drop(&mut self) {
            // SAFETY: handle created by IcmpCreateFile, closed once.
            unsafe { IcmpCloseHandle(self.handle) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_on_link_and_ipv6_is_refused() {
        let hop = first_hop("127.0.0.1".parse().unwrap(), 3, Duration::ZERO).unwrap();
        assert_eq!(hop, FirstHop::OnLink);
        assert!(first_hop("::1".parse().unwrap(), 1, Duration::ZERO).is_err());
    }

    #[test]
    fn proc_route_picks_longest_prefix_and_reports_on_link() {
        let host = |ip: &str| u32::from_ne_bytes(ip.parse::<Ipv4Addr>().unwrap().octets());
        let table = format!(
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
             eth0\t00000000\t{:08X}\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
             eth0\t{:08X}\t00000000\t0001\t0\t0\t100\t{:08X}\t0\t0\t0\n",
            host("192.168.1.1"),
            host("192.168.1.0"),
            host("255.255.255.0"),
        );
        let routes = parse_proc_route(&table);
        assert_eq!(
            choose_gateway(&routes, "8.8.8.8".parse().unwrap()),
            Some("192.168.1.1".parse().unwrap())
        );
        assert_eq!(
            choose_gateway(&routes, "192.168.1.20".parse().unwrap()),
            None
        );
    }

    #[test]
    fn vpn_tunnel_falls_back_to_the_physical_router() {
        let route = |net: &str, mask: &str, gw: Option<&str>, metric| Route {
            net: net.parse().unwrap(),
            mask: mask.parse().unwrap(),
            gateway: gw.map(|g| g.parse().unwrap()),
            metric,
        };
        let routes = [
            // VPN tunnel: on-link default route with the best metric.
            route("0.0.0.0", "0.0.0.0", None, 1),
            route("0.0.0.0", "0.0.0.0", Some("10.234.33.1"), 50),
            route("0.0.0.0", "0.0.0.0", Some("192.168.1.254"), 25),
            route("192.168.1.0", "255.255.255.0", None, 25),
        ];
        assert_eq!(
            choose_gateway(&routes, "8.8.8.8".parse().unwrap()),
            Some("192.168.1.254".parse().unwrap())
        );
        assert_eq!(
            choose_gateway(&routes, "192.168.1.7".parse().unwrap()),
            None
        );
    }

    #[test]
    fn stats_handle_partial_and_missing_replies() {
        let gw = Ipv4Addr::new(10, 0, 0, 1);
        let s = stats(gw, 4, &[400, 1_000, 600]);
        assert_eq!(
            (s.received, s.min_us, s.avg_us, s.max_us),
            (3, 400, 666, 1_000)
        );
        assert_eq!(stats(gw, 2, &[]).avg_us, 0);
    }
}
