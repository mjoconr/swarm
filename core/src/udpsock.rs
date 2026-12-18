//! The QUIC UDP socket, with send errors left visible.
//!
//! Quinn's own Tokio wrapper calls `quinn_udp::UdpSocketState::send`,
//! which turns every `sendmsg` failure except `WouldBlock` into success.
//! A socket that can no longer transmit then looks healthy: receives
//! keep arriving, and nothing is sent. This wrapper calls `try_send`,
//! so a refused send is seen, and asks for the endpoint to be rebound
//! onto a fresh socket.

use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};

use quinn::udp::{RecvMeta, Transmit, UdpSocketState};
use quinn::{AsyncUdpSocket, UdpPoller};

/// How soon a failed rebind is tried again, and the longest that wait grows to.
const REBIND_FIRST: Duration = Duration::from_secs(2);
const REBIND_MOST: Duration = Duration::from_secs(30);
/// Wall-clock time this far ahead of the monotonic clock means the
/// machine slept. Display sleep does not move the two clocks apart.
const SLEPT_FOR: Duration = Duration::from_secs(5);

/// Shared by the socket and the task that rebinds it.
#[derive(Debug)]
pub struct Recovery {
    /// A send failed, the addresses changed, or the machine woke.
    want: AtomicBool,
    /// Sends are refused until the rebind (or the next attempt) .
    stalled: AtomicBool,
    /// When the next rebind may be tried. Milliseconds from `origin`.
    next_ms: AtomicU64,
    origin: Instant,
    /// Failed rebinds in a row, for the wait.
    failures: AtomicU32,
    last_wall: Mutex<SystemTime>,
    last_mono: Mutex<Instant>,
    stopped: AtomicBool,
}

impl Recovery {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            want: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            next_ms: AtomicU64::new(0),
            origin: Instant::now(),
            failures: AtomicU32::new(0),
            last_wall: Mutex::new(SystemTime::now()),
            last_mono: Mutex::new(Instant::now()),
            stopped: AtomicBool::new(false),
        })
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
        self.want.store(true, Ordering::Relaxed);
        self.stalled.store(true, Ordering::Relaxed);
    }

    /// The addresses changed, or the machine woke: rebind even if sends
    /// are still succeeding, since the socket may be bound to a path
    /// that has gone.
    pub fn request(&self) {
        self.want.store(true, Ordering::Relaxed);
    }

    pub fn stalled(&self) -> bool {
        self.stalled.load(Ordering::Relaxed)
    }

    /// Whether a rebind is due now. A request inside the wait stays
    /// pending until the wait is over, so a host with no network is
    /// not rebound in a tight loop.
    pub fn due(&self) -> bool {
        self.want.load(Ordering::Relaxed) && self.now_ms() >= self.next_ms.load(Ordering::Relaxed)
    }

    pub fn rebind_ok(&self) {
        self.want.store(false, Ordering::Relaxed);
        self.stalled.store(false, Ordering::Relaxed);
        self.failures.store(0, Ordering::Relaxed);
        self.next_ms.store(self.now_ms() + REBIND_FIRST.as_millis() as u64, Ordering::Relaxed);
    }

    pub fn rebind_failed(&self) {
        let n = self.failures.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        let wait = REBIND_FIRST.saturating_mul(1 << n.min(4)).min(REBIND_MOST);
        self.next_ms.store(self.now_ms() + wait.as_millis() as u64, Ordering::Relaxed);
        // Let sends be tried again after the wait. If they fail, the
        // socket is stalled again and the next attempt is later.
        self.stalled.store(false, Ordering::Relaxed);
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
}

/// A Tokio UDP socket whose sends report the system's error.
#[derive(Debug)]
pub struct SeenSocket {
    io: tokio::net::UdpSocket,
    state: UdpSocketState,
    recovery: Arc<Recovery>,
}

impl SeenSocket {
    pub fn new(socket: std::net::UdpSocket, recovery: Arc<Recovery>) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let state = UdpSocketState::new((&socket).into())?;
        let io = tokio::net::UdpSocket::from_std(socket)?;
        Ok(Self { io, state, recovery })
    }
}

impl AsyncUdpSocket for SeenSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(SendPoller { socket: self, waiting: None })
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        if self.recovery.stalled() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let sent = self.io.try_io(tokio::io::Interest::WRITABLE, || self.state.try_send((&self.io).into(), transmit));
        match sent {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(e),
            Err(e) => {
                #[cfg(target_os = "macos")]
                if retry_plain(&e) && send_plain(&self.io, transmit).is_ok() {
                    return Ok(());
                }
                self.recovery.note_send_failure();
                // WouldBlock keeps Quinn's driver alive. A hard error
                // would stop that connection's sends for good.
                let _ = e;
                Err(io::ErrorKind::WouldBlock.into())
            }
        }
    }

    fn poll_recv(&self, cx: &mut Context, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta]) -> Poll<io::Result<usize>> {
        loop {
            if self.io.poll_recv_ready(cx)?.is_pending() {
                return Poll::Pending;
            }
            if let Ok(res) = self.io.try_io(tokio::io::Interest::READABLE, || self.state.recv((&self.io).into(), bufs, meta)) {
                return Poll::Ready(Ok(res));
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.io.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.state.max_gso_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.state.gro_segments()
    }

    fn may_fragment(&self) -> bool {
        self.state.may_fragment()
    }
}

/// Writable when the socket is, and not while a rebind is pending.
struct SendPoller {
    socket: Arc<SeenSocket>,
    waiting: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl std::fmt::Debug for SendPoller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendPoller").finish()
    }
}

impl UdpPoller for SendPoller {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<io::Result<()>> {
        if self.socket.recovery.stalled() {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(200);
            match &mut self.waiting {
                Some(sleep) => sleep.as_mut().reset(deadline),
                None => self.waiting = Some(Box::pin(tokio::time::sleep_until(deadline))),
            }
            if self.waiting.as_mut().expect("just set").as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.waiting = None;
            if self.socket.recovery.stalled() {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
        }
        self.socket.io.poll_send_ready(cx)
    }
}

#[cfg(target_os = "macos")]
fn retry_plain(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(libc::EINVAL) | Some(libc::EADDRNOTAVAIL))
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
    if sent < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(target_os = "macos")]
fn mapped_if_needed(local: SocketAddr, dest: SocketAddr) -> SocketAddr {
    match (local, dest) {
        (SocketAddr::V6(_), SocketAddr::V4(v4)) => SocketAddr::from((v4.ip().to_ipv6_mapped(), v4.port())),
        _ => dest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebind_is_not_retried_until_the_wait_is_over() {
        let recovery = Recovery::new();
        recovery.note_send_failure();
        assert!(recovery.due(), "the first failure is tried at once");
        recovery.rebind_failed();
        recovery.request();
        assert!(!recovery.due(), "a failure waits before the next try");
        assert!(!recovery.stalled(), "sends may be tried again after a failed rebind, until they fail");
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
    fn clocks_that_move_together_are_not_a_wake() {
        let recovery = Recovery::new();
        assert!(!recovery.woke());
    }
}
