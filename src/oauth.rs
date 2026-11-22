//! Provider-neutral core of the OAuth 2.0 authorization-code flow with PKCE
//! and a loopback redirect (RFC 8252, RFC 7636): the ephemeral loopback
//! listener, the PKCE verifier and its S256 challenge, the unguessable
//! `state`, and the tiny HTTP server that catches the browser's redirect.
//!
//! The provider sign-ins build their own consent URLs and exchange the code
//! themselves — Google in [`crate::auth`], Microsoft in [`crate::ms::auth`].
//! This module holds only what is identical between them, so there is one
//! loopback server, not one per provider.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

use async_io::{Async, Timer};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_lite::FutureExt;
use sha2::{Digest, Sha256};

/// How long one browser connection has to send its request line.
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The most a browser request head may be before it is dropped.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// An ephemeral loopback redirect endpoint for one sign-in: the bound port,
/// the PKCE verifier and its challenge, and the `state` tying the browser's
/// redirect to this attempt.
pub(crate) struct Loopback {
    listener: Async<TcpListener>,
    port: u16,
    redirect_uri: String,
    verifier: String,
    challenge: String,
    state: String,
}

impl Loopback {
    /// Binds an ephemeral port on 127.0.0.1 and draws a fresh PKCE verifier
    /// and `state`.
    pub(crate) fn bind() -> io::Result<Self> {
        let listener = Async::<TcpListener>::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.get_ref().local_addr()?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}");
        let verifier = random_url_token()?;
        let challenge = pkce_challenge(&verifier);
        let state = random_url_token()?;
        Ok(Self {
            listener,
            port,
            redirect_uri,
            verifier,
            challenge,
            state,
        })
    }

    /// The redirect URI with the IP literal (RFC 8252 §7.3), as Google
    /// takes it; the consent URL and the code exchange must carry the same.
    pub(crate) fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// The same port named `localhost`, for a provider that matches the
    /// registered redirect by host: Microsoft's identity platform takes
    /// `http://localhost` (any port) for a registration of `http://localhost`
    /// but refuses `http://127.0.0.1:<port>` with AADSTS900971 (seen
    /// 2026-11-22). The browser reaches the same IPv4 listener.
    pub(crate) fn localhost_redirect_uri(&self) -> String {
        format!("http://localhost:{}", self.port)
    }

    /// The PKCE code verifier, sent with the code exchange.
    pub(crate) fn verifier(&self) -> &str {
        &self.verifier
    }

    /// The PKCE S256 code challenge, put in the consent URL.
    pub(crate) fn challenge(&self) -> &str {
        &self.challenge
    }

    /// The `state` value, put in the consent URL and matched on the redirect.
    pub(crate) fn state(&self) -> &str {
        &self.state
    }

    /// Waits (at most `timeout`) for the browser's redirect and returns the
    /// authorization code.
    pub(crate) async fn wait_for_code(&self, timeout: Duration) -> Result<String, WaitError> {
        self.accept_code()
            .or(async {
                Timer::after(timeout).await;
                Err(WaitError::TimedOut)
            })
            .await
    }

    /// Accepts browser connections until one carries this sign-in's state
    /// and either a code or an error. Each connection is served on its own
    /// short-lived thread, so a connection that never sends anything (a
    /// speculative preconnect) cannot hold up the real redirect.
    async fn accept_code(&self) -> Result<String, WaitError> {
        enum Event {
            Accepted(io::Result<(Async<TcpStream>, SocketAddr)>),
            Served(Result<Redirect, async_channel::RecvError>),
        }

        let (served_tx, served_rx) = async_channel::unbounded::<Redirect>();
        loop {
            let event = async { Event::Accepted(self.listener.accept().await) }
                .or(async { Event::Served(served_rx.recv().await) })
                .await;
            match event {
                Event::Accepted(Ok((stream, _))) => {
                    let stream = stream.into_inner()?;
                    let served_tx = served_tx.clone();
                    let state = self.state.clone();
                    std::thread::Builder::new()
                        .name("oauth-redirect".into())
                        .spawn(move || {
                            let _ = served_tx.send_blocking(serve_redirect(stream, &state));
                        })?;
                }
                Event::Accepted(Err(e)) => return Err(e.into()),
                Event::Served(Ok(Redirect::Code(code))) => return Ok(code),
                Event::Served(Ok(Redirect::Denied(reason))) => {
                    return Err(WaitError::Denied(reason));
                }
                Event::Served(_) => {}
            }
        }
    }
}

