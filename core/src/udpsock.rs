//! The QUIC UDP socket, with send errors left visible.
//!
//! Quinn's own Tokio wrapper calls `quinn_udp::UdpSocketState::send`,
//! which turns every `sendmsg` failure except `WouldBlock` into success.
//! A socket that can no longer transmit then looks healthy: receives
//! keep arriving, and nothing is sent. This wrapper calls `try_send`,
//! so a refused send is seen, and asks for the endpoint to be rebound
//! onto a fresh socket.
//!
//! After a rebind the previous socket is retired so macOS delivers
//! `*:1977` to the replacement. Quinn's connection drivers still hold
//! the old `SendPoller` until they process the rebind event. A poller
//! error would stop that driver for good: receives continue, transmits
//! never resume. A retired poller therefore stays pending and wakes the
//! driver, which takes the rebind on the next poll.
//!
//! Tokio's UDP writability is edge-triggered (`kqueue` `EV_CLEAR` on
//! macOS, `EPOLLET` on Linux). `try_io` clears the cached writable bit
//! when a send returns `WouldBlock`. A datagram socket can stay
//! writable after that — `ENOBUFS` on macOS is the usual case, and a
//! spurious `WouldBlock` does the same — so the reactor never delivers
//! another writable edge. Waiting on `poll_send_ready` then wedges
//! every transmit on the endpoint: receives continue, `try_send` is
//! never called again, and nothing is logged. Sends therefore go
//! straight to the non-blocking socket, and a blocked poller retries
//! after a short wait instead of sleeping until a writable edge that
//! may never come.
//!
//! The socket mutex is held only long enough to clone the handle.
//! `sendmsg` on macOS can sit for a long time after a link-local
//! `EHOSTUNREACH` / `EHOSTDOWN`, and holding the mutex across that
//! call stalls every other send and the receive path with it. One
//! unreachable destination must not stop transmits to anyone else.
//!
//! A hard send error is not the only way transmit dies. The 4.0.19
//! freeze kept receiving on `*:1977` while `bytes_out` stopped and
//! `SWARM_LOG` went quiet: no refused send, so nothing asked for a
//! rebind. If datagrams keep arriving and none leave for a few
//! seconds, the socket is treated as wedged and rebound, with the
//! same wait as any other rebind so a dead path is not opened in a
//! loop.
//!
//! A healthy idle link is different. A ping goes out, the peer's ACK
//! comes back, and that ACK is not ack-eliciting, so nothing is sent
//! in reply. The next ping is a heartbeat later (5 s). Treating "last
//! receive is newer than last send, and the send is more than 3 s
//! old" as a stall rebinds a socket that is merely waiting. Each
//! rebind retires the live socket, and the relay then hears nothing
//! until the path is up again. A stall is a receive burst that lasts
//! `TX_STUCK_AFTER` with no successful send: retries keep arriving
//! when transmit is wedged, and an idle ACK does not.
//!
//! `EHOSTUNREACH` is a path error, not a dead socket. The 4.0.20 Mac
//! log shows that error to the relay itself while SSH to the same
//! host still worked, and again on an IPv6 address a few hundred
//! milliseconds before the Finder link came up. Eight of those in a
//! row used to rebind. A path error means the kernel answered, so
//! transmit is alive; the datagram is dropped and QUIC retries. On
//! macOS the send is tried once more with no packet-info control
//! message, in case a stale source address is what the stack refused.
//!
//! The PR #39 soak still had gaps of 4–17 s, and 80–90 s while the
//! Finder link was down, with no completed send at all. A path error
//! that returns would have refreshed that clock. `sendmsg` on macOS
//! can sit in the kernel after a neighbour miss, and a call from the
//! endpoint's receive path then stops receives being processed, so
//! the receive-burst detector never fires. Sends therefore run on
//! their own thread. `try_send` waits only a short time; if the
//! kernel still has the datagram, Quinn is told to try again, and a
//! send that stays in the kernel for `TX_STUCK_AFTER` rebinds the
//! socket. A link-local source address is not used toward a routed
//! peer: the relay then sees the Mac at `fe80::`, and that path
//! does not carry the reply.
//!
//! The soak of that send thread never logged a `sendmsg` still in
//! the kernel. Each long Finder drop lasted about 90 s, `failed` was
//! 0, and `blocked` was about equal to `attempts`, at hundreds of
//! attempts a second. `blocked` counts four things: the send-thread
//! queue was full, `try_send` waited 100 ms, the kernel returned
//! `WouldBlock`, or `ENOBUFS` was retried and then reported as
//! `WouldBlock`. A 100 ms wait cannot produce 80,000 attempts in
//! 90 s, and `in_flight` was none or 0 ms, so those attempts were
//! immediate kernel `WouldBlock` (or `ENOBUFS` reported that way).
//! The receive-burst detector still waited about 90 s, so a socket
//! that only returns `WouldBlock` to a routed peer is now treated as
//! dead after `TX_STUCK_AFTER`, without waiting for a receive burst.
//! `WouldBlock` to `fe80::/10` or `169.254/16` alone does not rebind.

use std::future::Future;
use std::io::{self, IoSliceMut};
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant, SystemTime};

use quinn::udp::{RecvMeta, Transmit, UdpSocketState};
use quinn::{AsyncUdpSocket, UdpPoller};
use tokio::sync::Notify;
use tokio::sync::futures::OwnedNotified;

/// How soon a failed rebind is tried again, and the longest that wait grows to.
const REBIND_FIRST: Duration = Duration::from_secs(2);
const REBIND_MOST: Duration = Duration::from_secs(30);
/// Wall-clock time this far ahead of the monotonic clock means the
/// machine slept. Display sleep does not move the two clocks apart.
const SLEPT_FOR: Duration = Duration::from_secs(5);
/// How long `SendPoller` waits while a rebind is pending.
const STALL_WAIT: Duration = Duration::from_millis(200);
/// How long a poller waits after `WouldBlock` / `ENOBUFS` before
/// probing the socket again. Edge-triggered writability may never
/// wake the waiter, so this bound is what keeps TX from wedging.
const WRITE_RETRY: Duration = Duration::from_millis(20);
/// How long `try_send` waits for the send thread. A kernel call that
/// lasts longer is left running; Quinn is told to try again, and a
/// call that lasts `TX_STUCK_AFTER` rebinds the socket.
const SEND_WAIT: Duration = Duration::from_millis(100);
/// Destinations remembered for the rebind log.
const RECENT_DESTS: usize = 6;
/// Immediate `sendmsg` retries when the stack reports `ENOBUFS`.
const ENOBUFS_RETRIES: u32 = 3;
/// quinn-udp's control-message buffer on Unix. A send carries at most
/// this much ancillary data beside the datagram.
const QUINN_CMSG_LEN: usize = 88;
/// Smallest UDP send buffer asked for. quinn-udp 0.6 raises an Apple
/// socket to 65535 plus its control-message space: a non-blocking
/// `sendmsg` with ancillary data can return `EWOULDBLOCK` forever when
/// the datagram sits near `SO_SNDBUF`. This tree vendors quinn-udp
/// 0.5.16, which does not raise the buffer. A QUIC datagram is about
/// 1200 to 1452 bytes, so one datagram plus `QUINN_CMSG_LEN` is well
/// under a typical macOS default of 9216. The raise still leaves room
/// if a content filter holds data against send space.
const MIN_SEND_BUFFER: usize = 65_535 + QUINN_CMSG_LEN;
/// Errno counts kept for the rebind log.
const ERRNO_SLOTS: usize = 6;
/// Receiving this long with no successful send means the transmit
/// side is wedged, even if nothing returned a hard error.
#[cfg(not(test))]
const TX_STUCK_AFTER: Duration = Duration::from_secs(3);
#[cfg(test)]
const TX_STUCK_AFTER: Duration = Duration::from_millis(250);
/// A gap this long between receives ends a burst. Idle heartbeats
/// are 5 s apart, so one ACK does not keep a burst alive. A wedged
/// transmit side keeps hearing QUIC retries well inside this gap.
#[cfg(not(test))]
const RECV_BURST_GAP: Duration = Duration::from_secs(1);
#[cfg(test)]
const RECV_BURST_GAP: Duration = Duration::from_millis(80);

/// Recovery flags that must move together. A stall without a pending
/// rebind would refuse every send and never ask `watch_socket` to open
/// the socket again.
struct Flags {
    /// A send failed, the addresses changed, or the machine woke.
    want: bool,
    /// Sends are refused until the rebind (or the next attempt).
    stalled: bool,
    /// When the next rebind may be tried. Milliseconds from `origin`.
    next_ms: u64,
    /// Failed rebinds in a row, for the wait.
    failures: u32,
    /// Last millisecond a per-destination or link-local send failure was logged.
    last_dest_log_ms: u64,
    /// Last millisecond a datagram actually left the socket. 0: none yet.
    last_send_ok_ms: u64,
    /// Last millisecond a datagram arrived. 0: none yet.
    last_recv_ms: u64,
    /// When the current receive burst started. 0: none yet.
    recv_burst_start_ms: u64,
    /// A receive-without-send stall has already asked for a rebind.
    tx_stuck_asked: bool,
    /// Send attempts since the last completed send.
    attempts_since_ok: u32,
    /// Completed sends the kernel refused since the last success.
    failed_since_ok: u32,
    /// Every immediate refusal since the last completed send: kernel
    /// `WouldBlock`, `ENOBUFS`, a full send-thread queue, and a 100 ms
    /// wait. The soak log's `blocked` is this total.
    blocked_since_ok: u32,
    /// Kernel `EAGAIN` / `EWOULDBLOCK` since the last completed send.
    wouldblock_since_ok: u32,
    /// Kernel `ENOBUFS` since the last completed send, including the
    /// retries that were then reported to Quinn as `WouldBlock`.
    enobufs_since_ok: u32,
    /// Send-thread queue was full. Not a kernel result.
    queue_since_ok: u32,
    /// `try_send` waited `SEND_WAIT` and the kernel still had the datagram.
    wait_since_ok: u32,
    /// Raw errnos seen since the last completed send.
    errnos: [Option<(i32, u32)>; ERRNO_SLOTS],
    /// When kernel `WouldBlock` / `ENOBUFS` to a routed peer started.
    /// 0: none since the last completed send. Link-local destinations
    /// do not start this clock.
    routed_block_start_ms: u64,
    /// Last kernel `WouldBlock` / `ENOBUFS` to a routed peer. 0: none.
    last_routed_block_ms: u64,
    /// A routed `WouldBlock` stall has already asked for a rebind.
    would_block_asked: bool,
    /// Recent destinations, oldest first.
    recent_dests: [Option<SocketAddr>; RECENT_DESTS],
    recent_len: usize,
    /// When the send now in the kernel started. 0: none.
    in_flight_since_ms: u64,
    in_flight_dest: Option<SocketAddr>,
    in_flight_src: Option<IpAddr>,
    /// A stuck kernel send has already asked for a rebind.
    send_stuck_asked: bool,
}

