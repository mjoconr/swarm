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
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant, SystemTime};

use quinn::udp::{RecvMeta, Transmit, UdpSocketState};
use quinn::{AsyncUdpSocket, UdpPoller};

/// How soon a failed rebind is tried again, and the longest that wait grows to.
const REBIND_FIRST: Duration = Duration::from_secs(2);
const REBIND_MOST: Duration = Duration::from_secs(30);
/// Wall-clock time this far ahead of the monotonic clock means the
/// machine slept. Display sleep does not move the two clocks apart.
const SLEPT_FOR: Duration = Duration::from_secs(5);
/// Consecutive per-destination failures to a non-link-local address
/// before the socket itself is treated as broken.
const DEST_FAILURES_BEFORE_REBIND: u32 = 8;
/// How long `SendPoller` waits while a rebind is pending.
const STALL_WAIT: Duration = Duration::from_millis(200);

/// Shared by the socket and the task that rebinds it.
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
    /// Consecutive per-destination send failures to a routed address.
    dest_failures: AtomicU32,
    last_wall: Mutex<SystemTime>,
    last_mono: Mutex<Instant>,
    stopped: AtomicBool,
    /// The socket Quinn is meant to be using. Held weakly so the
    /// endpoint can drop it.
    live: Mutex<Weak<SeenSocket>>,
}

impl std::fmt::Debug for Recovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Recovery").field("want", &self.want.load(Ordering::Relaxed)).field("stalled", &self.stalled.load(Ordering::Relaxed)).field("stopped", &self.stopped.load(Ordering::Relaxed)).finish_non_exhaustive()
    }
}

impl Recovery {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            want: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            next_ms: AtomicU64::new(0),
            origin: Instant::now(),
            failures: AtomicU32::new(0),
            dest_failures: AtomicU32::new(0),
            last_wall: Mutex::new(SystemTime::now()),
            last_mono: Mutex::new(Instant::now()),
            stopped: AtomicBool::new(false),
            live: Mutex::new(Weak::new()),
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

    /// A send succeeded: the socket is still reaching someone.
    fn note_send_ok(&self) {
        self.dest_failures.store(0, Ordering::Relaxed);
    }

    /// A per-destination failure to a routed address. True once enough
    /// of them have happened in a row that the socket itself is suspect.
    fn note_dest_failure(&self) -> bool {
        self.dest_failures.fetch_add(1, Ordering::Relaxed).saturating_add(1) >= DEST_FAILURES_BEFORE_REBIND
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
        self.dest_failures.store(0, Ordering::Relaxed);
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

    /// Remember `socket` as the live one and return the previous live
    /// socket, if it is still around.
    pub fn swap_live(&self, socket: &Arc<SeenSocket>) -> Option<Arc<SeenSocket>> {
        let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let previous = live.upgrade();
        *live = Arc::downgrade(socket);
        previous.filter(|old| !Arc::ptr_eq(old, socket))
    }
}

/// A Tokio UDP socket whose sends report the system's error.
pub struct SeenSocket {
    io: Mutex<Option<tokio::net::UdpSocket>>,
    state: UdpSocketState,
    recovery: Arc<Recovery>,
    local: SocketAddr,
    retired: AtomicBool,
    recv_waker: Mutex<Option<Waker>>,
}

impl std::fmt::Debug for SeenSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeenSocket").field("local", &self.local).field("retired", &self.retired.load(Ordering::Relaxed)).finish()
    }
}

