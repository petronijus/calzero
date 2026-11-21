//! Creating a Teams meeting through Microsoft Graph: one `POST
//! /me/onlineMeetings` with the event's time, giving back the join URL that
//! goes into the event (`view::panel::location_link` opens it, Join joins
//! it). Reads nothing else; calzero's calendar data stays Google's.

use jiff::Timestamp;
use serde::Deserialize;

use crate::auth::AccessToken;
use crate::http;

const ONLINE_MEETINGS_URL: &str = "https://graph.microsoft.com/v1.0/me/onlineMeetings";

/// A created Teams meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meeting {
    /// The join URL (`https://teams.microsoft.com/l/meetup-join/…`).
    pub join_url: String,
}

#[derive(Debug)]
pub enum Error {
    /// Microsoft could not be reached (network, TLS, timeout).
    Http(ureq::Error),
    /// The access token was refused (401): refresh and try again.
    Unauthorized,
    /// Graph refused the request.
    Graph {
        status: u16,
        code: String,
        message: String,
    },
    /// Graph's response could not be understood, or carried no join URL.
    BadResponse(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Http(e) => write!(f, "Microsoft could not be reached: {e}"),
            Error::Unauthorized => f.write_str("the Microsoft connection expired; connect again"),
            Error::Graph {
                status,
                code,
                message,
            } => write!(f, "Teams meeting was refused ({status} {code}): {message}"),
            Error::BadResponse(what) => {
                write!(f, "unexpected response from Microsoft Graph: {what}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<ureq::Error> for Error {
    fn from(e: ureq::Error) -> Self {
        Error::Http(e)
    }
}

/// Creates a Teams meeting for an event titled `subject` running from `start`
/// to `end`, with a fresh access token. The caller refreshes the token first
/// and puts the returned join URL into the event through its normal patch, so
/// the write still traces to the user's action.
pub async fn create_meeting(
    access: &AccessToken,
    subject: &str,
    start: Timestamp,
    end: Timestamp,
) -> Result<Meeting, Error> {
    let body = request_body(subject, start, end);
    let reply = http::post_json_authorized(
        ONLINE_MEETINGS_URL.to_owned(),
        access.expose().to_owned(),
        body,
    )
    .await?;
    read_meeting(reply.status, &reply.body)
}

/// The `onlineMeetings` request body. A meeting carries no subject when the
/// event has none (Graph then names it itself).
fn request_body(subject: &str, start: Timestamp, end: Timestamp) -> String {
    let mut object = serde_json::Map::new();
    object.insert("startDateTime".into(), start.to_string().into());
    object.insert("endDateTime".into(), end.to_string().into());
    let subject = subject.trim();
    if !subject.is_empty() {
        object.insert("subject".into(), subject.into());
    }
    serde_json::Value::Object(object).to_string()
}

/// Reads the join URL out of a `POST /me/onlineMeetings` answer.
fn read_meeting(status: u16, body: &str) -> Result<Meeting, Error> {
    #[derive(Deserialize)]
    struct Created {
        #[serde(rename = "joinWebUrl")]
        join_web_url: Option<String>,
        #[serde(rename = "joinUrl")]
        join_url: Option<String>,
    }

    match status {
        200 | 201 => {
            let created: Created = serde_json::from_str(body).map_err(|e| {
                Error::BadResponse(format!(
                    "onlineMeeting: {:?} at line {} column {}",
                    e.classify(),
                    e.line(),
                    e.column()
                ))
            })?;
            created
                .join_web_url
                .or(created.join_url)
                .filter(|u| !u.is_empty())
                .map(|join_url| Meeting { join_url })
                .ok_or_else(|| Error::BadResponse("onlineMeeting carried no join URL".into()))
        }
        401 => Err(Error::Unauthorized),
        other => Err(graph_error(other, body)),
    }
}

/// A Graph error body: `{"error":{"code":"…","message":"…"}}`.
fn graph_error(status: u16, body: &str) -> Error {
    #[derive(Deserialize)]
    struct Body {
        error: Inner,
    }
    #[derive(Deserialize)]
    struct Inner {
        #[serde(default)]
        code: String,
        #[serde(default)]
        message: String,
    }

    match serde_json::from_str::<Body>(body) {
        Ok(b) => Error::Graph {
            status,
            code: b.error.code,
            message: b.error.message,
        },
        Err(_) => Error::Graph {
            status,
            code: "unreadable".into(),
            message: String::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn the_body_carries_the_times_and_subject() {
        let body = request_body(
            "  Kickoff  ",
            at("2026-11-21T15:00:00Z"),
            at("2026-11-21T16:00:00Z"),
        );
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["subject"], "Kickoff");
        assert_eq!(v["startDateTime"], "2026-11-21T15:00:00Z");
        assert_eq!(v["endDateTime"], "2026-11-21T16:00:00Z");
    }

    #[test]
    fn an_untitled_event_sends_no_subject() {
        let body = request_body(
            "   ",
            at("2026-11-21T15:00:00Z"),
            at("2026-11-21T16:00:00Z"),
        );
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(v.get("subject").is_none());
    }

    #[test]
    fn a_created_meeting_yields_its_join_url() {
        let body = r#"{"id":"x","joinWebUrl":"https://teams.microsoft.com/l/meetup-join/abc"}"#;
        assert_eq!(
            read_meeting(201, body).unwrap(),
            Meeting {
                join_url: "https://teams.microsoft.com/l/meetup-join/abc".into()
            }
        );
    }

    #[test]
    fn a_meeting_without_a_join_url_is_a_bad_response() {
        assert!(matches!(
            read_meeting(201, r#"{"id":"x"}"#),
            Err(Error::BadResponse(_))
        ));
    }

    #[test]
    fn statuses_say_why_no_meeting_came() {
        assert!(matches!(read_meeting(401, ""), Err(Error::Unauthorized)));
        let forbidden = r#"{"error":{"code":"Forbidden","message":"no licence"}}"#;
        assert!(matches!(
            read_meeting(403, forbidden),
            Err(Error::Graph { status: 403, ref code, ref message })
                if code == "Forbidden" && message == "no licence"
        ));
        assert!(matches!(
            read_meeting(500, "<html>"),
            Err(Error::Graph { status: 500, .. })
        ));
    }
}