/// Shared by the socket and the task that rebinds it.
pub struct Recovery {
    flags: Mutex<Flags>,
    origin: Instant,
    last_wall: Mutex<SystemTime>,
    last_mono: Mutex<Instant>,
    stopped: AtomicBool,
    /// The socket Quinn is meant to be using. Held weakly so the
    /// endpoint can drop it.
    live: Mutex<Weak<SeenSocket>>,
}

impl std::fmt::Debug for Recovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let flags = self.flags.lock().unwrap_or_else(|e| e.into_inner());
        f.debug_struct("Recovery")
            .field("want", &flags.want)
            .field("stalled", &flags.stalled)
            .field("stopped", &self.stopped.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Recovery {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            flags: Mutex::new(Flags {
                want: false,
                stalled: false,
                next_ms: 0,
                failures: 0,
                last_dest_log_ms: 0,
                last_send_ok_ms: 0,
                last_recv_ms: 0,
                recv_burst_start_ms: 0,
                tx_stuck_asked: false,
                attempts_since_ok: 0,
                failed_since_ok: 0,
                blocked_since_ok: 0,
                wouldblock_since_ok: 0,
                enobufs_since_ok: 0,
                queue_since_ok: 0,
                wait_since_ok: 0,
                errnos: [None; ERRNO_SLOTS],
                routed_block_start_ms: 0,
                last_routed_block_ms: 0,
                would_block_asked: false,
                recent_dests: [None; RECENT_DESTS],
                recent_len: 0,
                in_flight_since_ms: 0,
                in_flight_dest: None,
                in_flight_src: None,
                send_stuck_asked: false,
            }),
            origin: Instant::now(),
            last_wall: Mutex::new(SystemTime::now()),
            last_mono: Mutex::new(Instant::now()),
            stopped: AtomicBool::new(false),
            live: Mutex::new(Weak::new()),
        })
    }

    fn flags(&self) -> std::sync::MutexGuard<'_, Flags> {
        self.flags.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }

    /// A send the system refused. Further sends wait for a rebind.
    pub fn note_send_failure(&self) {
        let mut flags = self.flags();
        flags.want = true;
        flags.stalled = true;
    }

    /// A send succeeded, or the kernel answered a path error. Either
    /// way the transmit side is alive.
    fn note_send_ok(&self) {
        let mut flags = self.flags();
        flags.last_send_ok_ms = self.now_ms().max(1);
        flags.recv_burst_start_ms = 0;
        flags.tx_stuck_asked = false;
        clear_send_counts(&mut flags);
        flags.send_stuck_asked = false;
    }

    fn note_send_attempt(&self, dest: SocketAddr, _src_ip: Option<IpAddr>) {
        let mut flags = self.flags();
        flags.attempts_since_ok = flags.attempts_since_ok.saturating_add(1);
        if flags.recent_len < RECENT_DESTS {
            let slot = flags.recent_len;
            flags.recent_dests[slot] = Some(dest);
            flags.recent_len += 1;
        } else {
            flags.recent_dests.rotate_left(1);
            flags.recent_dests[RECENT_DESTS - 1] = Some(dest);
        }
    }

    fn note_send_in_kernel(&self, dest: SocketAddr, src_ip: Option<IpAddr>) {
        let mut flags = self.flags();
        flags.in_flight_since_ms = self.now_ms().max(1);
        flags.in_flight_dest = Some(dest);
        flags.in_flight_src = src_ip;
    }

    fn note_send_finished(&self) {
        let mut flags = self.flags();
        flags.in_flight_since_ms = 0;
        flags.in_flight_dest = None;
        flags.in_flight_src = None;
    }

    fn note_send_refused(&self, error: &io::Error) {
        let mut flags = self.flags();
        flags.failed_since_ok = flags.failed_since_ok.saturating_add(1);
        note_errno(&mut flags, error);
    }

    /// The send-thread queue was full. Quinn is told to try again.
    /// This is not a kernel `WouldBlock`, and it does not start the
    /// routed stall clock.
    fn note_send_queue_full(&self) {
        let mut flags = self.flags();
        flags.blocked_since_ok = flags.blocked_since_ok.saturating_add(1);
        flags.queue_since_ok = flags.queue_since_ok.saturating_add(1);
    }

    /// `try_send` waited `SEND_WAIT` and the kernel still had the datagram.
    fn note_send_wait(&self) {
        let mut flags = self.flags();
        flags.blocked_since_ok = flags.blocked_since_ok.saturating_add(1);
        flags.wait_since_ok = flags.wait_since_ok.saturating_add(1);
    }

    /// The kernel returned `WouldBlock` or `ENOBUFS`. A routed
    /// destination starts the stall clock. `fe80::/10` and `169.254/16`
    /// are counted and left off that clock.
    fn note_kernel_block(&self, dest: SocketAddr, error: &io::Error) {
        let mut flags = self.flags();
        flags.blocked_since_ok = flags.blocked_since_ok.saturating_add(1);
        if is_enobufs(error) {
            flags.enobufs_since_ok = flags.enobufs_since_ok.saturating_add(1);
        } else {
            flags.wouldblock_since_ok = flags.wouldblock_since_ok.saturating_add(1);
        }
        note_errno(&mut flags, error);
        if link_local_dest(dest) {
            return;
        }
        let now = self.now_ms().max(1);
        if flags.routed_block_start_ms == 0 {
            flags.routed_block_start_ms = now;
        }
        flags.last_routed_block_ms = now;
    }

    /// True once when a `sendmsg` has been in the kernel for
    /// `TX_STUCK_AFTER`. That call can stop the receive path, so this
    /// does not wait for a receive burst.
    pub fn send_stuck(&self) -> bool {
        let mut flags = self.flags();
        if flags.send_stuck_asked || flags.in_flight_since_ms == 0 {
            return false;
        }
        let now = self.now_ms();
        if now.saturating_sub(flags.in_flight_since_ms) < TX_STUCK_AFTER.as_millis() as u64 {
            return false;
        }
        flags.send_stuck_asked = true;
        true
    }

    /// Counts and destinations since the last completed send, for the
    /// rebind log.
    pub fn send_report(&self) -> String {
        let flags = self.flags();
        let now = self.now_ms();
        let mut dests = String::new();
        for dest in flags.recent_dests.iter().flatten() {
            if !dests.is_empty() {
                dests.push(' ');
            }
            dests.push_str(&dest.to_string());
        }
        if dests.is_empty() {
            dests.push_str("none");
        }
        let in_flight = if flags.in_flight_since_ms == 0 {
            "none".to_string()
        } else {
            format!(
                "{} src={:?} for {} ms",
                flags
                    .in_flight_dest
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| "?".into()),
                flags.in_flight_src,
                now.saturating_sub(flags.in_flight_since_ms)
            )
        };
        format!(
            "attempts={} failed={} blocked={} wouldblock={} enobufs={} queue={} wait={} errno={} dests={} in_flight={} {}",
            flags.attempts_since_ok,
            flags.failed_since_ok,
            flags.blocked_since_ok,
            flags.wouldblock_since_ok,
            flags.enobufs_since_ok,
            flags.queue_since_ok,
            flags.wait_since_ok,
            errno_report(&flags),
            dests,
            in_flight,
            self.socket_buffer_report()
        )
    }

    /// `SO_SNDBUF` and unsent bytes on the live socket. On Darwin the
    /// unsent count is `SO_NWRITE`. On Linux it is `SIOCOUTQ`.
    fn socket_buffer_report(&self) -> String {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner()).upgrade();
        let Some(seen) = live else {
            return "sndbuf=none nwrite=none".into();
        };
        let Some(sock) = seen.socket() else {
            return "sndbuf=none nwrite=none".into();
        };
        socket_buffer_report(&sock)
    }

    /// True once when the kernel has returned only `WouldBlock` or
    /// `ENOBUFS` to a routed peer for `TX_STUCK_AFTER`, and no send
    /// has succeeded in that time. A receive burst is not required:
    /// the soak of the send thread stayed silent for about 90 s while
    /// every send returned immediately. Link-local destinations do
    /// not start this clock. A queue-full or 100 ms wait does not
    /// either; those are not a kernel result.
    pub fn would_block_stuck(&self) -> bool {
        let mut flags = self.flags();
        if flags.would_block_asked || flags.routed_block_start_ms == 0 || flags.last_routed_block_ms == 0 {
            return false;
        }
        let now = self.now_ms();
        let stuck_after = TX_STUCK_AFTER.as_millis() as u64;
        let block_gap = RECV_BURST_GAP.as_millis() as u64;
        if now.saturating_sub(flags.last_routed_block_ms) > block_gap {
            return false;
        }
        if now.saturating_sub(flags.routed_block_start_ms) < stuck_after {
            return false;
        }
        let silent_since = if flags.last_send_ok_ms == 0 {
            0
        } else {
            flags.last_send_ok_ms
        };
        if now.saturating_sub(silent_since) < stuck_after {
            return false;
        }
        flags.would_block_asked = true;
        true
    }

    /// A datagram arrived. Used with `tx_stuck` to notice a socket
    /// that still receives after transmits have stopped.
    pub fn note_recv(&self) {
        let mut flags = self.flags();
        let now = self.now_ms().max(1);
        let gap = RECV_BURST_GAP.as_millis() as u64;
        if flags.last_recv_ms == 0 || now.saturating_sub(flags.last_recv_ms) > gap {
            flags.recv_burst_start_ms = now;
        }
        flags.last_recv_ms = now;
    }

    /// How long since a datagram last left the socket. Logged when a
    /// receive-without-send stall asks for a rebind.
    pub fn silent_for_ms(&self) -> u64 {
        let flags = self.flags();
        let now = self.now_ms();
        if flags.last_send_ok_ms == 0 {
            now
        } else {
            now.saturating_sub(flags.last_send_ok_ms)
        }
    }

    /// True once when a receive burst has lasted `TX_STUCK_AFTER`
    /// without a successful send. Asking twice before the rebind
    /// would just log again. One ACK after a send, then quiet, is
    /// idle traffic: the burst ends when receives pause.
    pub fn tx_stuck(&self) -> bool {
        let mut flags = self.flags();
        if flags.tx_stuck_asked || flags.recv_burst_start_ms == 0 || flags.last_recv_ms == 0 {
            return false;
        }
        if flags.last_send_ok_ms >= flags.last_recv_ms {
            return false;
        }
        if flags.last_send_ok_ms > flags.recv_burst_start_ms {
            return false;
        }
        let now = self.now_ms();
        let stuck_after = TX_STUCK_AFTER.as_millis() as u64;
        let burst_gap = RECV_BURST_GAP.as_millis() as u64;
        if now.saturating_sub(flags.last_recv_ms) > burst_gap {
            return false;
        }
        if now.saturating_sub(flags.recv_burst_start_ms) < stuck_after {
            return false;
        }
        flags.tx_stuck_asked = true;
        true
    }

    /// Whether a per-destination or link-local failure should be written
    /// to `SWARM_LOG` now. Those can repeat for every `fe80::` probe.
    fn should_log_dest_failure(&self) -> bool {
        let mut flags = self.flags();
        let now = self.now_ms();
        if flags.last_dest_log_ms != 0 && now.saturating_sub(flags.last_dest_log_ms) < 1_000 {
            return false;
        }
        flags.last_dest_log_ms = now.max(1);
        true
    }

    /// The addresses changed, or the machine woke: rebind even if sends
    /// are still succeeding, since the socket may be bound to a path
    /// that has gone.
    pub fn request(&self) {
        let mut flags = self.flags();
        let first = !flags.want;
        flags.want = true;
        drop(flags);
        if first {
            tracing::warn!("QUIC socket rebind requested");
        }
    }

    pub fn stalled(&self) -> bool {
        self.flags().stalled
    }

    /// Whether a rebind is due now. A request inside the wait stays
    /// pending until the wait is over, so a host with no network is
    /// not rebound in a tight loop.
    pub fn due(&self) -> bool {
        let flags = self.flags();
        flags.want && self.now_ms() >= flags.next_ms
    }

    pub fn rebind_ok(&self) {
        let mut flags = self.flags();
        flags.want = false;
        flags.stalled = false;
        flags.failures = 0;
        flags.last_send_ok_ms = self.now_ms().max(1);
        flags.last_recv_ms = 0;
        flags.recv_burst_start_ms = 0;
        flags.tx_stuck_asked = false;
        clear_send_counts(&mut flags);
        flags.in_flight_since_ms = 0;
        flags.in_flight_dest = None;
        flags.in_flight_src = None;
        flags.send_stuck_asked = false;
        flags.next_ms = self.now_ms() + REBIND_FIRST.as_millis() as u64;
    }

    pub fn rebind_failed(&self) {
        let mut flags = self.flags();
        flags.failures = flags.failures.saturating_add(1);
        let wait = REBIND_FIRST
            .saturating_mul(1 << flags.failures.min(4))
            .min(REBIND_MOST);
        flags.next_ms = self.now_ms() + wait.as_millis() as u64;
        // Let sends be tried again after the wait. If they fail, the
        // socket is stalled again and the next attempt is later.
        flags.stalled = false;
        flags.want = true;
    }

    /// True once, when the wall clock has jumped ahead of the monotonic
    /// clock by more than a display sleep would.
    pub fn woke(&self) -> bool {
        let wall = SystemTime::now();
        let mono = Instant::now();
        let mut last_wall = self.last_wall.lock().unwrap_or_else(|e| e.into_inner());
        let mut last_mono = self.last_mono.lock().unwrap_or_else(|e| e.into_inner());
        let wall_gap = wall.duration_since(*last_wall).unwrap_or(Duration::ZERO);
        let mono_gap = mono.saturating_duration_since(*last_mono);
        *last_wall = wall;
        *last_mono = mono;
        wall_gap > mono_gap + SLEPT_FOR
    }

    /// Remember `socket` as the live one and return the previous live
    /// socket, if it is still around.
    pub fn swap_live(&self, socket: &Arc<SeenSocket>) -> Option<Arc<SeenSocket>> {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let previous = live.upgrade();
        *live = Arc::downgrade(socket);
        previous.filter(|old| !Arc::ptr_eq(old, socket))
    }

    #[cfg(test)]
    fn snapshot(&self) -> (bool, bool) {
        let flags = self.flags();
        (flags.want, flags.stalled)
    }
}

