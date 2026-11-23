//! Writes to Google Calendar: `events.insert`, `events.patch`,
//! `events.delete` and `events.move`, and the writes to the account's
//! calendar list: `calendarList.insert`, `calendarList.patch` (a
//! calendar's default reminders) and `calendarList.delete`. Each one is
//! sent only for an explicit user action; nothing in sync calls these.
//!
//! The rules are in the types, so a call site cannot forget them:
//! - [`SendUpdates`] is a required argument without a default. Google's
//!   own default for some calls e-mails the guests; calzero never relies on
//!   it.
//! - A change to an existing event carries the [`Etag`] it was made
//!   against (`If-Match`). Google answers 412 when the event changed in
//!   the meantime: that is [`ApiError::Conflict`], for the user to resolve,
//!   never retried.
//! - An insert carries an id calzero chose ([`new_event_id`]), so sending
//!   it twice cannot make two events: after a lost answer the repeat gets
//!   409 and the event the first attempt created is fetched instead.
//! - A patch, delete or move is repeated only after answers that mean
//!   Google did not carry it out (429, rate limits). After a 5xx it may
//!   have, so the error goes back to the caller, which reads the event
//!   again before deciding.

use serde_json::{Value, json};

use super::{
    API_BASE, ApiError, CalendarApi, Credentials, Method, Outgoing, Repeat, Request, Transport,
    parse_body, path_segment, query_string,
};

/// Whether Google e-mails the guests about a write. Required on every
/// write; [`SendUpdates::None`] unless the user confirmed notifying them
/// in that action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendUpdates {
    None,
    ExternalOnly,
    All,
}

impl SendUpdates {
    pub fn as_str(self) -> &'static str {
        match self {
            SendUpdates::None => "none",
            SendUpdates::ExternalOnly => "externalOnly",
            SendUpdates::All => "all",
        }
    }
}

/// An event's `etag` as the store has it: the version a change is made
/// against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Etag(pub String);

impl Etag {
    /// The etag of an event as Google sent it.
    pub fn of(event: &Value) -> Option<Self> {
        event["etag"].as_str().map(|e| Etag(e.to_owned()))
    }
}

/// How a delete ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deleted {
    Now,
    /// Google had deleted it already (by another client, or an earlier
    /// attempt whose answer was lost).
    Already,
}

/// A fresh event id: 26 characters of base32hex (`0-9a-v`) from 128
/// random bits, which Google accepts as a client-chosen id (5 to 1024
/// characters of that alphabet).
pub fn new_event_id() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    Ok(base32hex(&bytes))
}

fn base32hex(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let mut out = String::with_capacity(bytes.len() * 8 / 5 + 1);
    let mut buffer = 0u32;
    let mut bits = 0;
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(char::from(ALPHABET[((buffer >> bits) & 31) as usize]));
        }
    }
    if bits > 0 {
        out.push(char::from(ALPHABET[((buffer << (5 - bits)) & 31) as usize]));
    }
    out
}

/// Whether Google takes `id` as a client-chosen event id.
pub fn is_valid_event_id(id: &str) -> bool {
    (5..=1024).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'v').contains(&b))
}

