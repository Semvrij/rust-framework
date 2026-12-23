use std::io;
use std::net::SocketAddr;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::body::Body;
use axum::serve::Listener;
use futures_util::FutureExt as _;
use hyper::Request;
use hyper::body::{Body as _, Bytes, Frame, Incoming, SizeHint};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{Instant, Sleep};
use tower::{Service as _, ServiceExt};

use crate::http::request::BodyTimedOut;

/// A listener that accepts a connection only while fewer than its limit are open.
///
/// Connections past the limit wait in the operating system's accept queue, where they cost the
/// process no memory, until an open connection closes.
pub(super) struct LimitedListener {
    listener: TcpListener,
    open: Option<Arc<Semaphore>>,
}

impl LimitedListener {
    /// Accept at most `max` connections at once, or any number when `max` is `0`.
    pub(super) fn new(listener: TcpListener, max: usize) -> Self {
        Self {
            listener,
            open: (max > 0).then(|| Arc::new(Semaphore::new(max.min(Semaphore::MAX_PERMITS)))),
        }
    }
}

impl Listener for LimitedListener {
    type Io = Connection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Connection, SocketAddr) {
        // The semaphore is never closed, so acquiring only waits...
        let permit = match &self.open {
            Some(open) => Arc::clone(open).acquire_owned().await.ok(),
            None => None,
        };
        let (stream, address) = Listener::accept(&mut self.listener).await;
        // Send each response chunk as soon as it's written, rather than wait to fill a packet...
        let _ = stream.set_nodelay(true);

        (
            Connection {
                stream,
                _permit: permit,
            },
            address,
        )
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
}

/// The descriptor of the first socket a supervisor hands over, by systemd's convention.
#[cfg(unix)]
const LISTEN_FDS_START: std::os::fd::RawFd = 3;

/// The listening socket a supervisor handed to this process, by the convention of systemd's socket
/// activation: `LISTEN_FDS` is `1`, `LISTEN_PID` is this process's id, and the socket is file
/// descriptor `3`. A supervisor that keeps the socket open can start a new server beside the old
/// one, and stop the old one once the new one accepts, so no connection is refused in between.
/// `None` when nothing was handed over, or when the variables name another process, such as the
/// one that started this process.
#[cfg_attr(not(unix), allow(clippy::unnecessary_wraps))]
pub(super) fn inherited_listener() -> io::Result<Option<TcpListener>> {
    #[cfg(unix)]
    {
        let count = std::env::var("LISTEN_FDS").ok();
        let pid = std::env::var("LISTEN_PID").ok();
        if handed_over(count.as_deref(), pid.as_deref(), std::process::id())? {
            // SAFETY: the supervisor opened descriptor 3 for this process, and nothing else here owns it...
            return unsafe { take(LISTEN_FDS_START) }.map(Some);
        }
    }

    Ok(None)
}

/// Whether `LISTEN_FDS` and `LISTEN_PID` hand one socket to the process `own`. More than one is an
/// error, since the server listens on one address.
#[cfg(unix)]
fn handed_over(count: Option<&str>, pid: Option<&str>, own: u32) -> io::Result<bool> {
    if pid.and_then(|pid| pid.trim().parse::<u32>().ok()) != Some(own) {
        return Ok(false);
    }

    match count.map(str::trim) {
        None | Some("0") => Ok(false),
        Some("1") => Ok(true),
        Some(count) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("`LISTEN_FDS` is `{count}`, but the server can take over exactly one socket"),
        )),
    }
}

/// The listening socket at `fd`, ready for Tokio, as a copy that closes on exec: the commands the
/// application starts don't keep the port open.
///
/// # Safety
///
/// `fd` must be an open descriptor that nothing else in this process owns.
#[cfg(unix)]
unsafe fn take(fd: std::os::fd::RawFd) -> io::Result<TcpListener> {
    use std::os::fd::{FromRawFd as _, OwnedFd};

    // SAFETY: the caller hands over an open descriptor that nothing else owns...
    let handed = unsafe { OwnedFd::from_raw_fd(fd) };
    let listener = std::net::TcpListener::from(handed.try_clone()?);
    drop(handed);
    listener.local_addr().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("file descriptor {fd} from `LISTEN_FDS` isn't a listening TCP socket: {error}"),
        )
    })?;
    listener.set_nonblocking(true)?;

    TcpListener::from_std(listener)
}

pub(super) async fn serve(
    mut listener: LimitedListener,
    router: axum::Router,
    idle: Option<Duration>,
    body_timeout: Option<Duration>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let mut make = router.into_make_service_with_connect_info::<SocketAddr>();
    // Only HTTP/1: hyper-util's auto builder reads a connection's first bytes with no time limit...
    let mut builder = http1::Builder::new();
    // A huge value would overflow the deadline arithmetic and panic every connection...
    const LONGEST: Duration = Duration::from_secs(365 * 24 * 60 * 60);
    if let Some(idle) = idle {
        builder.timer(TokioTimer::new()).header_read_timeout(idle.min(LONGEST));
    } else {
        builder.header_read_timeout(None);
    }
    let body_timeout = body_timeout.map(|timeout| timeout.min(LONGEST));

    let (signal_tx, signal_rx) = watch::channel(());
    tokio::spawn(async move {
        shutdown.await;
        drop(signal_rx);
    });
    let (close_tx, close_rx) = watch::channel(());

    loop {
        let (io, address) = tokio::select! {
            connection = listener.accept() => connection,
            () = signal_tx.closed() => break,
        };

        ServiceExt::<SocketAddr>::ready(&mut make)
            .await
            .unwrap_or_else(|never| match never {});
        let service = make
            .call(address)
            .await
            .unwrap_or_else(|never| match never {})
            .map_request(move |request: Request<Incoming>| {
                request.map(|body| match body_timeout {
                    Some(timeout) if !body.is_end_stream() => Body::new(TimedBody::new(body, timeout)),
                    _ => Body::new(body),
                })
            });
        let service = TowerToHyperService::new(service);
        let builder = builder.clone();
        let signal_tx = signal_tx.clone();
        let close_rx = close_rx.clone();

        tokio::spawn(async move {
            let mut connection = pin!(builder.serve_connection(TokioIo::new(io), service).with_upgrades());
            let mut signal_closed = pin!(signal_tx.closed().fuse());

            loop {
                tokio::select! {
                    _ = connection.as_mut() => break,
                    () = &mut signal_closed => connection.as_mut().graceful_shutdown(),
                }
            }

            drop(close_rx);
        });
    }

    drop(close_rx);
    drop(listener);
    close_tx.closed().await;
    Ok(())
}