impl SeenSocket {
    pub fn new(socket: std::net::UdpSocket, recovery: Arc<Recovery>) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let local = socket.local_addr()?;
        let state = UdpSocketState::new((&socket).into())?;
        let io = tokio::net::UdpSocket::from_std(socket)?;
        Ok(Self { io: Mutex::new(Some(io)), state, recovery, local, retired: AtomicBool::new(false), recv_waker: Mutex::new(None) })
    }

    /// Stop using this socket. Quinn 0.11.11 drops `prev_socket` when
    /// that socket's `poll_recv` returns an `io::Error`, so retiring
    /// after `rebind_abstract` lets the driver close the old fd. Doing
    /// this while the socket is still the endpoint's current one would
    /// kill the endpoint: only `prev_socket` errors are ignored.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        // Wake first, then close: `poll_recv` stores the waker and then
        // locks `io`, so taking those locks the other way round could
        // deadlock.
        if let Some(waker) = self.recv_waker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            waker.wake();
        }
        // Close the fd now so the kernel delivers `*:port` packets to
        // the replacement, even before Quinn drops `prev_socket`.
        let _ = self.io.lock().unwrap_or_else(|e| e.into_inner()).take();
        tracing::debug!(local = %self.local, "retired the previous QUIC socket");
    }

    fn retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    fn retired_error() -> io::Error {
        io::Error::new(io::ErrorKind::NotConnected, "QUIC socket retired")
    }

    fn poll_send_ready(&self, cx: &mut Context) -> Poll<io::Result<()>> {
        if self.retired() {
            return Poll::Ready(Err(Self::retired_error()));
        }
        let io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        match io.as_ref() {
            Some(io) => io.poll_send_ready(cx),
            None => Poll::Ready(Err(Self::retired_error())),
        }
    }
}

/// Whether a failed send should stall the socket and ask for a rebind.
/// Link-local IPv6 (`fe80::/10`) and a single per-destination error
/// (`EHOSTUNREACH`, a filter's `EPERM`, and the rest) must not: one
/// unreachable or filtered peer would otherwise stop every other send.
fn send_failure_recovers(dest: SocketAddr, error: &io::Error, recovery: &Recovery) -> bool {
    if ipv6_link_local(dest) {
        tracing::debug!(%dest, error = %error, "QUIC send to a link-local address failed");
        return false;
    }
    if per_destination_error(error) {
        if recovery.note_dest_failure() {
            tracing::warn!(%dest, error = %error, "repeated QUIC sends failed; rebinding the socket");
            return true;
        }
        tracing::debug!(%dest, error = %error, "QUIC send to one destination failed");
        return false;
    }
    tracing::warn!(%dest, error = %error, "QUIC socket send failed; rebinding");
    true
}

fn ipv6_link_local(dest: SocketAddr) -> bool {
    match dest {
        SocketAddr::V6(v6) => v6.ip().is_unicast_link_local(),
        SocketAddr::V4(_) => false,
    }
}

fn per_destination_error(error: &io::Error) -> bool {
    if matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::AddrNotAvailable | io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable) {
        return true;
    }
    match error.raw_os_error() {
        Some(code) => dest_errno(code),
        None => false,
    }
}