/// One datagram for the send thread. The contents are copied because
/// Quinn reuses its transmit buffer as soon as `try_send` returns.
struct SendJob {
    dest: SocketAddr,
    ecn: Option<quinn::udp::EcnCodepoint>,
    contents: Vec<u8>,
    segment_size: Option<usize>,
    src_ip: Option<IpAddr>,
    reply: SyncSender<io::Result<()>>,
}

/// State the send thread shares with the socket. Receives stay on the
/// Tokio runtime; only `sendmsg` runs here, so a kernel call that sits
/// cannot pin a runtime worker.
struct SendShared {
    io: Mutex<Option<Arc<tokio::net::UdpSocket>>>,
    state: UdpSocketState,
    recovery: Arc<Recovery>,
    local: SocketAddr,
    retired: AtomicBool,
    send_blocked: AtomicBool,
    write_ready: Arc<Notify>,
}

/// A Tokio UDP socket whose sends report the system's error.
pub struct SeenSocket {
    shared: Arc<SendShared>,
    recv_waker: Mutex<Option<Waker>>,
    send_tx: Mutex<Option<SyncSender<SendJob>>>,
}

impl std::fmt::Debug for SeenSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeenSocket")
            .field("local", &self.shared.local)
            .field("retired", &self.shared.retired.load(Ordering::Relaxed))
            .finish()
    }
}

impl SeenSocket {
    pub fn new(socket: std::net::UdpSocket, recovery: Arc<Recovery>) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        ensure_send_buffer(&socket);
        let local = socket.local_addr()?;
        let state = UdpSocketState::new((&socket).into())?;
        let io = tokio::net::UdpSocket::from_std(socket)?;
        let shared = Arc::new(SendShared {
            io: Mutex::new(Some(Arc::new(io))),
            state,
            recovery,
            local,
            retired: AtomicBool::new(false),
            send_blocked: AtomicBool::new(false),
            write_ready: Arc::new(Notify::new()),
        });
        let (tx, rx) = mpsc::sync_channel(32);
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("swarm-quic-send".into())
            .spawn(move || send_loop(rx, thread_shared))
            .map_err(|e| io::Error::other(format!("QUIC send thread: {e}")))?;
        Ok(Self {
            shared,
            recv_waker: Mutex::new(None),
            send_tx: Mutex::new(Some(tx)),
        })
    }

    /// Stop using this socket. Quinn 0.11.11 drops `prev_socket` when
    /// that socket's `poll_recv` returns an `io::Error`, so retiring
    /// after `rebind_abstract` lets the driver close the old fd. Doing
    /// this while the socket is still the endpoint's current one would
    /// kill the endpoint: only `prev_socket` errors are ignored.
    pub fn retire(&self) {
        if self.shared.retired.swap(true, Ordering::AcqRel) {
            return;
        }
        // Wake first, then close: `poll_recv` stores the waker and then
        // locks `io`, so taking those locks the other way round could
        // deadlock.
        if let Some(waker) = self
            .recv_waker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            waker.wake();
        }
        self.shared.write_ready.notify_waiters();
        self.send_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        // Close the fd now so the kernel delivers `*:port` packets to
        // the replacement, even before Quinn drops `prev_socket`.
        // `shutdown` unblocks a `sendmsg` that is still in the kernel
        // on the send thread; dropping the last handle then closes.
        if let Some(sock) = self
            .shared
            .io
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            shutdown_socket(&sock);
        }
        self.shared.recovery.note_send_finished();
        tracing::warn!(local = %self.shared.local, "retired the previous QUIC socket");
    }

    fn socket(&self) -> Option<Arc<tokio::net::UdpSocket>> {
        self.shared
            .io
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn retired(&self) -> bool {
        self.shared.retired.load(Ordering::Acquire)
    }

    fn retired_error() -> io::Error {
        io::Error::new(io::ErrorKind::NotConnected, "QUIC socket retired")
    }

    fn send_blocked(&self) -> bool {
        self.shared.send_blocked.load(Ordering::Acquire)
    }

    fn note_send_blocked(&self) {
        self.shared.send_blocked.store(true, Ordering::Release);
    }

    #[cfg(test)]
    fn clear_tokio_write_ready_for_test(&self) {
        if let Some(sock) = self.socket() {
            let _ = sock.try_io(tokio::io::Interest::WRITABLE, || {
                Err::<(), _>(io::ErrorKind::WouldBlock.into())
            });
        }
    }

    #[cfg(test)]
    fn tokio_write_ready_for_test(&self) -> bool {
        match self.socket() {
            Some(sock) => sock
                .try_io(tokio::io::Interest::WRITABLE, || Ok(()))
                .is_ok(),
            None => false,
        }
    }

    #[cfg(test)]
    async fn wait_tokio_writable_for_test(&self) {
        std::future::poll_fn(|cx| match self.socket() {
            Some(sock) => sock.poll_send_ready(cx),
            None => Poll::Ready(Ok(())),
        })
        .await
        .expect("tokio reports the socket writable");
    }
}

/// Whether a failed send should stall the socket and ask for a rebind.
/// Link-local IPv6 (`fe80::/10`) and a single per-destination error
/// (`EHOSTUNREACH`, a filter's `EPERM`, and the rest) must not: one
/// unreachable or filtered peer would otherwise stop every other send.
fn send_failure_recovers(dest: SocketAddr, error: &io::Error, recovery: &Recovery) -> bool {
    if link_local_dest(dest) {
        // Warn so `SWARM_LOG` records Little Snitch / CFIL refusals to
        // `fe80::` and `169.254/16` peers. Debug never left the process.
        if recovery.should_log_dest_failure() {
            tracing::warn!(%dest, error = %error, "QUIC send to a link-local address failed");
        }
        return false;
    }
    if per_destination_error(error) {
        // A path error is not a dead socket. The 4.0.20 Mac reported
        // `EHOSTUNREACH` to the relay while that host was reachable,
        // and eight of those used to rebind.
        if recovery.should_log_dest_failure() {
            tracing::warn!(%dest, error = %error, "QUIC send to one destination failed");
        }
        return false;
    }
    tracing::warn!(%dest, error = %error, "QUIC socket send failed; rebinding");
    true
}

fn link_local_dest(dest: SocketAddr) -> bool {
    is_link_local_ip(canonical_ip(dest.ip()))
}

fn per_destination_error(error: &io::Error) -> bool {
    if matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied
            | io::ErrorKind::AddrNotAvailable
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
    ) {
        return true;
    }
    match error.raw_os_error() {
        Some(code) => dest_errno(code),
        None => false,
    }
}