struct TimedBody {
    body: Option<Incoming>,
    timeout: Duration,
    sleep: Option<Pin<Box<Sleep>>>,
    waiting_since: Option<Instant>,
    waited: Duration,
    received: usize,
}

impl TimedBody {
    const PROGRESS: usize = 16 * 1024;

    const fn new(body: Incoming, timeout: Duration) -> Self {
        Self {
            body: Some(body),
            timeout,
            sleep: None,
            waiting_since: None,
            waited: Duration::ZERO,
            received: 0,
        }
    }
}

impl hyper::body::Body for TimedBody {
    type Data = Bytes;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = &mut *self;
        let Some(body) = &mut this.body else {
            return Poll::Ready(None);
        };

        if let Poll::Ready(frame) = Pin::new(body).poll_frame(cx) {
            if let Some(since) = this.waiting_since.take() {
                this.waited += since.elapsed();
            }
            if let Some(Ok(frame)) = &frame {
                this.received += frame.data_ref().map_or(0, Bytes::len);
                if this.received >= Self::PROGRESS {
                    this.received -= Self::PROGRESS;
                    this.waited = Duration::ZERO;
                }
            }
            if frame.is_none() {
                this.body = None;
                this.sleep = None;
            }
            return Poll::Ready(frame.map(|frame| frame.map_err(Into::into)));
        }

        if this.waiting_since.is_none() {
            let now = Instant::now();
            let deadline = now + this.timeout.saturating_sub(this.waited);
            match &mut this.sleep {
                Some(sleep) => sleep.as_mut().reset(deadline),
                None => this.sleep = Some(Box::pin(tokio::time::sleep_until(deadline))),
            }
            this.waiting_since = Some(now);
        }

        ready!(this.sleep.as_mut().expect("sleep armed above").as_mut().poll(cx));
        this.body = None;
        this.sleep = None;
        this.waiting_since = None;
        Poll::Ready(Some(Err(BodyTimedOut.into())))
    }

    fn is_end_stream(&self) -> bool {
        self.body.as_ref().is_none_or(hyper::body::Body::is_end_stream)
    }

    fn size_hint(&self) -> SizeHint {
        self.body
            .as_ref()
            .map_or_else(SizeHint::default, hyper::body::Body::size_hint)
    }
}

/// An accepted connection, which frees its place under the limit when hyper drops it, including
/// after an upgrade or a streamed response.
pub(super) struct Connection {
    stream: TcpStream,
    _permit: Option<OwnedSemaphorePermit>,
}

impl AsyncRead for Connection {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for Connection {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn accepted_connections_have_nodelay_set() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut listener = LimitedListener::new(listener, 0);

        let _client = TcpStream::connect(address).await.unwrap();
        let (connection, _) = Listener::accept(&mut listener).await;

        assert!(connection.stream.nodelay().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn only_one_socket_handed_to_this_process_is_taken_over() {
        assert!(!handed_over(None, None, 7).unwrap());
        assert!(!handed_over(Some("1"), None, 7).unwrap(), "without LISTEN_PID");
        assert!(
            !handed_over(Some("1"), Some("8"), 7).unwrap(),
            "for the process that started this one"
        );
        assert!(!handed_over(None, Some("7"), 7).unwrap());
        assert!(!handed_over(Some("0"), Some("7"), 7).unwrap());
        assert!(handed_over(Some("1"), Some("7"), 7).unwrap());
        assert!(handed_over(Some("2"), Some("7"), 7).is_err());
        assert!(handed_over(Some("one"), Some("7"), 7).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_handed_over_socket_accepts_on_its_address_and_closes_on_exec() {
        use std::os::fd::{AsRawFd as _, IntoRawFd as _, OwnedFd};

        let original = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = original.local_addr().unwrap();
        let fd = OwnedFd::from(original).into_raw_fd();

        // SAFETY: the descriptor was just released by its only owner...
        let listener = unsafe { take(fd) }.unwrap();

        assert_eq!(listener.local_addr().unwrap(), address);
        // SAFETY: F_GETFD only reads the flags of a descriptor this test owns...
        let flags = unsafe { libc::fcntl(listener.as_raw_fd(), libc::F_GETFD) };
        assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
        let _client = TcpStream::connect(address).await.unwrap();
        let (_stream, _) = listener.accept().await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_handed_over_descriptor_that_isnt_a_socket_is_refused() {
        use std::os::fd::IntoRawFd as _;

        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();

        // SAFETY: the descriptor was just released by its only owner...
        let refused = unsafe { take(file.into_raw_fd()) };

        assert!(
            refused
                .unwrap_err()
                .to_string()
                .contains("isn't a listening TCP socket")
        );
    }
}