#[cfg(unix)]
fn dest_errno(code: i32) -> bool {
    matches!(code, libc::EHOSTUNREACH | libc::ENETUNREACH | libc::EACCES | libc::EPERM | libc::EADDRNOTAVAIL | libc::EHOSTDOWN)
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

impl AsyncUdpSocket for SeenSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        Box::pin(SendPoller { socket: self, waiting: None })
    }

    fn try_send(&self, transmit: &Transmit) -> io::Result<()> {
        if self.retired() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if self.recovery.stalled() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let sent = {
            let io = self.io.lock().unwrap_or_else(|e| e.into_inner());
            let Some(sock) = io.as_ref() else {
                return Err(io::ErrorKind::WouldBlock.into());
            };
            sock.try_io(tokio::io::Interest::WRITABLE, || self.state.try_send(sock.into(), transmit))
        };
        match sent {
            Ok(()) => {
                self.recovery.note_send_ok();
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Err(e),
            Err(e) => {
                #[cfg(target_os = "macos")]
                if retry_plain(&e) {
                    let plain = {
                        let io = self.io.lock().unwrap_or_else(|e| e.into_inner());
                        io.as_ref().map(|sock| send_plain(sock, transmit))
                    };
                    if matches!(plain, Some(Ok(()))) {
                        self.recovery.note_send_ok();
                        return Ok(());
                    }
                }
                if send_failure_recovers(transmit.destination, &e, &self.recovery) {
                    self.recovery.note_send_failure();
                    // WouldBlock keeps Quinn's driver alive. A hard error
                    // would stop that connection's sends for good.
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                // Drop this datagram. QUIC will retransmit; other peers
                // keep sending on the same socket.
                Ok(())
            }
        }
    }

    fn poll_recv(&self, cx: &mut Context, bufs: &mut [IoSliceMut<'_>], meta: &mut [RecvMeta]) -> Poll<io::Result<usize>> {
        loop {
            if self.retired() {
                return Poll::Ready(Err(Self::retired_error()));
            }
            *self.recv_waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(cx.waker().clone());
            if self.retired() {
                return Poll::Ready(Err(Self::retired_error()));
            }
            let ready = {
                let io = self.io.lock().unwrap_or_else(|e| e.into_inner());
                match io.as_ref() {
                    Some(sock) => sock.poll_recv_ready(cx),
                    None => return Poll::Ready(Err(Self::retired_error())),
                }
            };
            match ready {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
            let recvd = {
                let io = self.io.lock().unwrap_or_else(|e| e.into_inner());
                match io.as_ref() {
                    Some(sock) => sock.try_io(tokio::io::Interest::READABLE, || self.state.recv(sock.into(), bufs, meta)),
                    None => return Poll::Ready(Err(Self::retired_error())),
                }
            };
            if let Ok(res) = recvd {
                return Poll::Ready(Ok(res));
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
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
        if self.socket.retired() {
            self.waiting = None;
            return Poll::Ready(Err(SeenSocket::retired_error()));
        }
        if !self.socket.recovery.stalled() {
            self.waiting = None;
        } else {
            // Keep the deadline from the first stalled poll. Resetting it
            // on every poll would mean a driver polled faster than 200 ms
            // never finishes the wait, and `drive_transmit` stays blocked.
            if self.waiting.is_none() {
                self.waiting = Some(Box::pin(tokio::time::sleep(STALL_WAIT)));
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
        self.socket.poll_send_ready(cx)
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

    fn reuse_socket(addr: SocketAddr) -> std::net::UdpSocket {
        crate::transport::dual_stack_socket(addr, true).expect("bind")
    }

    fn transmit_to(dest: SocketAddr, contents: &[u8]) -> Transmit<'_> {
        Transmit { destination: dest, ecn: None, contents, segment_size: None, src_ip: None }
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
            Poll::Ready(Err(e)) => assert_eq!(e.kind(), io::ErrorKind::NotConnected, "retired poll_recv must error so Quinn drops prev_socket"),
            other => panic!("retired socket poll_recv was {other:?}"),
        }

        let sender = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        sender.send_to(b"after-rebind", SocketAddr::from(([127, 0, 0, 1], port))).await.unwrap();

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

        assert!(!send_failure_recovers(link_local, &host_unreach, &recovery), "fe80:: must not rebind");
        assert!(!recovery.stalled());
        assert!(!recovery.due());

        assert!(!send_failure_recovers(routed, &filtered, &recovery), "one filtered destination must not rebind");
        assert!(!recovery.stalled());
        assert!(!recovery.due());

        assert!(!send_failure_recovers(routed, &host_unreach, &recovery));
        assert!(!recovery.stalled());
    }

    #[test]
    fn a_socket_level_send_failure_still_asks_for_recovery() {
        let recovery = Recovery::new();
        let routed: SocketAddr = "203.0.113.9:1977".parse().unwrap();
        #[cfg(unix)]
        let bad_fd = io::Error::from_raw_os_error(libc::EBADF);
        #[cfg(not(unix))]
        let bad_fd = io::Error::from(io::ErrorKind::BrokenPipe);
        assert!(send_failure_recovers(routed, &bad_fd, &recovery), "a dead socket still rebinds");
        recovery.note_send_failure();
        assert!(recovery.stalled());
        assert!(recovery.due());
    }

    #[tokio::test]
    async fn try_send_to_link_local_does_not_stall_when_the_system_refuses() {
        let recovery = Recovery::new();
        let socket = reuse_socket("[::]:0".parse().unwrap());
        let seen = Arc::new(SeenSocket::new(socket, recovery.clone()).unwrap());
        // Quinn polls writable before `try_send`. A fresh Tokio socket
        // reports `WouldBlock` until that first readiness check.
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
        assert!(!recovery.stalled(), "a link-local send failure stalled the socket");
        assert!(!recovery.due(), "a link-local send failure asked for a rebind");

        let other: SocketAddr = "[::1]:9".parse().unwrap();
        seen.try_send(&transmit_to(other, b"still-sending")).expect("sends to other peers continue");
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
        assert!(waited >= Duration::from_millis(180), "wait ended too soon: {waited:?}");
        assert!(waited < Duration::from_millis(600), "wait ran long: {waited:?}");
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
}
