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

use std::future::Future;
use std::io::{self, IoSliceMut};
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// Consecutive per-destination failures to a non-link-local address
/// before the socket itself is treated as broken.
const DEST_FAILURES_BEFORE_REBIND: u32 = 8;
/// How long `SendPoller` waits while a rebind is pending.
const STALL_WAIT: Duration = Duration::from_millis(200);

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
    /// Consecutive per-destination send failures to a routed address.
    dest_failures: u32,
    /// Last millisecond a per-destination or link-local send failure was logged.
    last_dest_log_ms: u64,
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
                dest_failures: 0,
                last_dest_log_ms: 0,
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

    /// A send succeeded: the socket is still reaching someone.
    fn note_send_ok(&self) {
        self.flags().dest_failures = 0;
    }

    /// A per-destination failure to a routed address. True once enough
    /// of them have happened in a row that the socket itself is suspect.
    fn note_dest_failure(&self) -> bool {
        let mut flags = self.flags();
        flags.dest_failures = flags.dest_failures.saturating_add(1);
        flags.dest_failures >= DEST_FAILURES_BEFORE_REBIND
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
    ///
    /// A stall always implies a pending rebind: if those ever drifted
    /// apart, transmits would stay refused with nothing asking for a
    /// new socket.
    pub fn due(&self) -> bool {
        let mut flags = self.flags();
        if flags.stalled {
            flags.want = true;
        }
        flags.want && self.now_ms() >= flags.next_ms
    }

    pub fn rebind_ok(&self) {
        let mut flags = self.flags();
        flags.want = false;
        flags.stalled = false;
        flags.failures = 0;
        flags.dest_failures = 0;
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

/// A Tokio UDP socket whose sends report the system's error.
pub struct SeenSocket {
    io: Mutex<Option<tokio::net::UdpSocket>>,
    state: UdpSocketState,
    recovery: Arc<Recovery>,
    local: SocketAddr,
    retired: AtomicBool,
    recv_waker: Mutex<Option<Waker>>,
    /// Fan-out for write readiness. Tokio's `poll_send_ready` keeps only
    /// the most recent writer waker, and every QUIC connection shares
    /// this socket, so each `SendPoller` waits here instead. One watcher
    /// task is the only caller of `poll_send_ready`.
    write_ready: Arc<Notify>,
    /// Signalled when a send finds the socket no longer writable, so the
    /// watcher can wait for the next writable edge without spinning.
    writes_blocked: Arc<Notify>,
    watch_started: AtomicBool,
}

impl std::fmt::Debug for SeenSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeenSocket")
            .field("local", &self.local)
            .field("retired", &self.retired.load(Ordering::Relaxed))
            .finish()
    }
}

impl SeenSocket {
    pub fn new(socket: std::net::UdpSocket, recovery: Arc<Recovery>) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let local = socket.local_addr()?;
        let state = UdpSocketState::new((&socket).into())?;
        let io = tokio::net::UdpSocket::from_std(socket)?;
        Ok(Self {
            io: Mutex::new(Some(io)),
            state,
            recovery,
            local,
            retired: AtomicBool::new(false),
            recv_waker: Mutex::new(None),
            write_ready: Arc::new(Notify::new()),
            writes_blocked: Arc::new(Notify::new()),
            watch_started: AtomicBool::new(false),
        })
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
        if let Some(waker) = self
            .recv_waker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            waker.wake();
        }
        self.write_ready.notify_waiters();
        self.writes_blocked.notify_waiters();
        // Close the fd now so the kernel delivers `*:port` packets to
        // the replacement, even before Quinn drops `prev_socket`.
        let _ = self.io.lock().unwrap_or_else(|e| e.into_inner()).take();
        tracing::warn!(local = %self.local, "retired the previous QUIC socket");
    }

    fn retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    fn retired_error() -> io::Error {
        io::Error::new(io::ErrorKind::NotConnected, "QUIC socket retired")
    }

    fn ensure_write_watch(self: &Arc<Self>) {
        if self.watch_started.swap(true, Ordering::AcqRel) {
            return;
        }
        if tokio::runtime::Handle::try_current().is_err() {
            self.watch_started.store(false, Ordering::Release);
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(write_watch(weak));
    }

    /// Whether Tokio currently considers the socket writable. Does not
    /// register a waker: waiters use `write_ready` instead.
    fn writable_now(&self) -> bool {
        if self.retired() {
            return false;
        }
        let io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        match io.as_ref() {
            Some(sock) => sock
                .try_io(tokio::io::Interest::WRITABLE, || Ok(()))
                .is_ok(),
            None => false,
        }
    }

    fn poll_write_ready(&self, cx: &mut Context) -> Poll<io::Result<()>> {
        if self.retired() {
            return Poll::Ready(Err(Self::retired_error()));
        }
        let io = self.io.lock().unwrap_or_else(|e| e.into_inner());
        match io.as_ref() {
            Some(io) => io.poll_send_ready(cx),
            None => Poll::Ready(Err(Self::retired_error())),
        }
    }

    fn note_writes_blocked(&self) {
        self.writes_blocked.notify_waiters();
    }
}