/// Why waiting for the loopback redirect ended without a code.
#[derive(Debug)]
pub(crate) enum WaitError {
    /// The authorization server reported the user declined (`error=…`).
    Denied(String),
    /// No redirect arrived in time.
    TimedOut,
    /// The loopback listener failed.
    Io(io::Error),
}

impl From<io::Error> for WaitError {
    fn from(e: io::Error) -> Self {
        WaitError::Io(e)
    }
}

/// 32 random bytes as base64url: a PKCE verifier (43 characters, inside
/// RFC 7636's 43..=128) or an unguessable `state`.
pub(crate) fn random_url_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The S256 PKCE challenge for a verifier.
pub(crate) fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// What one browser request to the loopback port meant.
#[derive(Debug, PartialEq, Eq)]
enum Redirect {
    Code(String),
    Denied(String),
    /// Not the redirect of this sign-in: another path (`/favicon.ico`), a
    /// stale tab of an earlier attempt (wrong `state`), an empty connection.
    Ignored,
}

/// Interprets the request target of a request to the loopback port.
fn parse_redirect(target: &str, state: &str) -> Redirect {
    let Some((path, query)) = target.split_once('?') else {
        return Redirect::Ignored;
    };
    if path != "/" {
        return Redirect::Ignored;
    }
    let (mut code, mut error, mut got_state) = (None, None, None);
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "code" => code = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "state" => got_state = Some(value.into_owned()),
            _ => {}
        }
    }
    if got_state.as_deref() != Some(state) {
        return Redirect::Ignored;
    }
    match (code, error) {
        (_, Some(error)) => Redirect::Denied(error),
        (Some(code), None) if !code.is_empty() => Redirect::Code(code),
        _ => Redirect::Ignored,
    }
}

/// The target of a `GET <target> HTTP/1.x` request line.
fn request_target(head: &[u8]) -> Option<&str> {
    let line_end = head.windows(2).position(|w| w == b"\r\n")?;
    let line = std::str::from_utf8(&head[..line_end]).ok()?;
    let mut parts = line.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    (method == "GET" && version.starts_with("HTTP/1.") && parts.next().is_none()).then_some(target)
}

