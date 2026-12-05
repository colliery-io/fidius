// Copyright 2026 Colliery, Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Extra trusted CA roots for the outbound `wasi:http` calls of WASM guests
//! (FIDIUS-T-0221, FIDIUS-A-0013).
//!
//! wasmtime-wasi-http's `default_send_request` trusts only the public roots
//! that it builds in (webpki roots), and it has no setting to add roots. When
//! the host gives [`TlsRoots`], the egress path sends through
//! [`send_request`] here instead: the same client, but its TLS config trusts the
//! public roots plus the host's roots. Without [`TlsRoots`], the egress path
//! calls `default_send_request` as before.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use core::future::poll_fn;
use core::pin::{pin, Pin};
use core::task::{ready, Context, Poll};
use http::uri::Scheme;
use http::{Request, Response};
use http_body::Body;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use wasmtime_wasi_http::io::TokioIo;
use wasmtime_wasi_http::{Error, RequestOptions};

/// CA roots that WASM guests' outbound HTTPS calls (`wasi:http`) trust in
/// addition to the public roots (FIDIUS-T-0221).
///
/// Make it from a PEM bundle with [`TlsRoots::from_pem`], then give it to
/// [`PluginHostBuilder::tls_roots`](crate::PluginHostBuilder::tls_roots). Use it
/// to reach an internal HTTPS host whose certificate comes from a private CA.
/// The roots do not change which hosts a guest can reach: the egress policy
/// still decides each request.
///
/// It is cheap to clone: the clones share one TLS config.
#[derive(Clone)]
pub struct TlsRoots {
    config: Arc<rustls::ClientConfig>,
    added: usize,
}

impl TlsRoots {
    /// Read the CA certificates of a PEM bundle (one or more
    /// `-----BEGIN CERTIFICATE-----` blocks). Other PEM blocks are ignored.
    ///
    /// Fails when the bundle has no certificate, or when a certificate is not
    /// valid.
    pub fn from_pem(pem: impl AsRef<[u8]>) -> Result<Self, TlsRootsError> {
        let mut store = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.into(),
        };
        let mut added = 0;
        for cert in CertificateDer::pem_slice_iter(pem.as_ref()) {
            let cert = cert.map_err(|e| TlsRootsError(format!("cannot read the PEM: {e}")))?;
            store
                .add(cert)
                .map_err(|e| TlsRootsError(format!("a certificate is not valid: {e}")))?;
            added += 1;
        }
        if added == 0 {
            return Err(TlsRootsError("the PEM has no certificate".into()));
        }
        // The same builder as wasi-http's default client, so a request has the
        // same TLS settings with and without extra roots.
        let config = rustls::ClientConfig::builder()
            .with_root_certificates(store)
            .with_no_client_auth();
        Ok(Self {
            config: Arc::new(config),
            added,
        })
    }

    /// The number of certificates that [`Self::from_pem`] added to the public
    /// roots.
    pub fn len(&self) -> usize {
        self.added
    }

    /// Always false: [`Self::from_pem`] refuses a bundle with no certificate.
    pub fn is_empty(&self) -> bool {
        self.added == 0
    }

    pub(crate) fn client_config(&self) -> Arc<rustls::ClientConfig> {
        Arc::clone(&self.config)
    }
}

impl fmt::Debug for TlsRoots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsRoots")
            .field("added", &self.added)
            .finish_non_exhaustive()
    }
}

/// A PEM bundle that [`TlsRoots::from_pem`] cannot use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsRootsError(String);

impl fmt::Display for TlsRootsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TLS roots: {}", self.0)
    }
}

impl std::error::Error for TlsRootsError {}

trait TokioStream: AsyncRead + AsyncWrite + Send + Sync + Unpin + 'static {}
impl<T> TokioStream for T where T: AsyncRead + AsyncWrite + Send + Sync + Unpin + 'static {}

/// Derived from wasmtime-wasi-http 51.0.0 `src/default_send_request.rs`
/// (Bytecode Alliance, Apache-2.0 WITH LLVM-exception).
///
/// wasmtime-wasi-http 51's `default_send_request`, with one change: TLS uses
/// `tls` (public roots plus the host's roots) in place of a config built for
/// each request from the public roots only. Keep the rest the same as that
/// function, so a request behaves the same with and without extra roots; check
/// it again when wasmtime moves (FIDIUS-A-0013).
pub(crate) async fn send_request(
    mut req: Request<impl Body<Data = Bytes, Error = Error> + Send + 'static>,
    options: Option<RequestOptions>,
    tls: Arc<rustls::ClientConfig>,
) -> Result<
    (
        Response<impl Body<Data = Bytes, Error = Error>>,
        impl Future<Output = Result<(), Error>> + Send,
    ),
    Error,
