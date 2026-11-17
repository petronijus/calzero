//! Reads about people, for guests: the People API's searches (the
//! account's contacts, its "other contacts" — everyone it has e-mailed —
//! and, for a Google Workspace account, the organisation's directory) and
//! the Calendar API's `freeBusy`.
//!
//! All of them are reads; `freeBusy` is a POST only because its query is
//! a body, so it is repeated after throttling like a GET. A source the
//! account did not grant (the consent screen lets the user untick each
//! scope) answers 403, which the caller takes as "no results here".

use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    ApiError, CalendarApi, Credentials, Method, Outgoing, Repeat, Request, Transport, parse_body,
    query_string,
};
use crate::people::{Busy, Found, Source};

const PEOPLE_BASE: &str = "https://people.googleapis.com/v1";
const FREE_BUSY_URL: &str = "https://www.googleapis.com/calendar/v3/freeBusy";

/// People per search and source; the list shows the best few anyway.
const SEARCH_PAGE: u32 = 10;

/// The fields a search returns.
const READ_MASK: &str = "names,emailAddresses";
/// ... and who someone is, with their photo.
const IDENTITY_MASK: &str = "names,emailAddresses,photos";

/// `freeBusy` takes at most 50 calendars per query.
pub const FREE_BUSY_MAX: usize = 50;

impl<T: Transport, C: Credentials> CalendarApi<T, C> {
    /// The account's people matching `query` in one source. Contacts and
    /// other contacts match prefixes of names and e-mail addresses; the
    /// directory exists only for Workspace accounts.
    pub async fn search_people(
        &mut self,
        source: Source,
        query: &str,
    ) -> Result<Vec<Found>, ApiError> {
        let Some(url) = people_url(source, query, READ_MASK) else {
            return Ok(Vec::new());
        };
        let body: Value = self.get_json(url, "people search").await?;
        Ok(crate::people::found_in(&body, source))
    }

    /// Who `email` is in one source: their name and photo, when the
    /// source knows exactly that address. The directory does not match a
    /// whole address (checked live, 2026-11-18), only its parts: it is
    /// asked for the part before the `@`, and the answer is held to the
    /// whole address.
    pub async fn identify(
        &mut self,
        source: Source,
        email: &str,
    ) -> Result<Option<crate::people::Person>, ApiError> {
        let query = match source {
            Source::Directory => email.split('@').next().unwrap_or(email),
            _ => email,
        };
        let Some(url) = people_url(source, query, IDENTITY_MASK) else {
            return Ok(None);
        };
        let body: Value = self.get_json(url, "people search").await?;
        Ok(crate::people::identity_in(&body, email))
    }
}

/// A search of `source` for `query`, returning `mask`; `None` for a source
/// that is not asked (the stored events' guests).
fn people_url(source: Source, query: &str, mask: &str) -> Option<String> {
    let page = SEARCH_PAGE.to_string();
    Some(match source {
        Source::Contacts => format!(
            "{PEOPLE_BASE}/people:searchContacts?{}",
            query_string(&[
                ("query", Some(query)),
                ("readMask", Some(mask)),
                ("pageSize", Some(&page)),
            ])
        ),
        Source::OtherContacts => format!(
            "{PEOPLE_BASE}/otherContacts:search?{}",
            query_string(&[
                ("query", Some(query)),
                ("readMask", Some(mask)),
                ("pageSize", Some(&page)),
            ])
        ),
        Source::Directory => format!(
            "{PEOPLE_BASE}/people:searchDirectoryPeople?{}&sources=DIRECTORY_SOURCE_TYPE_DOMAIN_PROFILE&sources=DIRECTORY_SOURCE_TYPE_DOMAIN_CONTACT",
            query_string(&[
                ("query", Some(query)),
                ("readMask", Some(mask)),
                ("pageSize", Some(&page)),
            ])
        ),
        Source::Recent => return None,
    })
}

impl<T: Transport, C: Credentials> CalendarApi<T, C> {
    /// When each of `emails` (people, rooms or calendars) is busy between
    /// `from` and `to` (RFC 3339). A calendar Google will not tell about
    /// (not shared, not found) is missing from the answer's busy list and
    /// named in its `unknown` list instead.
    pub async fn free_busy(
        &mut self,
        emails: &[String],
        from: &str,
        to: &str,
    ) -> Result<Vec<Busy>, ApiError> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(default)]
            calendars: serde_json::Map<String, Value>,
        }

        let items: Vec<Value> = emails
            .iter()
            .take(FREE_BUSY_MAX)
            .map(|e| json!({"id": e}))
            .collect();
        let body = json!({"timeMin": from, "timeMax": to, "items": items});
        let request = Request::Send(Outgoing {
            method: Method::Post,
            url: FREE_BUSY_URL.to_owned(),
            body: Some(body.to_string()),
            if_match: None,
        });
        let reply = self.call(request, Repeat::Throttled).await?;
        let answer: Answer = parse_body(&reply, "free/busy")?;
        Ok(answer
            .calendars
            .iter()
            .map(|(email, c)| crate::people::busy_of(email, c))
            .collect())
    }
}