/// Reads one request from a browser connection, answers it with a small
/// page and says what it was. Blocking; runs on its own thread.
fn serve_redirect(mut stream: TcpStream, state: &str) -> Redirect {
    // async-io left the socket non-blocking.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(REQUEST_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(REQUEST_READ_TIMEOUT));

    let mut head = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_REQUEST_BYTES {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    let outcome = request_target(&head)
        .map(|target| parse_redirect(target, state))
        .unwrap_or(Redirect::Ignored);

    let (status, title, text) = match &outcome {
        Redirect::Code(_) => (
            "200 OK",
            "Signed in",
            "calzero is signed in. You can close this tab.",
        ),
        Redirect::Denied(_) => (
            "200 OK",
            "Sign-in cancelled",
            "Access was not granted. Go back to calzero to try again.",
        ),
        Redirect::Ignored => ("404 Not Found", "Not found", "Nothing here."),
    };
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <title>calzero: {title}</title>\
         <body style=\"font:16px system-ui;margin:3em;color-scheme:light dark\">\
         <h1 style=\"font-size:1.4em\">{title}</h1><p>{text}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::future::block_on;

    #[test]
    fn pkce_challenge_matches_the_rfc_7636_example() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn random_tokens_are_valid_pkce_verifiers_and_differ() {
        let a = random_url_token().unwrap();
        let b = random_url_token().unwrap();
        assert_eq!(a.len(), 43);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
        assert_ne!(a, b);
    }

    #[test]
    fn redirects_are_matched_on_path_and_state() {
        assert_eq!(
            parse_redirect("/?state=S&code=4%2F0Ab_c&scope=x", "S"),
            Redirect::Code("4/0Ab_c".into())
        );
        assert_eq!(
            parse_redirect("/?error=access_denied&state=S", "S"),
            Redirect::Denied("access_denied".into())
        );
        assert_eq!(parse_redirect("/?state=OLD&code=c", "S"), Redirect::Ignored);
        assert_eq!(parse_redirect("/?code=c", "S"), Redirect::Ignored);
        assert_eq!(parse_redirect("/favicon.ico", "S"), Redirect::Ignored);
        assert_eq!(
            parse_redirect("/other?state=S&code=c", "S"),
            Redirect::Ignored
        );
        assert_eq!(parse_redirect("/?state=S&code=", "S"), Redirect::Ignored);
    }

    #[test]
    fn only_get_request_lines_yield_a_target() {
        assert_eq!(
            request_target(b"GET /?code=1 HTTP/1.1\r\nHost: x\r\n\r\n"),
            Some("/?code=1")
        );
        assert_eq!(request_target(b"POST / HTTP/1.1\r\n\r\n"), None);
        assert_eq!(request_target(b"GET / HTTP/1.1"), None);
        assert_eq!(request_target(b""), None);
    }

    /// Plays the browser on its own thread: optionally opens an idle
    /// connection first (a speculative preconnect), then requests each
    /// target in turn, waiting for each page. Returns the pages. The
    /// listener only serves while `wait_for_code` runs, so join after it.
    fn browser(
        port: u16,
        targets: Vec<String>,
        preconnect: bool,
    ) -> std::thread::JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            let _idle = preconnect.then(|| TcpStream::connect(("127.0.0.1", port)).unwrap());
            targets
                .into_iter()
                .map(|target| {
                    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(10)))
                        .unwrap();
                    write!(
                        stream,
                        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
                    )
                    .unwrap();
                    let mut page = String::new();
                    stream.read_to_string(&mut page).unwrap();
                    page
                })
                .collect()
        })
    }

    fn port_of(loopback: &Loopback) -> u16 {
        loopback
            .redirect_uri
            .rsplit_once(':')
            .unwrap()
            .1
            .parse()
            .unwrap()
    }

    #[test]
    fn the_loopback_listener_returns_the_code_despite_an_idle_preconnect() {
        let loopback = Loopback::bind().unwrap();
        // A stale tab of an earlier attempt and a favicon request come
        // first; neither ends the sign-in.
        let pages = browser(
            port_of(&loopback),
            vec![
                "/?state=stale&code=old".into(),
                "/favicon.ico".into(),
                format!("/?state={}&code=4%2Fthe-code", loopback.state()),
            ],
            true,
        );
        assert_eq!(
            block_on(loopback.wait_for_code(Duration::from_secs(10))).unwrap(),
            "4/the-code"
        );
        let pages = pages.join().unwrap();
        assert!(pages[0].starts_with("HTTP/1.1 404"), "{}", pages[0]);
        assert!(pages[1].starts_with("HTTP/1.1 404"), "{}", pages[1]);
        assert!(
            pages[2].starts_with("HTTP/1.1 200 OK") && pages[2].contains("Signed in"),
            "{}",
            pages[2]
        );
    }

    #[test]
    fn the_listener_is_reached_by_the_localhost_name_too() {
        let loopback = Loopback::bind().unwrap();
        let port = port_of(&loopback);
        assert_eq!(
            loopback.localhost_redirect_uri(),
            format!("http://localhost:{port}")
        );
        let target = format!("/?state={}&code=via-localhost", loopback.state());
        // As a browser would: the name resolves to every loopback address
        // and the first one that answers is used.
        let page = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(("localhost", port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            write!(
                stream,
                "GET {target} HTTP/1.1\r\nHost: localhost:{port}\r\n\r\n"
            )
            .unwrap();
            let mut page = String::new();
            stream.read_to_string(&mut page).unwrap();
            page
        });
        assert_eq!(
            block_on(loopback.wait_for_code(Duration::from_secs(10))).unwrap(),
            "via-localhost"
        );
        assert!(page.join().unwrap().contains("Signed in"));
    }

    #[test]
    fn the_loopback_listener_reports_a_denied_consent() {
        let loopback = Loopback::bind().unwrap();
        let pages = browser(
            port_of(&loopback),
            vec![format!("/?error=access_denied&state={}", loopback.state())],
            false,
        );
        assert!(matches!(
            block_on(loopback.wait_for_code(Duration::from_secs(10))),
            Err(WaitError::Denied(r)) if r == "access_denied"
        ));
        assert!(pages.join().unwrap()[0].contains("Sign-in cancelled"));
    }
}