/// The only task that waits on Tokio's single writer slot. When the
/// socket becomes writable it wakes every `SendPoller`.
async fn write_watch(weak: Weak<SeenSocket>) {
    loop {
        let Some(sock) = weak.upgrade() else { return };
        if sock.retired() {
            sock.write_ready.notify_waiters();
            return;
        }
        let ready = std::future::poll_fn(|cx| sock.poll_write_ready(cx)).await;
        if sock.retired() {
            sock.write_ready.notify_waiters();
            return;
        }
        if let Err(error) = ready {
            // A transient readiness error must not kill the only writer
            // watcher: every `SendPoller` waits on `write_ready`, and
            // receives would keep working while transmits stopped.
            tracing::warn!(%error, "QUIC socket write watcher hit an error; waiting again");
            sock.write_ready.notify_waiters();
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        }
        sock.write_ready.notify_waiters();
        // Stay parked while the socket remains writable. A later
        // `WouldBlock` from `try_send` wakes this wait.
        loop {
            if sock.retired() {
                sock.write_ready.notify_waiters();
                return;
            }
            if !sock.writable_now() {
                break;
            }
            let blocked = sock.writes_blocked.clone().notified_owned();
            if !sock.writable_now() || sock.retired() {
                break;
            }
            blocked.await;
        }
    }
}

/// Whether a failed send should stall the socket and ask for a rebind.
/// Link-local IPv6 (`fe80::/10`) and a single per-destination error
/// (`EHOSTUNREACH`, a filter's `EPERM`, and the rest) must not: one
/// unreachable or filtered peer would otherwise stop every other send.
fn send_failure_recovers(dest: SocketAddr, error: &io::Error, recovery: &Recovery) -> bool {
    if ipv6_link_local(dest) {
        // Warn so `SWARM_LOG` records Little Snitch / CFIL refusals to
        // `fe80::` peers. Debug never left the process.
        if recovery.should_log_dest_failure() {
            tracing::warn!(%dest, error = %error, "QUIC send to a link-local address failed");
        }
        return false;
    }
    if per_destination_error(error) {
        if recovery.note_dest_failure() {
            tracing::warn!(%dest, error = %error, "repeated QUIC sends failed; rebinding the socket");
            return true;
        }
        if recovery.should_log_dest_failure() {
            tracing::warn!(%dest, error = %error, "QUIC send to one destination failed");
        }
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

impl AsyncUdpSocket for SeenSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.ensure_write_watch();
        Box::pin(SendPoller {
            socket: self,
            waiting: None,
            write_wait: None,
        })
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
            sock.try_io(tokio::io::Interest::WRITABLE, || {
                self.state.try_send(sock.into(), transmit)
            })
        };
        match sent {
            Ok(()) => {
                self.recovery.note_send_ok();
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.note_writes_blocked();
                Err(e)
            }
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
                    Some(sock) => sock.try_io(tokio::io::Interest::READABLE, || {
                        self.state.recv(sock.into(), bufs, meta)
                    }),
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
/// Each poller waits on `Notify`, so concurrent connections cannot
/// steal one another's writability wakeup.
struct SendPoller {
    socket: Arc<SeenSocket>,
    waiting: Option<Pin<Box<tokio::time::Sleep>>>,
    write_wait: Option<Pin<Box<OwnedNotified>>>,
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
        if !self.socket.recovery.stalled() {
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
            if self.socket.recovery.stalled() {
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
            self.write_wait = Some(Box::pin(self.socket.write_ready.clone().notified_owned()));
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
        // Register before checking readiness so a wakeup between the
        // check and the wait cannot be lost.
        if self.write_wait.is_none() {
            self.write_wait = Some(Box::pin(self.socket.write_ready.clone().notified_owned()));
        }
        let notified = self
            .write_wait
            .as_mut()
            .expect("just set")
            .as_mut()
            .poll(cx);
        if self.socket.retired() {
            return self.pending_until_rebind(cx);
        }
        if self.socket.writable_now() {
            self.write_wait = None;
            return Poll::Ready(Ok(()));
        }
        match notified {
            Poll::Ready(()) => {
                self.write_wait = None;
                if self.socket.writable_now() {
                    Poll::Ready(Ok(()))
                } else {
                    // The watcher woke us, but the socket is not writable
                    // yet. Ask to be polled again so we re-register.
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(target_os = "macos")]
fn retry_plain(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EINVAL) | Some(libc::EADDRNOTAVAIL)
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
    fn due_asks_for_a_rebind_if_sends_are_stalled() {
        let recovery = Recovery::new();
        recovery.note_send_failure();
        recovery.rebind_ok();
        {
            let mut flags = recovery.flags();
            flags.stalled = true;
            flags.want = false;
            flags.next_ms = 0;
        }
        assert!(
            recovery.due(),
            "a stall without a pending rebind must still reopen the socket"
        );
        assert!(recovery.snapshot().0, "due() restores the pending rebind");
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
    /// Tokio's `poll_send_ready` would keep only the later waker.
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
}
