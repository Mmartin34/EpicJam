//! Redirects browsers that reach the HTTPS panel with `http://`.
//!
//! The panel serves TLS on a single port (8080 by default). A browser typing
//! `http://host:8080` sends a plain HTTP request to that TLS port, and would only get
//! a connection error. This acceptor looks at the first byte of each connection
//! before rustls does: a TLS handshake always starts with `0x16`, an HTTP request
//! with a method name (ASCII letters). Plain HTTP gets a redirect to the same host,
//! port and path in `https://`, then the connection is closed. Nothing else is ever
//! served without TLS.
//!
//! The redirect is temporary (307) on purpose: a cached permanent redirect would
//! break the panel if TLS is later handed to a reverse proxy (`NMP_NO_TLS`).

use axum_server::accept::Accept;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// First byte of a TLS record carrying a handshake (the ClientHello).
const TLS_HANDSHAKE: u8 = 0x16;
/// Largest plain HTTP request head read before answering.
const MAX_HEAD: usize = 8 * 1024;
/// A client that sends nothing (or a slow plain request) is dropped after this.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Inner acceptor of the rustls acceptor: passes TLS connections through, answers
/// plain HTTP with a redirect to HTTPS.
#[derive(Debug, Clone, Copy, Default)]
pub struct RedirectPlainHttp;

impl<S: Send + 'static> Accept<TcpStream, S> for RedirectPlainHttp {
    type Stream = TcpStream;
    type Service = S;
    type Future = Pin<Box<dyn Future<Output = io::Result<(TcpStream, S)>> + Send>>;

    fn accept(&self, stream: TcpStream, service: S) -> Self::Future {
        Box::pin(async move {
            let mut first = [0u8; 1];
            let n = tokio::time::timeout(READ_TIMEOUT, stream.peek(&mut first))
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
            if n == 0 || first[0] == TLS_HANDSHAKE {
                return Ok((stream, service));
            }
            tokio::time::timeout(READ_TIMEOUT, redirect(stream))
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
            // Ends this connection only (axum-server drops failed accepts).
            Err(io::Error::other("plain HTTP request redirected to HTTPS"))
        })
    }
}

/// Reads the request head and answers with a redirect to the same URL in HTTPS.
async fn redirect(mut stream: TcpStream) -> io::Result<()> {
    let mut head = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_HEAD {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&buf[..n]);
    }
    let fallback = stream.local_addr()?.to_string();
    let location = redirect_location(&String::from_utf8_lossy(&head), &fallback);
    tracing::debug!(%location, "plain HTTP on the HTTPS port: redirecting");
    let body = format!("Use HTTPS: {location}\n");
    let response = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {location}\r\n\
         Content-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

/// `https://` URL of the request whose head is `head`: its `Host` header (else
/// `fallback`, the address the client reached) and its path. Anything that could
/// inject a header or point elsewhere falls back to safe values.
fn redirect_location(head: &str, fallback: &str) -> String {
    let mut lines = head.split("\r\n");
    let path = lines
        .next()
        .and_then(|request| request.split(' ').nth(1))
        .filter(|p| p.starts_with('/') && !p.starts_with("//") && p.bytes().all(is_url_byte))
        .unwrap_or("/");
    let host = lines
        .take_while(|l| !l.is_empty())
        .find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("host")
                .then(|| value.trim())
        })
        .filter(|h| !h.is_empty() && h.bytes().all(is_host_byte))
        .unwrap_or(fallback);
    format!("https://{host}{path}")
}

fn is_url_byte(b: u8) -> bool {
    b.is_ascii_graphic()
}

fn is_host_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']')
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn location_keeps_host_port_and_path_and_rejects_injection() {
        let head =
            "GET /admin?tab=users HTTP/1.1\r\nUser-Agent: x\r\nhost: jam.example.com:8080\r\n\r\n";
        assert_eq!(
            redirect_location(head, "10.0.0.1:8080"),
            "https://jam.example.com:8080/admin?tab=users"
        );
        assert_eq!(
            redirect_location("GET / HTTP/1.0\r\n\r\n", "[::1]:8080"),
            "https://[::1]:8080/"
        );
        // Header injection or a protocol-relative path never reaches the Location.
        assert_eq!(
            redirect_location("GET //evil.com/x HTTP/1.1\r\nHost: a\"b\r\n\r\n", "h:1"),
            "https://h:1/"
        );
    }

    #[tokio::test]
    async fn plain_http_is_redirected_and_tls_passes_through() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let client = tokio::spawn(async move {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(b"GET /help HTTP/1.1\r\nHost: localhost:8080\r\n\r\n")
                .await
                .unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        });
        let (server, _) = listener.accept().await.unwrap();
        assert!(RedirectPlainHttp.accept(server, ()).await.is_err());
        let response = client.await.unwrap();
        assert!(response.starts_with("HTTP/1.1 307"), "{response}");
        assert!(response.contains("Location: https://localhost:8080/help\r\n"));

        let tls_client = tokio::spawn(async move {
            let mut s = TcpStream::connect(addr).await.unwrap();
            s.write_all(&[TLS_HANDSHAKE, 3, 1]).await.unwrap();
            s
        });
        let (server, _) = listener.accept().await.unwrap();
        let _keep = tls_client.await.unwrap();
        let (mut stream, ()) = RedirectPlainHttp.accept(server, ()).await.unwrap();
        let mut first = [0u8; 1];
        stream.read_exact(&mut first).await.unwrap();
        assert_eq!(first[0], TLS_HANDSHAKE, "TLS bytes left for rustls");
    }
}
