use std::io;
use std::net::{Ipv6Addr, SocketAddr};
use std::sync::{Arc, Weak};

use ::url::Host;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::serve::Listener;
use http::{Request, header};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt as _;

use super::driver::Driver;
use super::site::{Site, is_within, without_brackets};

const CONNECTED: [u8; 10] = [5, 0, 0, 1, 0, 0, 0, 0, 0, 0];
const REFUSED: [u8; 10] = [5, 5, 0, 1, 0, 0, 0, 0, 0, 0];
const TLS_HANDSHAKE: u8 = 22;

#[derive(Clone)]
pub(super) struct Proxy {
    site: Site,
    router: axum::Router,
    driver: Weak<Driver>,
    tls: TlsAcceptor,
}

impl Proxy {
    pub(super) fn new(site: Site, router: axum::Router, driver: Weak<Driver>) -> Self {
        crate::tls::install_crypto_provider();
        let certificate = CertificateDer::from_slice(include_bytes!("certificate.der"));
        let key = PrivateKeyDer::try_from(include_bytes!("certificate.key.der").as_slice()).expect("the key is valid");
        let tls = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .expect("the certificate matches its key");

        Self {
            site,
            router,
            driver,
            tls: TlsAcceptor::from(Arc::new(tls)),
        }
    }

    pub(super) async fn run(self, mut listener: TcpListener) {
        loop {
            let (stream, address) = Listener::accept(&mut listener).await;
            let _ = stream.set_nodelay(true);
            let proxy = self.clone();
            tokio::spawn(async move { proxy.connect(stream, address).await });
        }
    }

    async fn connect(self, mut stream: TcpStream, address: SocketAddr) -> io::Result<()> {
        let (destination, port) = read_destination(&mut stream).await?;
        let host = without_brackets(&destination);

        if !self.site.answers(host, port) {
            // Browsers resolve these names themselves, and not every system can...
            let host = if is_within(host, "localhost") {
                "localhost"
            } else {
                host
            };
            let Ok(mut server) = TcpStream::connect((host, port)).await else {
                return stream.write_all(&REFUSED).await;
            };
            stream.write_all(&CONNECTED).await?;

            return tokio::io::copy_bidirectional(&mut stream, &mut server).await.map(drop);
        }

        stream.write_all(&CONNECTED).await?;
        let mut first = [0];
        stream.peek(&mut first).await?;
        let scheme = if first == [TLS_HANDSHAKE] { "https" } else { "http" };

        let Some(driver) = self.driver.upgrade() else {
            return Ok(());
        };
        let _ = driver
            .grant_clipboard(&format!("{scheme}://{destination}:{port}"))
            .await;
        drop(driver);

        if scheme == "https" {
            let stream = self.tls.accept(stream).await?;
            self.serve(stream, scheme, address).await;
        } else {
            self.serve(stream, scheme, address).await;
        }

        Ok(())
    }

    async fn serve<S>(self, stream: S, scheme: &'static str, address: SocketAddr)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let driver = self.driver;
        let router = self.router.map_request(move |mut request: Request<Incoming>| {
            request.extensions_mut().insert(ConnectInfo(address));
            let host = request.headers().get(header::HOST).and_then(|host| host.to_str().ok());
            if let Some(Ok(uri)) = host.map(|host| format!("{scheme}://{host}{}", request.uri()).parse()) {
                *request.uri_mut() = uri;
            }

            request.map(Body::new)
        });
        let service = service_fn(move |request| {
            let is_offline = driver.upgrade().is_some_and(|driver| driver.is_offline());
            let router = router.clone();

            async move {
                if is_offline {
                    return Err(io::Error::other("the visit is offline"));
                }

                router.oneshot(request).await.map_err(|never| match never {})
            }
        });

        let _ = http1::Builder::new()
            .serve_connection(TokioIo::new(stream), service)
            .with_upgrades()
            .await;
    }
}

async fn read_destination(stream: &mut TcpStream) -> io::Result<(String, u16)> {
    let [version, methods] = read(stream).await?;
    if version != 5 {
        return Err(io::Error::other("the connection isn't SOCKS5"));
    }

    stream.read_exact(&mut vec![0; methods.into()]).await?;
    stream.write_all(&[5, 0]).await?;

    let [_version, _command, _reserved, _kind, length] = read(stream).await?;
    let mut host = vec![0; length.into()];
    stream.read_exact(&mut host).await?;
    let host = String::from_utf8(host).map_err(io::Error::other)?;
    let host = match host.parse::<Ipv6Addr>() {
        Ok(address) => Host::Ipv6(address),
        Err(_) => Host::parse(&host).map_err(io::Error::other)?,
    };

    Ok((host.to_string(), stream.read_u16().await?))
}

async fn read<const LENGTH: usize>(stream: &mut TcpStream) -> io::Result<[u8; LENGTH]> {
    let mut bytes = [0; LENGTH];
    stream.read_exact(&mut bytes).await?;

    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_connection_that_does_not_speak_socks5_is_refused() {
        for (version, is_accepted) in [(5, true), (4, false), (b'G', false)] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
            let (mut server, _) = listener.accept().await.unwrap();

            client.write_all(&[version, 1, 0]).await.unwrap();
            client
                .write_all(b"\x05\x01\x00\x03\x09localhost\x00\x50")
                .await
                .unwrap();

            let destination = read_destination(&mut server).await;
            assert_eq!(destination.is_ok(), is_accepted, "version {version}");
        }
    }
}