impl<T: Transport, C: Credentials> CalendarApi<T, C> {
    /// Creates `event` (a JSON object) under the id `id` (see
    /// [`new_event_id`]). Sending it again after a lost answer returns the
    /// event the first attempt made.
    ///
    /// The contract: one id, one body. A caller that changes the event
    /// before repeating an insert compares the result with what it wants
    /// and patches the difference; a new event takes a new id.
    pub async fn insert(
        &mut self,
        calendar_id: &str,
        id: &str,
        event: &Value,
        send: SendUpdates,
    ) -> Result<Value, ApiError> {
        if !is_valid_event_id(id) {
            return Err(ApiError::BadResponse(
                "not a valid client event id (5-1024 characters of 0-9a-v)".into(),
            ));
        }
        let Value::Object(mut body) = event.clone() else {
            return Err(ApiError::BadResponse(
                "an event to insert must be a JSON object".into(),
            ));
        };
        body.insert("id".into(), Value::String(id.to_owned()));
        // A video call to set up says so, and so do attached files, or
        // Google ignores them.
        let call = body.contains_key("conferenceData");
        let attached = body.contains_key("attachments");
        let body = Value::Object(body);
        let query = query_string(&[
            ("sendUpdates", Some(send.as_str())),
            ("conferenceDataVersion", call.then_some("1")),
            ("supportsAttachments", attached.then_some("true")),
        ]);
        let url = format!(
            "{API_BASE}/calendars/{}/events?{query}",
            path_segment(calendar_id)
        );
        let request = Request::Send(Outgoing {
            method: Method::Post,
            url,
            body: Some(body.to_string()),
            if_match: None,
        });
        match self.call(request, Repeat::Throttled).await {
            Ok(reply) => parse_body(&reply, "inserted event"),
            // The id is taken: an earlier attempt went through. Only that
            // event counts, so it must still be there.
            Err(ApiError::Google { status: 409, .. }) => self
                .event(calendar_id, id)
                .await?
                .filter(|e| e["status"] != "cancelled")
                .ok_or(ApiError::IdTaken),
            Err(e) => Err(e),
        }
    }

    /// Changes the fields in `changes` of the event at version `etag`. A
    /// change of the video call or of the attached links says so in the
    /// query, or Google ignores it.
    pub async fn patch(
        &mut self,
        calendar_id: &str,
        event_id: &str,
        etag: &Etag,
        changes: &Value,
        send: SendUpdates,
    ) -> Result<Value, ApiError> {
        let has = |key: &str| changes.get(key).is_some();
        let query = query_string(&[
            ("sendUpdates", Some(send.as_str())),
            (
                "conferenceDataVersion",
                has("conferenceData").then_some("1"),
            ),
            ("supportsAttachments", has("attachments").then_some("true")),
        ]);
        let url = format!(
            "{API_BASE}/calendars/{}/events/{}?{query}",
            path_segment(calendar_id),
            path_segment(event_id)
        );
        let request = Request::Send(Outgoing {
            method: Method::Patch,
            url,
            body: Some(changes.to_string()),
            if_match: Some(etag.0.clone()),
        });
        let reply = self.call(request, Repeat::NotCarriedOut).await?;
        parse_body(&reply, "patched event")
    }

    /// Deletes the event at version `etag`.
    pub async fn delete(
        &mut self,
        calendar_id: &str,
        event_id: &str,
        etag: &Etag,
        send: SendUpdates,
    ) -> Result<Deleted, ApiError> {
        let query = query_string(&[("sendUpdates", Some(send.as_str()))]);
        let url = format!(
            "{API_BASE}/calendars/{}/events/{}?{query}",
            path_segment(calendar_id),
            path_segment(event_id)
        );
        let request = Request::Send(Outgoing {
            method: Method::Delete,
            url,
            body: None,
            if_match: Some(etag.0.clone()),
        });
        match self.call(request, Repeat::NotCarriedOut).await {
            Ok(_) => Ok(Deleted::Now),
            // 410 is Google's answer for a deleted event. A 404 is not
            // taken as done: it also means a wrong id (a miscomputed
            // instance) or a calendar out of reach, and treating that as
            // deleted would hide an event the guests still have.
            Err(ApiError::Gone) => Ok(Deleted::Already),
            // Deleting changes the etag, so deleting a deleted event is a
            // 412 too (seen live, 2026-11-16): only a live event is a
            // conflict.
            Err(ApiError::Conflict) => match self.event(calendar_id, event_id).await? {
                Some(e) if e["status"] != "cancelled" => Err(ApiError::Conflict),
                _ => Ok(Deleted::Already),
            },
            Err(e) => Err(e),
        }
    }