#[cfg(unix)]
fn dest_errno(code: i32) -> bool {
    matches!(
        code,
        libc::EHOSTUNREACH
            | libc::ENETUNREACH
            | libc::EACCES
            | libc::EPERM
            | libc::EADDRNOTAVAIL
            | libc::EHOSTDOWN
    )
}

#[cfg(windows)]
fn dest_errno(code: i32) -> bool {
    // WSAEACCES, WSAEADDRNOTAVAIL, WSAENETUNREACH, WSAEHOSTDOWN, WSAEHOSTUNREACH
    matches!(code, 10013 | 10049 | 10051 | 10064 | 10065)
}

#[cfg(not(any(unix, windows)))]
fn dest_errno(_code: i32) -> bool {
    false
}

fn ensure_nonblocking(sock: &tokio::net::UdpSocket) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = sock.as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags >= 0 && flags & libc::O_NONBLOCK == 0 {
            let _ = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        }
    }
    #[cfg(not(unix))]
    {
        let _ = sock;
    }
}

fn shutdown_socket(sock: &tokio::net::UdpSocket) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let _ = unsafe { libc::shutdown(sock.as_raw_fd(), libc::SHUT_RDWR) };
    }
    #[cfg(not(unix))]
    {
        let _ = sock;
    }
}

fn clear_send_counts(flags: &mut Flags) {
    flags.attempts_since_ok = 0;
    flags.failed_since_ok = 0;
    flags.blocked_since_ok = 0;
    flags.wouldblock_since_ok = 0;
    flags.enobufs_since_ok = 0;
    flags.queue_since_ok = 0;
    flags.wait_since_ok = 0;
    flags.errnos = [None; ERRNO_SLOTS];
    flags.recent_len = 0;
    flags.recent_dests = [None; RECENT_DESTS];
    flags.routed_block_start_ms = 0;
    flags.last_routed_block_ms = 0;
    flags.would_block_asked = false;
}

fn note_errno(flags: &mut Flags, error: &io::Error) {
    let code = error.raw_os_error().unwrap_or(0);
    for slot in &mut flags.errnos {
        match slot {
            Some((seen, count)) if *seen == code => {
                *count = count.saturating_add(1);
                return;
            }
            None => {
                *slot = Some((code, 1));
                return;
            }
            Some(_) => {}
        }
    }
}

fn errno_report(flags: &Flags) -> String {
    let mut text = String::new();
    for (code, count) in flags.errnos.iter().flatten() {
        if !text.is_empty() {
            text.push(',');
        }
        text.push_str(&format!("{code}:{count}"));
    }
    if text.is_empty() {
        text.push_str("none");
    }
    text
}

/// Raise a small UDP send buffer. See `MIN_SEND_BUFFER`.
fn ensure_send_buffer(socket: &std::net::UdpSocket) {
    let sock = socket2::SockRef::from(socket);
    let Ok(current) = sock.send_buffer_size() else {
        return;
    };
    if current < MIN_SEND_BUFFER {
        let _ = sock.set_send_buffer_size(MIN_SEND_BUFFER);
    }
}

fn socket_buffer_report(sock: &tokio::net::UdpSocket) -> String {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = sock.as_raw_fd();
        let sndbuf = getsockopt_i32(fd, libc::SOL_SOCKET, libc::SO_SNDBUF)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "none".into());
        let nwrite = unsent_bytes(fd)
            .map(|n| n.to_string())
            .unwrap_or_else(|| "n/a".into());
        format!("sndbuf={sndbuf} nwrite={nwrite}")
    }
    #[cfg(not(unix))]
    {
        let _ = sock;
        "sndbuf=none nwrite=none".into()
    }
}

#[cfg(unix)]
fn getsockopt_i32(fd: std::os::fd::RawFd, level: i32, name: i32) -> Option<i32> {
    let mut value: libc::c_int = 0;
    let mut len = std::mem::size_of_val(&value) as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            level,
            name,
            &mut value as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    (rc == 0).then_some(value)
}

/// Unsent bytes. Darwin reports them as `SO_NWRITE`. Linux reports
/// them as `SIOCOUTQ` (`0x5411`).
#[cfg(unix)]
fn unsent_bytes(fd: std::os::fd::RawFd) -> Option<i32> {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        getsockopt_i32(fd, libc::SOL_SOCKET, libc::SO_NWRITE)
    }
    #[cfg(target_os = "linux")]
    {
        let mut value: libc::c_int = 0;
        let rc = unsafe { libc::ioctl(fd, 0x5411, &mut value) };
        (rc == 0).then_some(value)
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
    {
        let _ = fd;
        None
    }
}

fn is_enobufs(error: &io::Error) -> bool {
    #[cfg(unix)]
    {
        error.raw_os_error() == Some(libc::ENOBUFS)
    }
    #[cfg(windows)]
    {
        error.raw_os_error() == Some(10055) // WSAENOBUFS
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = error;
        false
    }
}

impl AsyncUdpSocket for SeenSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(SendPoller {
            socket: self,
            waiting: None,
            write_wait: None,
            blocked_wait: None,
        })
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        if self.retired() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if self.shared.recovery.stalled() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let dest = transmit.destination;
        let src_ip = usable_src_ip(dest, transmit.src_ip);
        self.shared.recovery.note_send_attempt(dest, src_ip);
        if skip_kernel_send(dest) {
            // A link-local destination with no interface cannot be
            // routed. Calling `sendmsg` has sat in the kernel on
            // macOS; drop the datagram here instead.
            let error = io::Error::from_raw_os_error({
                #[cfg(unix)]
                {
                    libc::EHOSTUNREACH
                }
                #[cfg(not(unix))]
                {
                    10065
                }
            });
            self.shared.recovery.note_send_refused(&error);
            let _ = send_failure_recovers(dest, &error, &self.shared.recovery);
            self.shared.recovery.note_send_ok();
            return Ok(());
        }
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let job = SendJob {
            dest,
            ecn: transmit.ecn,
            contents: transmit.contents.to_vec(),
            segment_size: transmit.segment_size,
            src_ip,
            reply: reply_tx,
        };
        let queued = {
            let tx = self.send_tx.lock().unwrap_or_else(|e| e.into_inner());
            match tx.as_ref() {
                Some(tx) => tx.try_send(job).is_ok(),
                None => false,
            }
        };
        if !queued {
            self.shared.recovery.note_send_queue_full();
            self.note_send_blocked();
            return Err(io::ErrorKind::WouldBlock.into());
        }
        match reply_rx.recv_timeout(SEND_WAIT) {
            Ok(result) => result,
            Err(RecvTimeoutError::Timeout) => {
                // The kernel still has the datagram. Leave the send
                // thread to finish it; Quinn retries, and a call that
                // lasts `TX_STUCK_AFTER` rebinds the socket.
                if self.shared.recovery.should_log_dest_failure() {
                    tracing::warn!(
                        dest = %dest,
                        src_ip = ?src_ip,
                        "QUIC send still in the kernel"
                    );
                }
                self.shared.recovery.note_send_wait();
                self.note_send_blocked();
                Err(io::ErrorKind::WouldBlock.into())
            }
            Err(RecvTimeoutError::Disconnected) => Err(io::ErrorKind::WouldBlock.into()),
        }
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        loop {
            if self.retired() {
                return Poll::Ready(Err(Self::retired_error()));
            }
            *self.recv_waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
            if self.retired() {
                return Poll::Ready(Err(Self::retired_error()));
            }
            let Some(sock) = self.socket() else {
                return Poll::Ready(Err(Self::retired_error()));
            };
            match sock.poll_recv_ready(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
            let recvd = sock.try_io(tokio::io::Interest::READABLE, || {
                self.shared.state.recv((&*sock).into(), bufs, meta)
            });
            if let Ok(res) = recvd {
                if res > 0 {
                    self.shared.recovery.note_recv();
                }
                return Poll::Ready(Ok(res));
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.shared.local)
    }

    fn max_transmit_segments(&self) -> usize {
        self.shared.state.max_gso_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.shared.state.gro_segments()
    }

    fn may_fragment(&self) -> bool {
        self.shared.state.may_fragment()
    }
}

impl Drop for SeenSocket {
    fn drop(&mut self) {
        self.retire();
    }
}

fn send_loop(rx: Receiver<SendJob>, shared: Arc<SendShared>) {
    while let Ok(job) = rx.recv() {
        shared.recovery.note_send_in_kernel(job.dest, job.src_ip);
        let result = send_job(&shared, &job);
        shared.recovery.note_send_finished();
        let _ = job.reply.send(result);
        shared.write_ready.notify_waiters();
    }
}

fn send_job(shared: &SendShared, job: &SendJob) -> io::Result<()> {
    let transmit = Transmit {
        destination: job.dest,
        ecn: job.ecn,
        contents: &job.contents,
        segment_size: job.segment_size,
        src_ip: job.src_ip,
    };
    let sent = {
        let sock = shared.io.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(sock) = sock else {
            return Err(io::ErrorKind::WouldBlock.into());
        };
        send_now(shared, &sock, &transmit)
    };
    finish_send(shared, &transmit, sent)
}

/// One non-blocking `sendmsg`. Tokio's cached writable bit is not
/// consulted: after `WouldBlock` that bit can stay clear while the
/// datagram socket is still writable.
fn send_now(
    shared: &SendShared,
    sock: &tokio::net::UdpSocket,
    transmit: &Transmit,
) -> io::Result<()> {
    ensure_nonblocking(sock);
    let mut attempt = 0;
    loop {
        match shared.state.try_send(sock.into(), transmit) {
            Ok(()) => return Ok(()),
            Err(error) if is_enobufs(&error) && attempt < ENOBUFS_RETRIES => {
                attempt += 1;
            }
            Err(error) if is_enobufs(&error) => {
                // Keep the errno so the rebind log can tell `ENOBUFS`
                // from `WouldBlock`. Quinn is still given `WouldBlock`.
                return Err(error);
            }
            Err(error) => return Err(error),
        }
    }
}

