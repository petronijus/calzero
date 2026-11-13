//! The one HTTP client chronos uses for Google's endpoints.
//!
//! `ureq` is blocking, so every request runs on the `blocking` crate's
//! thread pool and is awaited from async code: no tokio, no second async
//! runtime next to the async-io reactor GPUI already runs. Certificates are
//! checked against the system trust store (rustls platform verifier), so a
//! CA update from the distribution applies without a rebuild.

use std::sync::OnceLock;
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig};

/// No single request to Google may take longer than this.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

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
            .user_agent(concat!("chronos/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent()
    })
}

/// A response reduced to what callers need: the status and the body text.
pub(crate) struct Reply {
    pub status: u16,
    pub body: String,
}

/// POSTs an `application/x-www-form-urlencoded` body off the calling thread.
/// The form never appears in a URL, so secrets in it stay out of logs and
/// error messages.
pub(crate) async fn post_form(
    url: &'static str,
    form: Vec<(&'static str, String)>,
) -> Result<Reply, ureq::Error> {
    blocking::unblock(move || {
        let mut response = agent()
            .post(url)
            .send_form(form.iter().map(|(k, v)| (*k, v.as_str())))?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string()?;
        Ok(Reply { status, body })
    })
    .await
}