impl<T: Transport, C: Credentials> CalendarApi<T, C> {
    /// Someone else's calendar between `from` and `to` (RFC 3339), series
    /// expanded (a teammate's calendar shown beside the user's). `None`
    /// when the account may not read its events (only free/busy is
    /// shared, or there is no such calendar).
    pub async fn others_events(
        &mut self,
        calendar_id: &str,
        from: &str,
        to: &str,
    ) -> Result<Option<Vec<Value>>, ApiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            #[serde(default)]
            items: Vec<Value>,
            next_page_token: Option<String>,
        }

        let mut items = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..OTHERS_PAGES {
            let query = query_string(&[
                ("timeMin", Some(from)),
                ("timeMax", Some(to)),
                ("singleEvents", Some("true")),
                ("orderBy", Some("startTime")),
                ("maxResults", Some("250")),
                ("pageToken", page_token.as_deref()),
            ]);
            let url = format!(
                "{}/calendars/{}/events?{query}",
                super::API_BASE,
                super::path_segment(calendar_id)
            );
            let page: Page = match self.get_json(url, "calendar events").await {
                Ok(p) => p,
                Err(ApiError::NotFound | ApiError::Forbidden { .. }) => return Ok(None),
                Err(e) => return Err(e),
            };
            items.extend(page.items);
            match page.next_page_token {
                Some(next) => page_token = Some(next),
                None => break,
            }
        }
        Ok(Some(items))
    }
}

/// Pages of someone else's events read at most (250 each): a view's range
/// never has more.
const OTHERS_PAGES: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::scripted::{Scripted, api};

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        async_io::block_on(f)
    }

    #[test]
    fn a_search_reads_names_and_addresses() {
        let google = Scripted::new(vec![(
            200,
            json!({"results": [
                {"person": {
                    "names": [{"displayName": "Alice Smith"}],
                    "emailAddresses": [{"value": "alice@example.com"}, {"value": "a@home.example"}],
                }},
                {"person": {"names": [{"displayName": "No Mail"}]}},
            ]}),
        )]);
        let found = block_on(api(&google).search_people(Source::Contacts, "ali")).expect("search");
        assert_eq!(
            found
                .iter()
                .map(|f| (f.email.as_str(), f.name.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("alice@example.com", Some("Alice Smith")),
                ("a@home.example", Some("Alice Smith")),
            ]
        );
        let url = google.gets.lock().unwrap()[0].clone();
        assert!(url.contains("people:searchContacts?query=ali"), "{url}");
        assert!(url.contains("readMask=names%2CemailAddresses"), "{url}");
    }

    #[test]
    fn the_directory_asks_for_profiles_and_contacts() {
        let google = Scripted::new(vec![(
            200,
            json!({"people": [{
                "names": [{"displayName": "Bob"}],
                "emailAddresses": [{"value": "bob@corp.example"}],
            }]}),
        )]);
        let found = block_on(api(&google).search_people(Source::Directory, "bo")).expect("search");
        assert_eq!(found[0].email, "bob@corp.example");
        assert_eq!(found[0].source, Source::Directory);
        let url = google.gets.lock().unwrap()[0].clone();
        assert!(
            url.contains("DOMAIN_PROFILE") && url.contains("DOMAIN_CONTACT"),
            "{url}"
        );
    }

    #[test]
    fn an_ungranted_source_is_an_error_the_caller_can_tell() {
        let google = Scripted::new(vec![(
            403,
            json!({"error": {"code": 403, "message": "no", "status": "PERMISSION_DENIED"}}),
        )]);
        let e = block_on(api(&google).search_people(Source::OtherContacts, "x")).unwrap_err();
        assert!(matches!(e, ApiError::Forbidden { .. }), "{e:?}");
    }

    #[test]
    fn free_busy_reads_each_calendar() {
        let google = Scripted::new(vec![(
            200,
            json!({"calendars": {
                "alice@example.com": {"busy": [
                    {"start": "2026-11-17T09:00:00Z", "end": "2026-11-17T10:00:00Z"},
                ]},
                "ghost@example.com": {"errors": [{"reason": "notFound"}], "busy": []},
            }}),
        )]);
        let emails = vec!["alice@example.com".into(), "ghost@example.com".into()];
        let busy = block_on(api(&google).free_busy(
            &emails,
            "2026-11-17T00:00:00Z",
            "2026-11-18T00:00:00Z",
        ))
        .expect("free/busy");
        let alice = busy
            .iter()
            .find(|b| b.email == "alice@example.com")
            .unwrap();
        assert_eq!(alice.busy.len(), 1);
        assert!(alice.known);
        let ghost = busy
            .iter()
            .find(|b| b.email == "ghost@example.com")
            .unwrap();
        assert!(!ghost.known);
        let sent = google.sent.lock().unwrap()[0].clone();
        assert_eq!(sent.method, Method::Post);
        let body = sent.body.unwrap();
        assert!(
            body.contains("\"items\":[{\"id\":\"alice@example.com\"}"),
            "{body}"
        );
    }
}