fn finish_send(shared: &SendShared, transmit: &Transmit, sent: io::Result<()>) -> io::Result<()> {
    match sent {
        Ok(()) => {
            shared.send_blocked.store(false, Ordering::Release);
            shared.recovery.note_send_ok();
            Ok(())
        }
        Err(e) if e.kind() == io::ErrorKind::WouldBlock || is_enobufs(&e) => {
            shared.recovery.note_kernel_block(transmit.destination, &e);
            shared.send_blocked.store(true, Ordering::Release);
            Err(io::ErrorKind::WouldBlock.into())
        }
        Err(_) if shared.retired.load(Ordering::Acquire) => Err(io::ErrorKind::WouldBlock.into()),
        Err(e) => {
            #[cfg(target_os = "macos")]
            if retry_plain(&e) {
                let sock = shared
                    .io
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .clone();
                let plain = sock.map(|sock| send_plain(&sock, transmit));
                if matches!(plain, Some(Ok(()))) {
                    shared.send_blocked.store(false, Ordering::Release);
                    shared.recovery.note_send_ok();
                    return Ok(());
                }
            }
            shared.recovery.note_send_refused(&e);
            if send_failure_recovers(transmit.destination, &e, &shared.recovery) {
                shared.recovery.note_send_failure();
                return Err(io::ErrorKind::WouldBlock.into());
            }
            shared.recovery.note_send_ok();
            Ok(())
        }
    }
}

/// A source address Quinn took from the arriving packet. A link-local
/// source toward a routed peer leaves with `fe80::`, which the relay
/// cannot answer. An address of the wrong family is the same kind of
/// mistake on a dual-stack socket.
fn usable_src_ip(dest: SocketAddr, src_ip: Option<IpAddr>) -> Option<IpAddr> {
    let src = src_ip?;
    if src.is_unspecified() || src.is_multicast() || (src.is_loopback() && !dest.ip().is_loopback()) {
        return None;
    }
    let dest_ip = canonical_ip(dest.ip());
    let src_ip = canonical_ip(src);
    if src_ip.is_ipv4() != dest_ip.is_ipv4() {
        return None;
    }
    // Routed traffic must not leave from a link-local address: the
    // relay then sees this device at `fe80::`.
    if is_link_local_ip(src_ip) && !is_link_local_ip(dest_ip) {
        return None;
    }
    Some(src)
}

fn skip_kernel_send(dest: SocketAddr) -> bool {
    match dest {
        SocketAddr::V6(v6) => v6.ip().is_unicast_link_local() && v6.scope_id() == 0,
        SocketAddr::V4(_) => false,
    }
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        v4 => v4,
    }
}

fn is_link_local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unicast_link_local(),
    }
}

/// Writable when the socket is, and not while a rebind is pending.
/// Each poller waits on `Notify`, so concurrent connections cannot
/// steal one another's writability wakeup.
struct SendPoller {
    socket: Arc<SeenSocket>,
    waiting: Option<Pin<Box<tokio::time::Sleep>>>,
    write_wait: Option<Pin<Box<OwnedNotified>>>,
    /// After `WouldBlock`, wait this long and probe again. A writable
    /// edge from the reactor is not required.
    blocked_wait: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl std::fmt::Debug for SendPoller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendPoller").finish()
    }
}

impl UdpPoller for SendPoller {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        if self.socket.retired() {
            return self.pending_until_rebind(cx);
        }
        if !self.socket.shared.recovery.stalled() {
            self.waiting = None;
        } else {
            // Keep the deadline from the first stalled poll. Resetting it
            // on every poll would mean a driver polled faster than 200 ms
            // never finishes the wait, and `drive_transmit` stays blocked.
            if self.waiting.is_none() {
                self.waiting = Some(Box::pin(tokio::time::sleep(STALL_WAIT)));
            }
            if self
                .waiting
                .as_mut()
                .expect("just set")
                .as_mut()
                .poll(cx)
                .is_pending()
            {
                return Poll::Pending;
            }
            self.waiting = None;
            if self.socket.shared.recovery.stalled() {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
        }
        self.poll_write_ready(cx)
    }
}

impl SendPoller {
    /// Quinn 0.11.11 treats a `UdpPoller` error as fatal: `drive_transmit`
    /// returns it and the connection driver exits. Receives keep arriving
    /// on the endpoint, and this connection never sends again. After a
    /// rebind the driver still holds this poller until it processes
    /// `ConnectionEvent::Rebind`, so a retired socket stays pending.
    /// The first poll asks to be woken once so that next poll can take
    /// the rebind; later polls wait on `write_ready` rather than spinning.
    fn pending_until_rebind(&mut self, cx: &mut Context) -> Poll<io::Result<()>> {
        self.waiting = None;
        if self.write_wait.is_none() {
            self.write_wait = Some(Box::pin(
                self.socket.shared.write_ready.clone().notified_owned(),
            ));
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let _ = self
            .write_wait
            .as_mut()
            .expect("just set")
            .as_mut()
            .poll(cx);
        Poll::Pending
    }

    fn poll_write_ready(&mut self, cx: &mut Context) -> Poll<io::Result<()>> {
        if self.socket.retired() {
            return self.pending_until_rebind(cx);
        }
        if !self.socket.send_blocked() {
            self.blocked_wait = None;
            self.write_wait = None;
            return Poll::Ready(Ok(()));
        }
        // A datagram socket can stay writable after `WouldBlock`, so the
        // reactor may never fire again. Probe after a short wait instead
        // of sleeping on Tokio's cached writable bit.
        if self.blocked_wait.is_none() {
            self.blocked_wait = Some(Box::pin(tokio::time::sleep(WRITE_RETRY)));
        }
        if self
            .blocked_wait
            .as_mut()
            .expect("just set")
            .as_mut()
            .poll(cx)
            .is_pending()
        {
            return Poll::Pending;
        }
        self.blocked_wait = None;
        Poll::Ready(Ok(()))
    }
}

#[cfg(target_os = "macos")]
fn retry_plain(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EINVAL)
            | Some(libc::EADDRNOTAVAIL)
            | Some(libc::EHOSTUNREACH)
            | Some(libc::EHOSTDOWN)
    )
}

