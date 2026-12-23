//! OS tuning for the latency-critical threads and sockets.
//!
//! Best effort: without the right privileges (e.g. Linux without `CAP_SYS_NICE`)
//! the calls fail and everything keeps working, just with less protection against
//! scheduling delays.

use std::net::UdpSocket;
use std::time::Duration;

/// DSCP "Expedited Forwarding" (46) in the IP TOS byte: home routers and Wi-Fi (WMM
/// voice queue) that honour it send these packets first, which cuts jitter.
const DSCP_EF: u32 = 46 << 2;

/// Gives the current thread real-time priority (SCHED_FIFO on Unix, highest on
/// Windows) so audio work is not delayed by other processes. Returns success.
pub fn promote_current_thread() -> bool {
    use thread_priority::{set_current_thread_priority, ThreadPriority};
    #[cfg(unix)]
    {
        use thread_priority::{
            set_thread_priority_and_policy, thread_native_id, RealtimeThreadSchedulePolicy,
            ThreadPriorityValue, ThreadSchedulePolicy,
        };
        let prio = ThreadPriorityValue::try_from(70u8).expect("70 is a valid priority");
        let policy = ThreadSchedulePolicy::Realtime(RealtimeThreadSchedulePolicy::Fifo);
        if set_thread_priority_and_policy(
            thread_native_id(),
            ThreadPriority::Crossplatform(prio),
            policy,
        )
        .is_ok()
        {
            return true;
        }
    }
    set_current_thread_priority(ThreadPriority::Max).is_ok()
}

/// Sleeps until `socket` has something to read (a packet or an error), `timeout` at most.
/// The system wakes the thread as the packet arrives.
///
/// For a socket that never blocks, whose read timeout is then ignored: asking it again and
/// again would keep a processor core busy, and from a real-time thread, freeze the computer.
pub fn wait_for_packet(socket: &UdpSocket, timeout: Duration) {
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    #[cfg(unix)]
    let ready = {
        use std::os::fd::AsRawFd;
        let mut wanted = libc::pollfd {
            fd: socket.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid descriptor, borrowed for the call.
        unsafe { libc::poll(&mut wanted, 1, ms) }
    };
    #[cfg(windows)]
    let ready = {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, WSAPOLLFD};
        let mut wanted = WSAPOLLFD {
            fd: socket.as_raw_socket() as _,
            events: POLLRDNORM,
            revents: 0,
        };
        // SAFETY: one valid descriptor, borrowed for the call.
        unsafe { WSAPoll(&mut wanted, 1, ms) }
    };
    // Interrupted by a signal: the caller asks the socket again at once.
    if ready < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
        // It cannot wait: still never a busy loop.
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Marks the socket's IPv4 packets as real-time traffic (DSCP EF). IPv6 sockets are
/// left as is (the traffic class option is not portable).
pub fn mark_low_latency(socket: &UdpSocket) {
    if socket.local_addr().is_ok_and(|a| a.is_ipv4())
        && socket2::SockRef::from(socket).set_tos_v4(DSCP_EF).is_err()
    {
        tracing::debug!("cannot set DSCP on the audio socket");
    }
}