    /// Moves the event at version `etag` to the calendar `destination`
    /// (`events.move`); the organiser becomes that calendar. Returns the
    /// event as the destination has it: the etag in `move`'s own answer
    /// is not the one the destination accepts next (seen live,
    /// 2026-11-16), so the event is read back from there.
    pub async fn move_event(
        &mut self,
        calendar_id: &str,
        event_id: &str,
        etag: &Etag,
        destination: &str,
        send: SendUpdates,
    ) -> Result<Value, ApiError> {
        let query = query_string(&[
            ("destination", Some(destination)),
            ("sendUpdates", Some(send.as_str())),
        ]);
        let url = format!(
            "{API_BASE}/calendars/{}/events/{}/move?{query}",
            path_segment(calendar_id),
            path_segment(event_id)
        );
        let request = Request::Send(Outgoing {
            method: Method::Post,
            url,
            body: None,
            if_match: Some(etag.0.clone()),
        });
        let reply = self.call(request, Repeat::NotCarriedOut).await?;
        let moved: Value = parse_body(&reply, "moved event")?;
        Ok(self.event(destination, event_id).await?.unwrap_or(moved))
    }
}

/// What `calendarList.insert` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listed {
    /// The calendar is in the list now.
    Added,
    /// It already was (Google answers 409): nothing changed.
    Already,
}

impl<T: Transport, C: Credentials> CalendarApi<T, C> {
    /// Adds the calendar `calendar_id` (a colleague's address, a shared
    /// calendar's id) to the account's calendar list: what "Other
    /// calendars → Subscribe" does in Google Calendar. Adding one already
    /// in the list is not an error. Nobody is told.
    pub async fn list_insert(&mut self, calendar_id: &str) -> Result<Listed, ApiError> {
        let request = Request::Send(Outgoing {
            method: Method::Post,
            url: format!("{API_BASE}/users/me/calendarList"),
            body: Some(json!({ "id": calendar_id }).to_string()),
            if_match: None,
        });
        match self.call(request, Repeat::Throttled).await {
            Ok(_) => Ok(Listed::Added),
            Err(ApiError::Google { status: 409, .. }) => Ok(Listed::Already),
            Err(e) => Err(e),
        }
    }

    /// Sets the reminders events of calendar `calendar_id` get by default
    /// (`defaultReminders`: `[{"method": "popup", "minutes": 10}, …]`) in
    /// the account's calendar list. Carries the entry's `etag` when it is
    /// known: a changed entry is a conflict for the user to look at.
    /// Nobody is told; the events themselves are untouched.
    pub async fn list_default_reminders(
        &mut self,
        calendar_id: &str,
        reminders: &Value,
        etag: Option<&Etag>,
    ) -> Result<Value, ApiError> {
        let request = Request::Send(Outgoing {
            method: Method::Patch,
            url: format!(
                "{API_BASE}/users/me/calendarList/{}",
                path_segment(calendar_id)
            ),
            body: Some(json!({ "defaultReminders": reminders }).to_string()),
            if_match: etag.map(|e| e.0.clone()),
        });
        let reply = self.call(request, Repeat::NotCarriedOut).await?;
        parse_body(&reply, "calendar list entry")
    }