/// One send with no `IP_TOS`, `IPV6_TCLASS` or packet-info control
/// message. macOS rejects those on some sockets and on a source address
/// that has gone, and quinn-udp 0.5.16 does not retry without them.
#[cfg(target_os = "macos")]
fn send_plain(io: &tokio::net::UdpSocket, transmit: &Transmit) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let dest = mapped_if_needed(io.local_addr()?, transmit.destination);
    let addr = socket2::SockAddr::from(dest);
    let sent = unsafe {
        libc::sendto(
            io.as_raw_fd(),
            transmit.contents.as_ptr().cast(),
            transmit.contents.len(),
            0,
            addr.as_ptr().cast(),
            addr.len(),
        )
    };
    if sent < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn mapped_if_needed(local: SocketAddr, dest: SocketAddr) -> SocketAddr {
    match (local, dest) {
        (SocketAddr::V6(_), SocketAddr::V4(v4)) => {
            SocketAddr::from((v4.ip().to_ipv6_mapped(), v4.port()))
        }
        _ => dest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quinn::AsyncUdpSocket;
    use std::sync::atomic::AtomicBool;
    use std::task::Wake;
    use std::time::Instant;

    #[test]
    fn a_rebind_is_not_retried_until_the_wait_is_over() {
        let recovery = Recovery::new();
        recovery.note_send_failure();
        assert!(recovery.due(), "the first failure is tried at once");
        recovery.rebind_failed();
        recovery.request();
        assert!(!recovery.due(), "a failure waits before the next try");
        assert!(
            !recovery.stalled(),
            "sends may be tried again after a failed rebind, until they fail"
        );
    }

    #[test]
    fn a_successful_rebind_clears_the_stall() {
        let recovery = Recovery::new();
        recovery.note_send_failure();
        assert!(recovery.stalled());
        recovery.rebind_ok();
        assert!(!recovery.stalled());
        assert!(!recovery.due());
    }

    #[test]
    fn a_send_failure_stalls_and_asks_for_a_rebind() {
        let recovery = Recovery::new();
        recovery.note_send_failure();
        let (want, stalled) = recovery.snapshot();
        assert!(
            want && stalled,
            "a refused send stalls and asks for a rebind together"
        );
        assert!(recovery.due(), "the first failure is tried at once");
    }

    #[test]
    fn concurrent_failure_and_rebind_never_stall_without_a_pending_rebind() {
        let recovery = Recovery::new();
        let stop = Arc::new(AtomicBool::new(false));
        let sampler = {
            let recovery = recovery.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let (want, stalled) = recovery.snapshot();
                    assert!(want || !stalled, "stalled without a pending rebind");
                    let _ = recovery.due();
                    let (want, stalled) = recovery.snapshot();
                    assert!(
                        want || !stalled,
                        "due() left transmits stalled with no rebind"
                    );
                }
            })
        };
        let fail = {
            let recovery = recovery.clone();
            std::thread::spawn(move || {
                for _ in 0..20_000 {
                    recovery.note_send_failure();
                }
            })
        };
        let rebound = {
            let recovery = recovery.clone();
            std::thread::spawn(move || {
                for i in 0..20_000 {
                    if i % 2 == 0 {
                        recovery.rebind_ok();
                    } else {
                        recovery.rebind_failed();
                    }
                    recovery.request();
                }
            })
        };
        fail.join().expect("send-failure thread");
        rebound.join().expect("rebind thread");
        stop.store(true, Ordering::Relaxed);
        sampler.join().expect("sampler thread");
        let (want, stalled) = recovery.snapshot();
        assert!(
            want || !stalled,
            "final state stalled without a pending rebind"
        );
    }

    #[test]
    fn clocks_that_move_together_are_not_a_wake() {
        let recovery = Recovery::new();
        assert!(!recovery.woke());
    }

    fn reuse_socket(addr: SocketAddr) -> std::net::UdpSocket {
        crate::transport::dual_stack_socket(addr, true).expect("bind")
    }

    fn transmit_to(dest: SocketAddr, contents: &[u8]) -> Transmit<'_> {
        Transmit {
            destination: dest,
            ecn: None,
            contents,
            segment_size: None,
            src_ip: None,
        }
    }

    /// After a rebind onto the same port, the old socket is retired so
    /// the replacement is the only one left receiving.
    #[tokio::test]
    async fn retiring_the_old_socket_lets_the_new_one_receive_on_the_same_port() {
        let recovery = Recovery::new();
        let first = reuse_socket("127.0.0.1:0".parse().unwrap());
        let port = first.local_addr().unwrap().port();
        let old = Arc::new(SeenSocket::new(first, recovery.clone()).unwrap());
        let previous = recovery.swap_live(&old);
        assert!(previous.is_none());

        let second = reuse_socket(SocketAddr::from(([127, 0, 0, 1], port)));
        let new = Arc::new(SeenSocket::new(second, recovery.clone()).unwrap());
        let previous = recovery.swap_live(&new);
        previous.expect("the first socket is still live").retire();

        let mut buf = [0u8; 64];
        let mut meta = [RecvMeta::default()];
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut iov = [IoSliceMut::new(&mut buf)];
        match old.poll_recv(&mut cx, &mut iov, &mut meta) {
            Poll::Ready(Err(e)) => assert_eq!(
                e.kind(),
                io::ErrorKind::NotConnected,
                "retired poll_recv must error so Quinn drops prev_socket"
            ),
            other => panic!("retired socket poll_recv was {other:?}"),
        }

        let sender = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        sender
            .send_to(b"after-rebind", SocketAddr::from(([127, 0, 0, 1], port)))
            .await
            .unwrap();

        let got = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let mut buf = [0u8; 64];
                let mut iov = [IoSliceMut::new(&mut buf)];
                let mut meta = [RecvMeta::default()];
                match std::future::poll_fn(|cx| new.poll_recv(cx, &mut iov, &mut meta)).await {
                    Ok(n) if n > 0 => return meta[0].len,
                    Ok(_) => continue,
                    Err(e) => panic!("new socket recv: {e}"),
                }
            }
        })
        .await
        .expect("the replacement socket received nothing");
        assert_eq!(got, b"after-rebind".len());
    }

    #[test]
    fn a_link_local_or_per_destination_error_does_not_stall_the_socket() {
        let recovery = Recovery::new();
        let link_local: SocketAddr = "[fe80::1]:1977".parse().unwrap();
        let routed: SocketAddr = "203.0.113.9:1977".parse().unwrap();
        #[cfg(unix)]
        let host_unreach = io::Error::from_raw_os_error(libc::EHOSTUNREACH);
        #[cfg(not(unix))]
        let host_unreach = io::Error::from(io::ErrorKind::HostUnreachable);
        #[cfg(unix)]
        let filtered = io::Error::from_raw_os_error(libc::EPERM);
        #[cfg(not(unix))]
        let filtered = io::Error::from(io::ErrorKind::PermissionDenied);

        assert!(
            !send_failure_recovers(link_local, &host_unreach, &recovery),
            "fe80:: must not rebind"
        );
        assert!(!recovery.stalled());
        assert!(!recovery.due());

        assert!(
            !send_failure_recovers(routed, &filtered, &recovery),
            "one filtered destination must not rebind"
        );
        assert!(!recovery.stalled());
        assert!(!recovery.due());

        assert!(!send_failure_recovers(routed, &host_unreach, &recovery));
        assert!(!recovery.stalled());

        for _ in 0..16 {
            assert!(
                !send_failure_recovers(routed, &host_unreach, &recovery),
                "repeated EHOSTUNREACH is a path error, not a dead socket"
            );
        }
        assert!(!recovery.stalled());
        assert!(!recovery.due());
    }

    /// The kernel answered, so a path error is not the 4.0.19 freeze.
    #[test]
    fn a_path_error_counts_as_transmit_alive() {
        let recovery = Recovery::new();
        recovery.note_recv();
        recovery.note_send_ok();
        let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(50);
        while Instant::now() < until {
            recovery.note_recv();
            recovery.note_send_ok();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !recovery.tx_stuck(),
            "a kernel-answered send must not look like a wedged transmit side"
        );
    }

    #[test]
    fn a_socket_level_send_failure_still_asks_for_recovery() {
        let recovery = Recovery::new();
        let routed: SocketAddr = "203.0.113.9:1977".parse().unwrap();
        #[cfg(unix)]
        let bad_fd = io::Error::from_raw_os_error(libc::EBADF);
        #[cfg(not(unix))]
        let bad_fd = io::Error::from(io::ErrorKind::BrokenPipe);
        assert!(
            send_failure_recovers(routed, &bad_fd, &recovery),
            "a dead socket still rebinds"
        );
        recovery.note_send_failure();
        assert!(recovery.stalled());
        assert!(recovery.due());
    }

    #[tokio::test]
    async fn try_send_to_link_local_does_not_stall_when_the_system_refuses() {
        let recovery = Recovery::new();
        let socket = reuse_socket("[::]:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        // Quinn polls writable before `try_send`.
        let mut poller = seen.clone().create_io_poller();
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(flag);
        let mut cx = Context::from_waker(&waker);
        let ready = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if poller.as_mut().poll_writable(&mut cx).is_ready() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(ready.is_ok(), "socket became writable");
        // No scope id: the stack refuses this, or drops it. Either way
        // the shared socket must stay usable for other peers.
        let dest: SocketAddr = "[fe80::1]:9".parse().unwrap();
        let _ = seen.try_send(&transmit_to(dest, b"probe"));
        assert!(
            !recovery.stalled(),
            "a link-local send failure stalled the socket"
        );
        assert!(
            !recovery.due(),
            "a link-local send failure asked for a rebind"
        );

        let other: SocketAddr = "[::1]:9".parse().unwrap();
        seen.try_send(&transmit_to(other, b"still-sending"))
            .expect("sends to other peers continue");
    }

    struct Flag(AtomicBool);
    impl Wake for Flag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// Polling faster than 200 ms while stalled must not push the wait
    /// out; the poller finishes the wait about 200 ms after the stall.
    #[tokio::test]
    async fn a_stalled_poller_keeps_its_deadline_when_polled_quickly() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let mut poller = seen.create_io_poller();
        recovery.note_send_failure();

        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        let start = Instant::now();
        loop {
            let poll = poller.as_mut().poll_writable(&mut cx);
            if flag.0.load(Ordering::SeqCst) && start.elapsed() >= Duration::from_millis(150) {
                break;
            }
            if start.elapsed() > Duration::from_secs(1) {
                panic!("stalled poller never finished its wait (last poll {poll:?})");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let waited = start.elapsed();
        assert!(
            waited >= Duration::from_millis(180),
            "wait ended too soon: {waited:?}"
        );
        assert!(
            waited < Duration::from_millis(600),
            "wait ran long: {waited:?}"
        );
    }

    #[tokio::test]
    async fn a_poller_clears_its_wait_when_the_stall_ends() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let mut poller = seen.create_io_poller();
        recovery.note_send_failure();
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(poller.as_mut().poll_writable(&mut cx).is_pending());
        recovery.rebind_ok();
        let ready = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if poller.as_mut().poll_writable(&mut cx).is_ready() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(ready.is_ok(), "sends resume as soon as the stall ends");
    }

    /// Two connections sharing the socket must both observe writability.
    #[tokio::test]
    async fn two_pollers_on_one_socket_both_become_writable() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery).unwrap());
        let mut first = seen.clone().create_io_poller();
        let mut second = seen.create_io_poller();
        let flag_a = Arc::new(Flag(AtomicBool::new(false)));
        let flag_b = Arc::new(Flag(AtomicBool::new(false)));
        let waker_a = Waker::from(flag_a.clone());
        let waker_b = Waker::from(flag_b.clone());
        let mut cx_a = Context::from_waker(&waker_a);
        let mut cx_b = Context::from_waker(&waker_b);
        let ready = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let first_ready = first.as_mut().poll_writable(&mut cx_a);
                let second_ready = second.as_mut().poll_writable(&mut cx_b);
                if first_ready.is_ready() && second_ready.is_ready() {
                    return (first_ready, second_ready);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both pollers saw the shared socket as writable");
        assert!(
            matches!(ready.0, Poll::Ready(Ok(()))) && matches!(ready.1, Poll::Ready(Ok(()))),
            "pollers ready with {ready:?}"
        );
    }

    /// Quinn's connection driver treats a poller error as fatal. After
    /// `retire`, a poller the connection has not yet replaced must stay
    /// pending so the next poll can take the rebind event.
    #[tokio::test]
    async fn a_retired_poller_does_not_fail_the_connection_driver() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery).unwrap());
        let mut poller = seen.clone().create_io_poller();
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        let ready = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if poller.as_mut().poll_writable(&mut cx).is_ready() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(ready.is_ok(), "socket became writable");
        seen.retire();
        match poller.as_mut().poll_writable(&mut cx) {
            Poll::Ready(Err(e)) => {
                panic!(
                    "retired poll_writable returned {e}: Quinn would stop this connection's sends"
                )
            }
            Poll::Ready(Ok(())) => {
                panic!(
                    "retired poll_writable reported writable: Quinn would spin in drive_transmit"
                )
            }
            Poll::Pending => {}
        }
        assert!(
            flag.0.load(Ordering::SeqCst),
            "retired poller must wake the driver so it can process the rebind"
        );
    }

    #[test]
    fn enobufs_is_transient_backpressure() {
        #[cfg(unix)]
        let error = io::Error::from_raw_os_error(libc::ENOBUFS);
        #[cfg(windows)]
        let error = io::Error::from_raw_os_error(10055);
        #[cfg(not(any(unix, windows)))]
        let error = io::Error::other("ENOBUFS");
        assert!(
            is_enobufs(&error),
            "ENOBUFS must be recognised as back-pressure"
        );
        assert!(
            !per_destination_error(&error),
            "ENOBUFS is socket back-pressure, not a per-destination refusal"
        );
    }

    /// Tokio clears cached UDP write readiness when `try_io` sees
    /// `WouldBlock`. The socket can still be writable, and an
    /// edge-triggered reactor then never fires again. That is the
    /// macOS 09:46:34 freeze: `try_send` stopped being called, no
    /// link-local warning was logged, `txbytes` froze, receives
    /// continued, and the socket was never rebound.
    #[tokio::test]
    async fn sends_continue_after_tokio_write_readiness_is_cleared() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        seen.wait_tokio_writable_for_test().await;
        assert!(
            seen.tokio_write_ready_for_test(),
            "precondition: Tokio has observed the socket as writable"
        );

        seen.clear_tokio_write_ready_for_test();
        assert!(
            !seen.tokio_write_ready_for_test(),
            "WouldBlock cleared Tokio's cached writable bit"
        );
        let hung = tokio::time::timeout(
            Duration::from_millis(200),
            seen.wait_tokio_writable_for_test(),
        )
        .await;
        assert!(
            hung.is_err(),
            "edge-triggered writability must not recover on its own: that is the wedge"
        );

        let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = receiver.local_addr().unwrap();
        seen.try_send(&transmit_to(dest, b"after-wedge"))
            .expect("send must not wait on Tokio's cleared writable bit");
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(Duration::from_secs(1), receiver.recv(&mut buf))
            .await
            .expect("receiver timed out: transmit stayed wedged")
            .expect("recv");
        assert_eq!(&buf[..n], b"after-wedge");
        assert!(!recovery.stalled());
        assert!(!recovery.due());

        let mut poller = seen.create_io_poller();
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(flag);
        let mut cx = Context::from_waker(&waker);
        assert!(
            poller.as_mut().poll_writable(&mut cx).is_ready(),
            "poll_writable must not wait for a writable edge that will never come"
        );
    }

    /// After `WouldBlock`, Quinn asks `poll_writable` to wait. Recovery
    /// must not depend on a reactor writable edge.
    #[tokio::test]
    async fn a_blocked_poller_retries_without_a_writable_edge() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery).unwrap());
        seen.note_send_blocked();
        let mut poller = seen.clone().create_io_poller();
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(flag.clone());
        let mut cx = Context::from_waker(&waker);
        assert!(
            poller.as_mut().poll_writable(&mut cx).is_pending(),
            "a blocked poller waits before probing again"
        );
        let ready = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if poller.as_mut().poll_writable(&mut cx).is_ready() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        assert!(
            ready.is_ok(),
            "blocked poller stayed pending: TX would freeze with no writable edge"
        );

        let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        seen.try_send(&transmit_to(receiver.local_addr().unwrap(), b"probe"))
            .expect("probe send after the retry");
        assert!(
            !seen.send_blocked(),
            "a successful send clears the blocked flag"
        );
    }

    /// The 4.0.19 freeze: receives continued, transmits stopped, and
    /// no send error asked for a rebind. Recovery has to notice that
    /// on its own.
    #[test]
    fn receiving_without_sending_asks_for_a_rebind() {
        let recovery = Recovery::new();
        assert!(!recovery.tx_stuck(), "an idle socket is not stuck");
        recovery.note_recv();
        assert!(!recovery.tx_stuck(), "one receive is not yet a stall");
        let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(50);
        while Instant::now() < until {
            recovery.note_recv();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            recovery.tx_stuck(),
            "receives with no successful send must ask for a rebind"
        );
        recovery.request();
        assert!(recovery.due(), "the stall asks for a rebind");
        assert!(
            !recovery.tx_stuck(),
            "the stall is reported once until a rebind or a send"
        );
    }

    #[test]
    fn a_successful_send_after_a_receive_is_not_a_stall() {
        let recovery = Recovery::new();
        recovery.note_recv();
        recovery.note_send_ok();
        let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(50);
        while Instant::now() < until {
            recovery.note_recv();
            recovery.note_send_ok();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !recovery.tx_stuck(),
            "a send after the receive means transmit is alive"
        );
        assert!(!recovery.due());
    }

    #[test]
    fn a_receive_that_has_gone_quiet_is_not_a_transmit_stall() {
        let recovery = Recovery::new();
        recovery.note_recv();
        std::thread::sleep(TX_STUCK_AFTER + Duration::from_millis(50));
        assert!(
            !recovery.tx_stuck(),
            "an idle socket after one receive must not rebind"
        );
        assert!(!recovery.due());
    }

    /// A healthy idle link sends a ping, hears the peer's ACK, and then
    /// goes quiet until the next heartbeat. The ACK is not ack-eliciting,
    /// so nothing is sent in reply. Three seconds later that ACK is still
    /// "recent" to a detector that only compares last send with last
    /// receive, and a 5 s heartbeat has not gone out yet. That is ordinary
    /// idle traffic, not the 4.0.19 freeze.
    #[test]
    fn an_ack_after_a_send_is_not_a_transmit_stall() {
        let recovery = Recovery::new();
        recovery.note_send_ok();
        let sent = Instant::now();
        std::thread::sleep(Duration::from_millis(10));
        recovery.note_recv();
        // Stay inside the window where the ACK is still recent and the
        // send is already older than TX_STUCK_AFTER.
        while sent.elapsed() < TX_STUCK_AFTER + Duration::from_millis(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            sent.elapsed() < TX_STUCK_AFTER + Duration::from_millis(40),
            "the ACK must still count as a recent receive"
        );
        assert!(
            !recovery.tx_stuck(),
            "one ACK after a send must not look like a wedged transmit side"
        );
        assert!(!recovery.due());
    }

    /// Receives that pause for longer than a burst gap are separate
    /// idle packets, not a wedged transmit side.
    #[test]
    fn receives_separated_by_an_idle_gap_are_not_a_stall() {
        let recovery = Recovery::new();
        recovery.note_send_ok();
        let until = Instant::now() + TX_STUCK_AFTER + RECV_BURST_GAP + Duration::from_millis(40);
        while Instant::now() < until {
            recovery.note_recv();
            std::thread::sleep(RECV_BURST_GAP + Duration::from_millis(20));
        }
        assert!(
            !recovery.tx_stuck(),
            "sparse receives after a send must not rebind"
        );
        assert!(!recovery.due());
    }

    /// Soak the idle pattern a Mac actually runs: send, hear an ACK,
    /// wait past the stall timeout, repeat. A healthy socket must
    /// never ask to be opened again. Then stop sending and keep
    /// receiving, which is the 4.0.19 freeze, and recovery must fire.
    #[test]
    fn idle_acks_never_rebind_and_a_later_freeze_still_does() {
        let recovery = Recovery::new();
        let soak_until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < soak_until {
            recovery.note_send_ok();
            std::thread::sleep(Duration::from_millis(10));
            recovery.note_recv();
            std::thread::sleep(TX_STUCK_AFTER + Duration::from_millis(30));
            assert!(!recovery.tx_stuck(), "idle ACK traffic asked for a rebind");
            assert!(!recovery.due());
        }

        let freeze_until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(50);
        while Instant::now() < freeze_until {
            recovery.note_recv();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            recovery.tx_stuck(),
            "receives that keep coming with no send must still rebind"
        );
        recovery.request();
        assert!(recovery.due());
    }

    /// A path refusal is answered by the kernel, so transmit is alive
    /// even if nothing reachable was sent to.
    #[tokio::test]
    async fn a_refused_path_send_does_not_look_like_a_transmit_stall() {
        let recovery = Recovery::new();
        let socket = reuse_socket("[::]:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let dest: SocketAddr = "[fe80::1]:9".parse().unwrap();
        let _ = seen.try_send(&transmit_to(dest, b"probe"));
        assert!(!recovery.stalled());
        assert!(!recovery.due());

        let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(50);
        while Instant::now() < until {
            recovery.note_recv();
            let _ = seen.try_send(&transmit_to(dest, b"probe"));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !recovery.tx_stuck(),
            "a path error the kernel answered must not rebind"
        );
        assert!(!recovery.due());
    }

    /// A link-local refusal drops that datagram and leaves the socket
    /// usable. The next send to a reachable peer still goes out.
    #[tokio::test]
    async fn a_refused_link_local_send_does_not_stop_the_next_peer() {
        let recovery = Recovery::new();
        let socket = reuse_socket("[::]:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let dest: SocketAddr = "[fe80::1]:9".parse().unwrap();
        let _ = seen.try_send(&transmit_to(dest, b"probe"));
        assert!(!recovery.stalled());

        let receiver = tokio::net::UdpSocket::bind("[::1]:0").await.unwrap();
        let other = receiver.local_addr().unwrap();
        seen.try_send(&transmit_to(other, b"still-sending"))
            .expect("sends to other peers continue");
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(Duration::from_secs(1), receiver.recv(&mut buf))
            .await
            .expect("the reachable peer received nothing")
            .expect("recv");
        assert_eq!(&buf[..n], b"still-sending");
        recovery.note_recv();
        assert!(
            !recovery.tx_stuck(),
            "a successful send after the probe is not a transmit stall"
        );
    }

    /// Two peers share the socket. A send to one must not wait for a
    /// send to the other: the handle is cloned and the mutex is not
    /// held across `sendmsg`.
    #[tokio::test]
    async fn concurrent_sends_to_two_peers_both_leave() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let first = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let second = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest_a = first.local_addr().unwrap();
        let dest_b = second.local_addr().unwrap();
        let send_a = {
            let seen = seen.clone();
            std::thread::spawn(move || {
                seen.try_send(&transmit_to(dest_a, b"peer-a"))
                    .expect("send to first peer");
            })
        };
        let send_b = {
            let seen = seen.clone();
            std::thread::spawn(move || {
                seen.try_send(&transmit_to(dest_b, b"peer-b"))
                    .expect("send to second peer");
            })
        };
        send_a.join().expect("first sender");
        send_b.join().expect("second sender");
        let mut buf = [0u8; 32];
        let n = tokio::time::timeout(Duration::from_secs(1), first.recv(&mut buf))
            .await
            .expect("first peer timed out")
            .expect("recv");
        assert_eq!(&buf[..n], b"peer-a");
        let n = tokio::time::timeout(Duration::from_secs(1), second.recv(&mut buf))
            .await
            .expect("second peer timed out")
            .expect("recv");
        assert_eq!(&buf[..n], b"peer-b");
        assert!(!recovery.stalled());
    }

    /// A send still in `sendmsg` when the socket is retired fails on
    /// the shut-down fd. That failure belongs to the old socket, not
    /// to recovery for the replacement.
    #[tokio::test]
    async fn a_send_that_fails_after_retire_does_not_stall_recovery() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let sender = {
            let seen = seen.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let dest: SocketAddr = "127.0.0.1:9".parse().unwrap();
                while !stop.load(Ordering::Relaxed) {
                    let _ = seen.try_send(&transmit_to(dest, b"in-flight"));
                }
            })
        };
        std::thread::sleep(Duration::from_millis(20));
        seen.retire();
        std::thread::sleep(Duration::from_millis(20));
        stop.store(true, Ordering::Relaxed);
        sender.join().expect("sender");
        assert!(
            !recovery.stalled(),
            "a retired socket's send failure stalled recovery"
        );
        assert!(!recovery.due());
    }

    /// A link-local source toward a routed peer is what made the relay
    /// see the Mac at `fe80::`. That source is dropped; a matching
    /// link-local pair is kept.
    #[test]
    fn a_link_local_source_is_not_used_toward_a_routed_peer() {
        let relay: SocketAddr = "[2404:1fc0:1104:3000::10]:1977".parse().unwrap();
        let link_local: IpAddr = "fe80::1".parse().unwrap();
        let global: IpAddr = "2404:1fc0:1104:3000:34a4:dbed:d98e:4964".parse().unwrap();
        assert_eq!(usable_src_ip(relay, Some(link_local)), None);
        assert_eq!(usable_src_ip(relay, Some(global)), Some(global));
        let lan: SocketAddr = "[fe80::2%4]:1977".parse().unwrap();
        assert_eq!(usable_src_ip(lan, Some(link_local)), Some(link_local));
        let mapped: SocketAddr = "[::ffff:203.33.246.10]:1977".parse().unwrap();
        let v4: IpAddr = "203.33.246.99".parse().unwrap();
        assert_eq!(usable_src_ip(mapped, Some(v4)), Some(v4));
        assert_eq!(usable_src_ip(mapped, Some(global)), None);
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let routed: SocketAddr = "203.33.246.93:1977".parse().unwrap();
        assert_eq!(usable_src_ip(routed, Some(loopback)), None);
    }

    /// A kernel send that has not returned is a stuck transmit side,
    /// even if nothing has been received.
    #[test]
    fn a_send_that_stays_in_the_kernel_asks_for_a_rebind() {
        let recovery = Recovery::new();
        let dest: SocketAddr = "203.0.113.9:1977".parse().unwrap();
        recovery.note_send_attempt(dest, None);
        recovery.note_send_in_kernel(dest, None);
        assert!(
            !recovery.send_stuck(),
            "a send that just started is not stuck"
        );
        std::thread::sleep(TX_STUCK_AFTER + Duration::from_millis(20));
        assert!(
            recovery.send_stuck(),
            "a send still in the kernel must rebind"
        );
        assert!(!recovery.send_stuck(), "the stuck send is reported once");
        let report = recovery.send_report();
        assert!(report.contains("attempts=1"), "{report}");
        assert!(report.contains("203.0.113.9:1977"), "{report}");
        recovery.note_send_finished();
        recovery.note_send_ok();
        assert!(!recovery.send_stuck());
    }

    /// `fe80::` with no interface cannot be routed. The datagram is
    /// dropped without calling the kernel, and the next peer still sends.
    #[tokio::test]
    async fn a_link_local_send_with_no_interface_does_not_enter_the_kernel() {
        let recovery = Recovery::new();
        let socket = reuse_socket("[::]:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let dest: SocketAddr = "[fe80::1]:9".parse().unwrap();
        let started = Instant::now();
        seen.try_send(&transmit_to(dest, b"probe"))
            .expect("an unscoped link-local send is dropped, not fatal");
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "an unscoped link-local send must not wait on the kernel"
        );
        assert!(!recovery.stalled());
        assert!(!recovery.due());
        let other: SocketAddr = "[::1]:9".parse().unwrap();
        seen.try_send(&transmit_to(other, b"still-sending"))
            .expect("sends to other peers continue");
    }

    /// An unscoped link-local drop must not hide a send that is still
    /// in the kernel. The stuck-send detector reads that in-flight mark.
    #[tokio::test]
    async fn a_skipped_link_local_send_does_not_clear_a_kernel_send() {
        let recovery = Recovery::new();
        let socket = reuse_socket("[::]:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        let stuck: SocketAddr = "203.0.113.9:1977".parse().unwrap();
        recovery.note_send_in_kernel(stuck, None);
        let dest: SocketAddr = "[fe80::1]:9".parse().unwrap();
        seen.try_send(&transmit_to(dest, b"probe"))
            .expect("an unscoped link-local send is dropped, not fatal");
        let report = recovery.send_report();
        assert!(
            report.contains("203.0.113.9:1977"),
            "skipped probe cleared the in-flight send: {report}"
        );
        recovery.note_send_finished();
    }

    /// `169.254/16` is link-local too: a failure there must not rebind.
    #[test]
    fn an_ipv4_link_local_failure_does_not_stall_the_socket() {
        let recovery = Recovery::new();
        let dest: SocketAddr = "169.254.24.27:1977".parse().unwrap();
        #[cfg(unix)]
        let host_down = io::Error::from_raw_os_error(libc::EHOSTDOWN);
        #[cfg(not(unix))]
        let host_down = io::Error::from(io::ErrorKind::HostUnreachable);
        assert!(
            !send_failure_recovers(dest, &host_down, &recovery),
            "169.254/16 must not rebind"
        );
        assert!(!recovery.stalled());
        assert!(!recovery.due());
    }

    /// The rebind log names how many sends were tried and refused, and
    /// which destinations those were.
    #[test]
    fn a_rebind_report_counts_sends_since_the_last_success() {
        let recovery = Recovery::new();
        let first: SocketAddr = "169.254.24.27:1977".parse().unwrap();
        let second: SocketAddr = "203.33.246.93:1977".parse().unwrap();
        let refused = io::Error::from_raw_os_error({
            #[cfg(unix)]
            {
                libc::EHOSTUNREACH
            }
            #[cfg(not(unix))]
            {
                10065
            }
        });
        let blocked = io::Error::from(io::ErrorKind::WouldBlock);
        recovery.note_send_attempt(first, None);
        recovery.note_send_refused(&refused);
        recovery.note_send_attempt(second, None);
        recovery.note_kernel_block(second, &blocked);
        let report = recovery.send_report();
        assert!(report.contains("attempts=2"), "{report}");
        assert!(report.contains("failed=1"), "{report}");
        assert!(report.contains("blocked=1"), "{report}");
        assert!(report.contains("wouldblock=1"), "{report}");
        assert!(report.contains("queue=0"), "{report}");
        assert!(report.contains("wait=0"), "{report}");
        assert!(report.contains("169.254.24.27:1977"), "{report}");
        assert!(report.contains("203.33.246.93:1977"), "{report}");
        assert!(report.contains("sndbuf="), "{report}");
        assert!(report.contains("nwrite="), "{report}");
        recovery.note_send_ok();
        let cleared = recovery.send_report();
        assert!(cleared.contains("attempts=0"), "{cleared}");
        assert!(cleared.contains("dests=none"), "{cleared}");
        assert!(cleared.contains("errno=none"), "{cleared}");
    }

    /// Soak 2: for about 90 s every send returned at once, `failed` was
    /// 0, and `blocked` matched `attempts`. That is the kernel saying
    /// `WouldBlock`, not the 100 ms wait. A routed peer in that state
    /// is a dead socket.
    #[test]
    fn sustained_wouldblock_to_a_routed_peer_asks_for_a_rebind() {
        let recovery = Recovery::new();
        let dest: SocketAddr = "203.33.246.93:1977".parse().unwrap();
        let blocked = io::Error::from(io::ErrorKind::WouldBlock);
        recovery.note_send_attempt(dest, None);
        recovery.note_kernel_block(dest, &blocked);
        assert!(
            !recovery.would_block_stuck(),
            "one WouldBlock is not yet a dead socket"
        );
        let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(40);
        while Instant::now() < until {
            recovery.note_send_attempt(dest, None);
            recovery.note_kernel_block(dest, &blocked);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            recovery.would_block_stuck(),
            "WouldBlock to a routed peer with no successful send must rebind"
        );
        recovery.request();
        assert!(recovery.due());
        assert!(
            !recovery.would_block_stuck(),
            "the stall is reported once until a rebind or a send"
        );
        let report = recovery.send_report();
        assert!(report.contains("failed=0"), "{report}");
        assert!(report.contains("wouldblock="), "{report}");
        assert!(!report.contains("wouldblock=0"), "{report}");
    }

    /// `fe80::/10` and `169.254/16` can refuse every send. That must
    /// not reopen the socket the relay is using.
    #[test]
    fn wouldblock_only_to_link_local_does_not_rebind() {
        for dest in ["169.254.24.27:1977", "[fe80::1]:1977"] {
            let recovery = Recovery::new();
            let dest: SocketAddr = dest.parse().unwrap();
            let blocked = io::Error::from(io::ErrorKind::WouldBlock);
            let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(40);
            while Instant::now() < until {
                recovery.note_send_attempt(dest, None);
                recovery.note_kernel_block(dest, &blocked);
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                !recovery.would_block_stuck(),
                "{dest} WouldBlock must not rebind"
            );
            assert!(!recovery.due());
        }
    }

    /// A full send-thread queue and a 100 ms wait both increment
    /// `blocked`. Neither is the kernel returning `WouldBlock`.
    #[test]
    fn a_full_send_queue_is_not_a_kernel_wouldblock_stall() {
        let recovery = Recovery::new();
        let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(40);
        while Instant::now() < until {
            recovery.note_send_queue_full();
            recovery.note_send_wait();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!recovery.would_block_stuck());
        let report = recovery.send_report();
        assert!(report.contains("wouldblock=0"), "{report}");
        assert!(!report.contains("queue=0"), "{report}");
        assert!(!report.contains("wait=0"), "{report}");
    }

    #[test]
    fn a_successful_send_clears_a_wouldblock_stall() {
        let recovery = Recovery::new();
        let dest: SocketAddr = "203.33.246.93:1977".parse().unwrap();
        let blocked = io::Error::from(io::ErrorKind::WouldBlock);
        let until = Instant::now() + TX_STUCK_AFTER + Duration::from_millis(40);
        while Instant::now() < until {
            recovery.note_kernel_block(dest, &blocked);
            recovery.note_send_ok();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            !recovery.would_block_stuck(),
            "a successful send means the socket is alive"
        );
    }

    #[test]
    fn one_wouldblock_that_then_goes_quiet_is_not_a_stall() {
        let recovery = Recovery::new();
        let dest: SocketAddr = "203.33.246.93:1977".parse().unwrap();
        recovery.note_kernel_block(dest, &io::Error::from(io::ErrorKind::WouldBlock));
        std::thread::sleep(TX_STUCK_AFTER + Duration::from_millis(40));
        assert!(
            !recovery.would_block_stuck(),
            "a WouldBlock that stopped must not rebind an idle socket"
        );
    }

    /// The rebind log has to show the send buffer, so a soak can tell
    /// a full buffer from a socket the kernel will not write.
    #[tokio::test]
    async fn a_rebind_report_reads_the_live_send_buffer() {
        let recovery = Recovery::new();
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        recovery.swap_live(&seen);
        let report = recovery.send_report();
        assert!(report.contains("sndbuf="), "{report}");
        assert!(!report.contains("sndbuf=none"), "{report}");
        assert!(report.contains("nwrite="), "{report}");
        assert!(!report.contains("nwrite=none"), "{report}");
    }

    /// A QUIC datagram plus quinn-udp's control message is well under
    /// 9216 bytes. The buffer is still raised to quinn-udp 0.6's Apple
    /// floor, because this tree vendors 0.5.16 and a content filter
    /// can hold data against send space.
    #[test]
    fn a_small_send_buffer_is_raised_before_quic_uses_the_socket() {
        let socket = reuse_socket("127.0.0.1:0".parse().unwrap());
        let sock = socket2::SockRef::from(&socket);
        sock.set_send_buffer_size(2048).expect("shrink the send buffer");
        let small = sock.send_buffer_size().expect("send buffer");
        ensure_send_buffer(&socket);
        let raised = sock.send_buffer_size().expect("raised send buffer");
        assert!(
            small >= MIN_SEND_BUFFER || raised > small,
            "send buffer stayed at {raised} after asking for {MIN_SEND_BUFFER} (was {small})"
        );
        assert!(
            1452 + QUINN_CMSG_LEN < 9216,
            "one QUIC datagram plus control data is not near a 9216-byte buffer"
        );
    }
}