> {
    let uri = req.uri();
    let authority = uri.authority().ok_or(Error::HttpRequestUriInvalid)?;
    let use_tls = uri.scheme() == Some(&Scheme::HTTPS);
    let authority = if authority.port().is_some() {
        authority.to_string()
    } else {
        let port = if use_tls { 443 } else { 80 };
        format!("{authority}:{port}")
    };

    let connect_timeout = options
        .and_then(|r| r.connect_timeout)
        .unwrap_or(Duration::from_secs(600));
    let first_byte_timeout = options
        .and_then(|r| r.first_byte_timeout)
        .unwrap_or(Duration::from_secs(600));
    let between_bytes_timeout = options
        .and_then(|r| r.between_bytes_timeout)
        .unwrap_or(Duration::from_secs(600));

    // `connect_timeout` covers the TCP connect, the TLS handshake and the HTTP
    // handshake.
    let connect = async {
        let stream = TcpStream::connect(&authority)
            .await
            .map_err(Error::Connect)?;
        let stream: Box<dyn TokioStream> = if use_tls {
            let connector = tokio_rustls::TlsConnector::from(tls);
            let domain = tls_server_name(&authority)?;
            Box::new(
                connector
                    .connect(domain, stream)
                    .await
                    .map_err(Error::Tls)?,
            )
        } else {
            Box::new(stream)
        };
        hyper::client::conn::http1::Builder::new()
            .handshake(TokioIo::new(stream))
            .await
            .map_err(Error::from)
    };
    let (mut sender, conn) = tokio::time::timeout(connect_timeout, connect)
        .await
        .map_err(|_| Error::ConnectionTimeout)??;

    // The request holds the scheme and the authority; the HTTP request line
    // must hold only the path (no proxy), and hyper does not strip them.
    *req.uri_mut() = http::Uri::builder()
        .path_and_query(
            req.uri()
                .path_and_query()
                .map(|p| p.as_str())
                .unwrap_or("/"),
        )
        .build()
        .expect("comes from valid request");

    let send = async move {
        /// The response body, with the between-bytes timeout.
        struct IncomingResponseBody {
            incoming: hyper::body::Incoming,
            timeout: tokio::time::Interval,
        }
        impl http_body::Body for IncomingResponseBody {
            type Data = <hyper::body::Incoming as http_body::Body>::Data;
            type Error = Error;

            fn poll_frame(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
                match Pin::new(&mut self.as_mut().incoming).poll_frame(cx) {
                    Poll::Ready(None) => Poll::Ready(None),
                    Poll::Ready(Some(Err(err))) => {
                        let err = if err.is_timeout() {
                            Error::HttpResponseTimeout
                        } else {
                            Error::from(err)
                        };
                        Poll::Ready(Some(Err(err)))
                    }
                    Poll::Ready(Some(Ok(frame))) => {
                        self.timeout.reset();
                        Poll::Ready(Some(Ok(frame)))
                    }
                    Poll::Pending => {
                        ready!(self.timeout.poll_tick(cx));
                        Poll::Ready(Some(Err(Error::ConnectionReadTimeout)))
                    }
                }
            }
            fn is_end_stream(&self) -> bool {
                self.incoming.is_end_stream()
            }
            fn size_hint(&self) -> http_body::SizeHint {
                self.incoming.size_hint()
            }
        }

        let res = tokio::time::timeout(first_byte_timeout, sender.send_request(req))
            .await
            .map_err(|_| Error::ConnectionReadTimeout)?
            .map_err(Error::from)?;
        // Tokio panics on a zero `interval`, so clamp it to 1ns.
        let between_bytes_timeout = if between_bytes_timeout == Duration::ZERO {
            Duration::new(0, 1)
        } else {
            between_bytes_timeout
        };
        let mut timeout = tokio::time::interval(between_bytes_timeout);
        timeout.reset();
        Ok(res.map(|incoming| IncomingResponseBody { incoming, timeout }))
    };
    let mut send = pin!(send);
    let mut conn = Some(conn);
    // Wait for the response head while driving the connection.
    let res = poll_fn(|cx| match send.as_mut().poll(cx) {
        Poll::Ready(Ok(res)) => Poll::Ready(Ok(res)),
        Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
        Poll::Pending => {
            let Some(fut) = conn.as_mut() else {
                return Poll::Pending;
            };
            let res = ready!(Pin::new(fut).poll(cx));
            conn = None;
            match res {
                Ok(()) => send.as_mut().poll(cx),
                Err(err) => Poll::Ready(Err(Error::from(err))),
            }
        }
    })
    .await?;
    Ok((res, async move {
        let Some(conn) = conn.take() else {
            return Ok(());
        };
        if let Err(err) = conn.await {
            if err.is_timeout() {
                return Err(Error::HttpResponseTimeout);
            }
            return Err(err.into());
        }
        Ok(())
    }))
}