    /// Takes the calendar `calendar_id` out of the account's calendar list.
    /// The calendar itself, its events and its owner are untouched; the
    /// account can subscribe again. Carries the entry's `etag` when it is
    /// known: a changed entry is a conflict for the user to look at.
    pub async fn list_delete(
        &mut self,
        calendar_id: &str,
        etag: Option<&Etag>,
    ) -> Result<Deleted, ApiError> {
        let request = Request::Send(Outgoing {
            method: Method::Delete,
            url: format!(
                "{API_BASE}/users/me/calendarList/{}",
                path_segment(calendar_id)
            ),
            body: None,
            if_match: etag.map(|e| e.0.clone()),
        });
        match self.call(request, Repeat::NotCarriedOut).await {
            Ok(_) => Ok(Deleted::Now),
            Err(ApiError::Gone) => Ok(Deleted::Already),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {

    use serde_json::json;

    use super::*;
    use crate::google::scripted::{Scripted, api};

    fn error(status: u16, reason: &str) -> (u16, Value) {
        (
            status,
            json!({"error": {"code": status, "message": "scripted", "errors": [{"reason": reason}]}}),
        )
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        async_io::block_on(f)
    }

    const CAL: &str = "c_test@group.calendar.google.com";
    const ID: &str = "abcdefghij0123456789uv";

    #[test]
    fn a_change_of_the_call_or_the_links_says_so_in_the_query() {
        let google = Scripted::new(vec![(200, json!({"id": ID})), (200, json!({"id": ID}))]);
        let mut api = api(&google);
        let v = Etag("\"1\"".into());
        block_on(api.patch(
            CAL,
            ID,
            &v,
            &json!({"conferenceData": null}),
            SendUpdates::None,
        ))
        .unwrap();
        block_on(api.patch(CAL, ID, &v, &json!({"summary": "x"}), SendUpdates::All)).unwrap();
        let sent = google.sent.lock().unwrap();
        assert!(
            sent[0].url.contains("conferenceDataVersion=1"),
            "{}",
            sent[0].url
        );
        assert!(!sent[0].url.contains("supportsAttachments"));
        assert!(!sent[1].url.contains("conferenceDataVersion"));
        assert!(sent[1].url.contains("sendUpdates=all"));
    }

    #[test]
    fn an_insert_with_files_says_so() {
        let google = Scripted::new(vec![(200, json!({"id": ID})), (200, json!({"id": ID}))]);
        let mut api = api(&google);
        let files = json!({"summary": "x", "attachments": [{"fileUrl": "u"}]});
        block_on(api.insert(CAL, ID, &files, SendUpdates::None)).unwrap();
        block_on(api.insert(CAL, ID, &json!({"summary": "x"}), SendUpdates::None)).unwrap();
        let sent = google.sent.lock().unwrap();
        assert!(sent[0].url.contains("supportsAttachments=true"));
        assert!(!sent[1].url.contains("supportsAttachments"));
    }

    #[test]
    fn the_calendar_list_takes_and_gives_back_a_calendar() {
        let google = Scripted::new(vec![
            (200, json!({"id": CAL})),
            error(409, "duplicate"),
            (204, json!({})),
        ]);
        let mut api = api(&google);
        assert_eq!(block_on(api.list_insert(CAL)).unwrap(), Listed::Added);
        assert_eq!(block_on(api.list_insert(CAL)).unwrap(), Listed::Already);
        let etag = Etag("\"7\"".into());
        assert_eq!(
            block_on(api.list_delete(CAL, Some(&etag))).unwrap(),
            Deleted::Now
        );
        let sent = google.sent.lock().unwrap();
        assert!(
            sent[0].url.ends_with("/users/me/calendarList"),
            "{}",
            sent[0].url
        );
        assert!(sent[0].body.as_deref().unwrap().contains(CAL));
        assert!(
            sent[2]
                .url
                .contains("/users/me/calendarList/c_test@group.calendar.google.com"),
            "{}",
            sent[2].url
        );
        assert_eq!(sent[2].if_match.as_deref(), Some("\"7\""));
    }

    #[test]
    fn a_calendars_default_reminders_are_patched_against_its_version() {
        let google = Scripted::new(vec![
            (
                200,
                json!({"id": CAL, "defaultReminders": [{"method": "popup", "minutes": 10}]}),
            ),
            error(412, "conditionNotMet"),
        ]);
        let mut api = api(&google);
        let reminders = json!([{"method": "popup", "minutes": 10}]);
        let etag = Etag("\"3\"".into());
        let entry = block_on(api.list_default_reminders(CAL, &reminders, Some(&etag))).unwrap();
        assert_eq!(entry["defaultReminders"], reminders);
        assert!(matches!(
            block_on(api.list_default_reminders(CAL, &reminders, Some(&etag))),
            Err(ApiError::Conflict)
        ));
        let sent = google.sent.lock().unwrap();
        assert_eq!(sent.len(), 2, "a conflict is not repeated");
        assert!(
            sent[0]
                .url
                .ends_with("/users/me/calendarList/c_test@group.calendar.google.com")
        );
        assert_eq!(sent[0].if_match.as_deref(), Some("\"3\""));
        assert_eq!(
            sent[0].body.as_deref(),
            Some(r#"{"defaultReminders":[{"method":"popup","minutes":10}]}"#)
        );
    }

    #[test]
    fn event_ids_are_base32hex_and_valid() {
        let id = new_event_id().unwrap();
        assert_eq!(id.len(), 26);
        assert!(is_valid_event_id(&id), "{id}");
        assert_ne!(id, new_event_id().unwrap());
        assert_eq!(base32hex(&[0xff]), "vs");
        assert!(!is_valid_event_id("abcd"), "too short");
        assert!(!is_valid_event_id("abcdefgw"), "w is not base32hex");
        assert!(!is_valid_event_id("ABCDEFGH"));
    }

    #[test]
    fn an_insert_sends_its_id_and_says_whom_to_tell() {
        let google = Scripted::new(vec![(200, json!({"id": ID, "etag": "\"1\""}))]);
        let event =
            block_on(api(&google).insert(CAL, ID, &json!({"summary": "x"}), SendUpdates::None))
                .unwrap();
        assert_eq!(Etag::of(&event), Some(Etag("\"1\"".into())));
        let sent = google.sent.lock().unwrap();
        assert_eq!(sent[0].method, Method::Post);
        assert!(
            sent[0].url.ends_with("/events?sendUpdates=none"),
            "{}",
            sent[0].url
        );
        let body: Value = serde_json::from_str(sent[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["id"], ID);
        assert_eq!(body["summary"], "x");
        assert_eq!(sent[0].if_match, None);
    }

    #[test]
    fn an_insert_repeated_after_a_lost_answer_returns_the_first_event() {
        // 503 (the first attempt may have gone through), then 409 on the
        // repeat: the event is fetched, not created twice.
        let google = Scripted::new(vec![
            error(503, "backendError"),
            error(409, "duplicate"),
            (
                200,
                json!({"id": ID, "status": "confirmed", "etag": "\"1\""}),
            ),
        ]);
        let event = block_on(api(&google).insert(CAL, ID, &json!({}), SendUpdates::None)).unwrap();
        assert_eq!(event["id"], ID);
        assert_eq!(google.sent.lock().unwrap().len(), 2);
        assert_eq!(google.gets.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_insert_refuses_an_id_google_would_not_take() {
        let google = Scripted::new(vec![]);
        assert!(matches!(
            block_on(api(&google).insert(CAL, "Not-An-Id", &json!({}), SendUpdates::None)),
            Err(ApiError::BadResponse(_))
        ));
        assert!(google.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn a_patch_carries_its_etag_and_a_412_is_a_conflict() {
        let google = Scripted::new(vec![error(412, "conditionNotMet")]);
        let result = block_on(api(&google).patch(
            CAL,
            "e1",
            &Etag("\"7\"".into()),
            &json!({"summary": "y"}),
            SendUpdates::All,
        ));
        assert!(matches!(result, Err(ApiError::Conflict)));
        let sent = google.sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "a conflict is never retried");
        assert_eq!(sent[0].method, Method::Patch);
        assert_eq!(sent[0].if_match.as_deref(), Some("\"7\""));
        assert!(sent[0].url.ends_with("/events/e1?sendUpdates=all"));
    }

    #[test]
    fn a_patch_is_repeated_after_throttling_but_not_after_a_server_error() {
        let google = Scripted::new(vec![
            error(429, "rateLimitExceeded"),
            (200, json!({"id": "e1", "etag": "\"8\""})),
        ]);
        let etag = Etag("\"7\"".into());
        block_on(api(&google).patch(CAL, "e1", &etag, &json!({}), SendUpdates::None)).unwrap();
        assert_eq!(google.sent.lock().unwrap().len(), 2);

        let google = Scripted::new(vec![error(503, "backendError")]);
        let result = block_on(api(&google).patch(CAL, "e1", &etag, &json!({}), SendUpdates::None));
        assert!(matches!(result, Err(ApiError::Google { status: 503, .. })));
        assert_eq!(
            google.sent.lock().unwrap().len(),
            1,
            "it may have been applied"
        );
    }

    #[test]
    fn a_delete_of_an_event_already_gone_is_done() {
        let etag = Etag("\"7\"".into());
        let google = Scripted::new(vec![(204, json!(null)), error(410, "deleted")]);
        let mut api = api(&google);
        assert_eq!(
            block_on(api.delete(CAL, "e1", &etag, SendUpdates::None)).unwrap(),
            Deleted::Now
        );
        assert_eq!(
            block_on(api.delete(CAL, "e1", &etag, SendUpdates::None)).unwrap(),
            Deleted::Already
        );
        let sent = google.sent.lock().unwrap();
        assert_eq!(sent[0].method, Method::Delete);
        assert_eq!(sent[0].if_match.as_deref(), Some("\"7\""));
    }

    #[test]
    fn a_412_on_delete_is_a_conflict_only_while_the_event_lives() {
        let etag = Etag("\"7\"".into());
        let google = Scripted::new(vec![
            error(412, "conditionNotMet"),
            (200, json!({"id": "e1", "status": "cancelled"})),
            error(412, "conditionNotMet"),
            (200, json!({"id": "e1", "status": "confirmed"})),
        ]);
        let mut api = api(&google);
        assert_eq!(
            block_on(api.delete(CAL, "e1", &etag, SendUpdates::None)).unwrap(),
            Deleted::Already
        );
        assert!(matches!(
            block_on(api.delete(CAL, "e1", &etag, SendUpdates::None)),
            Err(ApiError::Conflict)
        ));
    }

    #[test]
    fn a_404_on_delete_is_not_success() {
        let google = Scripted::new(vec![error(404, "notFound")]);
        assert!(matches!(
            block_on(api(&google).delete(CAL, "e1", &Etag("\"7\"".into()), SendUpdates::None)),
            Err(ApiError::NotFound)
        ));
    }

    #[test]
    fn an_insert_whose_id_belongs_to_a_deleted_event_fails() {
        let google = Scripted::new(vec![
            error(409, "duplicate"),
            (200, json!({"id": ID, "status": "cancelled"})),
        ]);
        assert!(matches!(
            block_on(api(&google).insert(CAL, ID, &json!({}), SendUpdates::None)),
            Err(ApiError::IdTaken)
        ));
        assert!(matches!(
            block_on(api(&Scripted::new(vec![])).insert(CAL, ID, &json!("x"), SendUpdates::None)),
            Err(ApiError::BadResponse(_))
        ));
    }

    #[test]
    fn a_write_is_sent_again_only_after_a_401_and_a_rate_limit() {
        let google = Scripted::new(vec![
            error(401, "authError"),
            error(403, "rateLimitExceeded"),
            (204, json!(null)),
        ]);
        assert_eq!(
            block_on(api(&google).delete(CAL, "e1", &Etag("\"7\"".into()), SendUpdates::None))
                .unwrap(),
            Deleted::Now
        );
        assert_eq!(google.sent.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_move_names_its_destination_and_etag() {
        let google = Scripted::new(vec![
            (200, json!({"id": "e1", "etag": "\"8\""})),
            (200, json!({"id": "e1", "etag": "\"9\""})),
        ]);
        let moved = block_on(api(&google).move_event(
            CAL,
            "e1",
            &Etag("\"7\"".into()),
            "me@example.com",
            SendUpdates::None,
        ))
        .unwrap();
        assert_eq!(
            Etag::of(&moved),
            Some(Etag("\"9\"".into())),
            "the destination's etag"
        );
        assert!(google.gets.lock().unwrap()[0].contains("/calendars/me@example.com/events/e1"));
        let sent = google.sent.lock().unwrap();
        assert!(
            sent[0]
                .url
                .ends_with("/events/e1/move?destination=me%40example.com&sendUpdates=none"),
            "{}",
            sent[0].url
        );
        assert_eq!(sent[0].if_match.as_deref(), Some("\"7\""));
        assert_eq!(sent[0].body, None, "a move sends no body");
    }
}
