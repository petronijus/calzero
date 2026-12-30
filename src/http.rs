//! The one HTTP client calzero uses: Google's endpoints, and Mapy.com's
//! address suggestions (`places`).
//!
//! `ureq` is blocking, so every request runs on the `blocking` crate's
//! thread pool and is awaited from async code: no tokio, no second async
//! runtime next to the async-io reactor GPUI already runs. Certificates are
//! checked against the system trust store (rustls platform verifier), so a
//! CA update from the distribution applies without a rebuild.

use std::io::{Read, Write};
use std::sync::OnceLock;
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig};

use crate::google::Method;

/// No single request to Google may take longer than this, body included:
/// room for a large `events.list` page on a slow link, and still well
/// inside a sync pass's lease (`store::PASS_LEASE`).
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(90);

/// A connection that sends nothing for this long is dead: a stalled
/// transfer fails here, long before [`REQUEST_TIMEOUT`].
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The shared agent (connection pool). Non-2xx statuses are returned as
/// responses, not errors: Google's error bodies carry the reason.
pub(crate) fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .http_status_as_error(false)
            .timeout_global(Some(REQUEST_TIMEOUT))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_per_read(Some(STALL_TIMEOUT))
            .user_agent(concat!("calzero/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent()
    })
}

/// The most of a response body read. An `events.list` page of 1000 events
/// with long descriptions stays well under it; ureq's own default (10 MB)
/// does not leave enough room.
const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;

/// A response reduced to what callers need: the status and the body text.
pub(crate) struct Reply {
    pub status: u16,
    pub body: String,
    /// `Retry-After` in seconds, when the server sent one.
    pub retry_after: Option<Duration>,
}

impl Reply {
    fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Self, ureq::Error> {
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let body = response
            .body_mut()
            .with_config()
            .limit(MAX_BODY_BYTES)
            .read_to_string()?;
        Ok(Self {
            status,
            body,
            retry_after,
        })
    }
}

/// GETs `url` with an `Authorization: Bearer` header, off the calling
/// thread. The token goes into the header only, never the URL, so it stays
/// out of logs and error messages.
pub(crate) async fn get_authorized(url: String, bearer: String) -> Result<Reply, ureq::Error> {
    blocking::unblock(move || {
        let response = agent()
            .get(&url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .call()?;
        Reply::read(response)
    })
    .await
}

/// GETs `url` with an `Accept` header, blocking: for code that already runs
/// off the UI thread (the update check, `update`).
pub(crate) fn get_blocking(url: &str, accept: &str) -> Result<Reply, ureq::Error> {
    Reply::read(agent().get(url).header("Accept", accept).call()?)
}

/// A download larger than this is not what calzero publishes.
pub(crate) const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

/// GETs `url` (redirects followed) into the file `to`, blocking; the HTTP
/// status when it is not a success. Without the overall request timeout:
/// a package on a slow link takes longer than an API call, and a stalled
/// transfer still fails after [`STALL_TIMEOUT`].
pub(crate) fn download_blocking(url: &str, to: &std::path::Path) -> Result<u16, DownloadError> {
    let mut response = agent()
        .get(url)
        .config()
        .timeout_global(None)
        .build()
        .call()
        .map_err(DownloadError::Http)?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Ok(status);
    }
    let mut file = std::fs::File::create(to).map_err(DownloadError::Disk)?;
    let mut body = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .reader();
    copy(&mut body, &mut file)?;
    file.sync_all().map_err(DownloadError::Disk)?;
    Ok(status)
}

/// `std::io::copy` that says which side failed.
fn copy(from: &mut impl Read, to: &mut impl Write) -> Result<(), DownloadError> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => to.write_all(&buffer[..n]).map_err(DownloadError::Disk)?,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(DownloadError::Broken(e)),
        }
    }
}

/// Why a download did not land.
#[derive(Debug)]
pub(crate) enum DownloadError {
    Http(ureq::Error),
    /// The connection broke part way.
    Broken(std::io::Error),
    /// The file could not be written here.
    Disk(std::io::Error),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DownloadError::Http(e) => write!(f, "{e}"),
            DownloadError::Broken(e) | DownloadError::Disk(e) => write!(f, "{e}"),
        }
    }
}

/// GETs `url` with one header `name: value` (an API key), off the calling
/// thread. The key goes into the header only, never the URL, so it stays
/// out of logs and error messages.
pub(crate) async fn get_with_header(
    url: String,
    name: &'static str,
    value: String,
) -> Result<Reply, ureq::Error> {
    blocking::unblock(move || {
        let response = agent().get(&url).header(name, &value).call()?;
        Reply::read(response)
    })
    .await
}

/// POSTs an `application/x-www-form-urlencoded` body off the calling thread.
/// The form never appears in a URL, so secrets in it stay out of logs and
/// error messages.
pub(crate) async fn post_form(
    url: &'static str,
    form: Vec<(&'static str, String)>,
) -> Result<Reply, ureq::Error> {
    blocking::unblock(move || {
        let response = agent()
            .post(url)
            .send_form(form.iter().map(|(k, v)| (*k, v.as_str())))?;
        Reply::read(response)
    })
    .await
}

/// POSTs an `application/x-www-form-urlencoded` body to a URL known only at
/// run time (the Microsoft token endpoint is tenant-specific), off the
/// calling thread. Like [`post_form`], the form never appears in a URL.
pub(crate) async fn post_form_url(
    url: String,
    form: Vec<(&'static str, String)>,
) -> Result<Reply, ureq::Error> {
    blocking::unblock(move || {
        let response = agent()
            .post(&url)
            .send_form(form.iter().map(|(k, v)| (*k, v.as_str())))?;
        Reply::read(response)
    })
    .await
}

/// POSTs a JSON body to `url` with an `Authorization: Bearer` header, off the
/// calling thread (Microsoft Graph). No `If-Match`: Graph's `onlineMeetings`
/// are created, not conditionally updated.
pub(crate) async fn post_json_authorized(
    url: String,
    bearer: String,
    json: String,
) -> Result<Reply, ureq::Error> {
    blocking::unblock(move || {
        let response = agent()
            .post(&url)
            .header("Authorization", &format!("Bearer {bearer}"))
            .header("Content-Type", "application/json")
            .send(json.as_str())?;
        Reply::read(response)
    })
    .await
}

/// Sends `method` to `url` with an `Authorization: Bearer` header, an
/// optional JSON body and an optional `If-Match`, off the calling thread.
/// The match on the method is exhaustive: a new method cannot fall into
/// another's request.
pub(crate) async fn send_authorized(
    method: Method,
    url: String,
    bearer: String,
    json: Option<String>,
    if_match: Option<String>,
) -> Result<Reply, ureq::Error> {
    blocking::unblock(move || {
        let auth = format!("Bearer {bearer}");
        let with_body = |builder: ureq::RequestBuilder<ureq::typestate::WithBody>| {
            let builder = builder.header("Authorization", &auth);
            let builder = match &if_match {
                Some(etag) => builder.header("If-Match", etag),
                None => builder,
            };
            match &json {
                Some(body) => builder
                    .header("Content-Type", "application/json")
                    .send(body.as_str()),
                None => builder.send_empty(),
            }
        };
        let response = match method {
            Method::Post => with_body(agent().post(&url))?,
            Method::Patch => with_body(agent().patch(&url))?,
            Method::Delete => {
                let builder = agent().delete(&url).header("Authorization", &auth);
                let builder = match &if_match {
                    Some(etag) => builder.header("If-Match", etag),
                    None => builder,
                };
                builder.call()?
            }
        };
        Reply::read(response)
    })
    .await
}