/// The rustls server name of a `host:port` authority (an IPv6 host in
/// brackets). Same as wasmtime-wasi-http's crate-private `tls_server_name`.
fn tls_server_name(
    authority: &str,
) -> Result<ServerName<'static>, rustls::pki_types::InvalidDnsNameError> {
    if let Ok(addr) = authority.parse::<std::net::SocketAddr>() {
        return Ok(ServerName::from(addr.ip()));
    }
    let host = match authority.split_once(':') {
        Some((host, _port)) => host,
        None => authority,
    };
    Ok(ServerName::try_from(host)?.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::{BodyExt, Empty};
    use std::io::{Read as _, Write as _};

    /// A test CA and a `localhost` / 127.0.0.1 leaf certificate it signs.
    struct TestPki {
        ca_pem: String,
        leaf_der: CertificateDer<'static>,
        leaf_key: rustls::pki_types::PrivateKeyDer<'static>,
    }

    fn test_pki() -> TestPki {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf_params =
            CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()]).unwrap();
        let issuer = rcgen::Issuer::new(ca_params, ca_key);
        let leaf = leaf_params.signed_by(&leaf_key, &issuer).unwrap();
        TestPki {
            ca_pem: ca.pem(),
            leaf_der: leaf.der().clone(),
            leaf_key: rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
        }
    }

    /// A loopback HTTPS server with the leaf of `pki`: serves each connection
    /// one `200 OK` with `body`. A failed handshake closes that connection.
    fn https_server(pki: &TestPki, body: &'static str) -> String {
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![pki.leaf_der.clone()], pki.leaf_key.clone_key())
            .unwrap();
        let config = Arc::new(config);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for tcp in listener.incoming() {
                let Ok(tcp) = tcp else { return };
                let config = Arc::clone(&config);
                std::thread::spawn(move || {
                    let conn = rustls::ServerConnection::new(config).unwrap();
                    let mut tls = rustls::StreamOwned::new(conn, tcp);
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 2048];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match tls.read(&mut chunk) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tls.write_all(resp.as_bytes());
                    let _ = tls.flush();
                    tls.conn.send_close_notify();
                    let _ = tls.flush();
                });
            }
        });
        format!("https://localhost:{port}/")
    }

    fn get(url: &str) -> Request<http_body_util::combinators::UnsyncBoxBody<Bytes, Error>> {
        Request::get(url)
            .body(Empty::<Bytes>::new().map_err(|e| match e {}).boxed_unsync())
            .unwrap()
    }

    fn options() -> Option<RequestOptions> {
        let t = Some(Duration::from_secs(5));
        Some(RequestOptions {
            connect_timeout: t,
            first_byte_timeout: t,
            between_bytes_timeout: t,
        })
    }

    async fn body_of(
        res: Result<
            (
                Response<impl Body<Data = Bytes, Error = Error>>,
                impl Future<Output = Result<(), Error>> + Send,
            ),
            Error,
        >,
    ) -> Result<String, Error> {
        let (resp, io) = res?;
        // Drive the connection while the body is read.
        let (body, _) = tokio::join!(resp.into_body().collect(), io);
        Ok(String::from_utf8(body?.to_bytes().to_vec()).unwrap())
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn a_host_with_the_ca_reaches_a_server_of_that_ca() {
        let pki = test_pki();
        let url = https_server(&pki, "private ca ok");
        let roots = TlsRoots::from_pem(&pki.ca_pem).unwrap();
        assert_eq!(roots.len(), 1);
        let body = rt()
            .block_on(async {
                body_of(send_request(get(&url), options(), roots.client_config()).await).await
            })
            .expect("a server of an added CA is trusted");
        assert_eq!(body, "private ca ok");
    }

    #[test]
    fn a_server_of_an_unknown_ca_is_refused() {
        let pki = test_pki();
        let other = test_pki();
        let url = https_server(&pki, "never");
        let roots = TlsRoots::from_pem(&other.ca_pem).unwrap();
        let err = rt()
            .block_on(async {
                body_of(send_request(get(&url), options(), roots.client_config()).await).await
            })
            .expect_err("a server of a CA that is not added is refused");
        assert!(matches!(err, Error::Tls(_)), "got {err:?}");
    }

    /// Without extra roots the egress path keeps wasmtime's default client,
    /// which refuses a private CA, as before FIDIUS-T-0221.
    #[test]
    fn the_default_client_still_refuses_a_private_ca() {
        let pki = test_pki();
        let url = https_server(&pki, "never");
        let err = rt()
            .block_on(async {
                body_of(wasmtime_wasi_http::default_send_request(get(&url), options()).await).await
            })
            .expect_err("the public roots do not hold the test CA");
        assert!(matches!(err, Error::Tls(_)), "got {err:?}");
    }

    #[test]
    fn a_pem_with_no_certificate_is_refused() {
        let err = TlsRoots::from_pem("not a pem").unwrap_err();
        assert!(err.to_string().contains("no certificate"), "{err}");
    }

    #[test]
    fn a_bundle_of_two_cas_adds_both() {
        let a = test_pki();
        let b = test_pki();
        let roots = TlsRoots::from_pem(format!("{}\n{}", a.ca_pem, b.ca_pem)).unwrap();
        assert_eq!(roots.len(), 2);
    }

    #[test]
    fn the_server_name_of_an_authority() {
        assert_eq!(
            tls_server_name("example.com:443").unwrap(),
            ServerName::try_from("example.com").unwrap()
        );
        assert_eq!(
            tls_server_name("[::1]:443").unwrap(),
            ServerName::from(std::net::Ipv6Addr::LOCALHOST)
        );
        assert_eq!(
            tls_server_name("127.0.0.1:8443").unwrap(),
            ServerName::from(std::net::Ipv4Addr::LOCALHOST)
        );
    }
}
