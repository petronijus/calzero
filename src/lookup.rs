//! Reads about people while the user types or looks: guest suggestions,
//! free/busy and teammates' calendars, apart from the poller.
//!
//! The poller carries out its steps one after another, and a pass can
//! take a second; a suggestion must not wait for one. So each account
//! has a few lookup workers of its own, each with its own
//! [`CalendarApi`] (its own access token, refreshed from the same refresh
//! token): one per People API source and one for calendar reads. A worker
//! answers the newest question of each kind and drops the ones it
//! overtook, so a fast typist costs one request per pause, not one per
//! key.
//!
//! A source the account did not grant (403), or that the account does not
//! have (a personal account's directory, 400/403), answers empty and is
//! not asked again until the worker restarts.

use async_channel::{Receiver, Sender};
use serde_json::Value;

use crate::google::{ApiError, CalendarApi, Credentials, Transport};
use crate::people::{Busy, Found, Source};

/// A question for a lookup worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The people matching `query` (search workers).
    Search { id: u64, query: String },
    /// Who `emails` are: names and photos (search workers), for an
    /// event's guests. A newer one overtakes an older one, a search does
    /// not.
    Identify { id: u64, emails: Vec<String> },
    /// When `emails` are busy between `from` and `to`, RFC 3339 (the
    /// calendar worker). `topic` names what asks: a newer question with
    /// the same topic overtakes an older one.
    FreeBusy {
        id: u64,
        topic: u32,
        emails: Vec<String>,
        from: String,
        to: String,
    },
    /// The events of someone else's calendar between `from` and `to`
    /// (the calendar worker).
    Events {
        id: u64,
        topic: u32,
        calendar_id: String,
        from: String,
        to: String,
    },
}

impl Ask {
    fn topic(&self) -> (u8, u32) {
        match self {
            Ask::Search { .. } => (0, 0),
            Ask::Identify { .. } => (3, 0),
            Ask::FreeBusy { topic, .. } => (1, *topic),
            Ask::Events { topic, .. } => (2, *topic),
        }
    }
}

/// A worker's answer, for the question numbered `id`.
#[derive(Debug, Clone)]
pub enum Answer {
    Found {
        id: u64,
        account: String,
        source: Source,
        found: Vec<Found>,
    },
    Busy {
        id: u64,
        account: String,
        result: Result<Vec<Busy>, String>,
    },
    /// The ones of an [`Ask::Identify`] this source knows.
    Identified {
        id: u64,
        people: Vec<crate::people::Person>,
    },
    /// `None`: the account may not read that calendar's events.
    Events {
        id: u64,
        account: String,
        calendar_id: String,
        result: Result<Option<Vec<Value>>, String>,
    },
}

/// What a worker serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Search(Source),
    Calendar,
}

/// The most guests one [`Ask::Identify`] looks up (one request each).
pub const IDENTIFY_MAX: usize = 30;

/// Serves `asks` for `account` with `api` until either channel closes.
pub async fn serve<T: Transport, C: Credentials>(
    account: String,
    role: Role,
    mut api: CalendarApi<T, C>,
    asks: Receiver<Ask>,
    answers: Sender<Answer>,
) {
    let mut available = true;
    // The People API wants a first, empty search to fill its cache.
    if let Role::Search(source @ (Source::Contacts | Source::OtherContacts)) = role
        && let Err(e) = api.search_people(source, "").await
    {
        available = !unavailable(&e);
    }
    let mut queue: Vec<Ask> = Vec::new();
    loop {
        if queue.is_empty() {
            match asks.recv().await {
                Ok(a) => queue.push(a),
                Err(_) => return,
            }
        }
        while let Ok(a) = asks.try_recv() {
            queue.retain(|q| q.topic() != a.topic());
            queue.push(a);
        }
        let ask = queue.remove(0);
        let answer = match (ask, role) {
            (Ask::Search { id, query }, Role::Search(source)) => {
                let found = if available && !query.trim().is_empty() {
                    match api.search_people(source, query.trim()).await {
                        Ok(f) => f,
                        Err(e) => {
                            available = !unavailable(&e);
                            Vec::new()
                        }
                    }
                } else {
                    Vec::new()
                };
                Answer::Found {
                    id,
                    account: account.clone(),
                    source,
                    found,
                }
            }
            (Ask::Identify { id, emails }, Role::Search(source)) => {
                let mut people = Vec::new();
                if available {
                    for email in emails.iter().take(IDENTIFY_MAX) {
                        match api.identify(source, email).await {
                            Ok(Some(p)) => people.push(p),
                            Ok(None) => {}
                            Err(e) => {
                                available = !unavailable(&e);
                                break;
                            }
                        }
                    }
                }
                Answer::Identified { id, people }
            }
            (
                Ask::FreeBusy {
                    id,
                    emails,
                    from,
                    to,
                    ..
                },
                Role::Calendar,
            ) => Answer::Busy {
                id,
                account: account.clone(),
                result: api
                    .free_busy(&emails, &from, &to)
                    .await
                    .map_err(|e| e.to_string()),
            },
            (
                Ask::Events {
                    id,
                    calendar_id,
                    from,
                    to,
                    ..
                },
                Role::Calendar,
            ) => Answer::Events {
                id,
                account: account.clone(),
                result: api
                    .others_events(&calendar_id, &from, &to)
                    .await
                    .map_err(|e| e.to_string()),
                calendar_id,
            },
            // A question for another kind of worker.
            _ => continue,
        };
        if answers.send(answer).await.is_err() {
            return;
        }
    }
}

/// Whether an error means the source will not answer this account.
fn unavailable(e: &ApiError) -> bool {
    matches!(
        e,
        ApiError::Forbidden { .. } | ApiError::Google { status: 400, .. } | ApiError::NotFound
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::google::scripted::{Scripted, api};

    fn found(email: &str) -> Value {
        json!({"results": [{"person": {"emailAddresses": [{"value": email}]}}]})
    }

    #[test]
    fn a_worker_answers_the_newest_search_only() {
        let google = Scripted::new(vec![
            (200, json!({})), // warm-up
            (200, found("anna@x.cz")),
        ]);
        let (ask, asks) = async_channel::unbounded();
        let (answers, answered) = async_channel::unbounded();
        for (id, q) in [(1, "a"), (2, "an"), (3, "ann")] {
            ask.try_send(Ask::Search {
                id,
                query: q.into(),
            })
            .unwrap();
        }
        drop(ask);
        async_io::block_on(serve(
            "me@x.cz".into(),
            Role::Search(Source::Contacts),
            api(&google),
            asks,
            answers,
        ));
        let all: Vec<Answer> = std::iter::from_fn(|| answered.try_recv().ok()).collect();
        assert_eq!(all.len(), 1);
        let Answer::Found { id, found, .. } = &all[0] else {
            panic!("{all:?}")
        };
        assert_eq!(*id, 3);
        assert_eq!(found[0].email, "anna@x.cz");
        let gets = google.gets.lock().unwrap().clone();
        assert!(gets[1].contains("query=ann"), "{gets:?}");
    }

    #[test]
    fn a_source_that_refuses_is_not_asked_again() {
        let google = Scripted::new(vec![(
            403,
            json!({"error": {"code": 403, "message": "no", "status": "PERMISSION_DENIED"}}),
        )]);
        let (ask, asks) = async_channel::unbounded();
        let (answers, answered) = async_channel::unbounded();
        let worker = serve(
            "me@x.cz".into(),
            Role::Search(Source::Directory),
            api(&google),
            asks,
            answers,
        );
        ask.try_send(Ask::Search {
            id: 1,
            query: "a".into(),
        })
        .unwrap();
        let run = async {
            let first = answered.recv().await.unwrap();
            ask.try_send(Ask::Search {
                id: 2,
                query: "b".into(),
            })
            .unwrap();
            let second = answered.recv().await.unwrap();
            drop(ask);
            (first, second)
        };
        let ((first, second), ()) = async_io::block_on(futures_lite::future::zip(run, worker));
        for a in [first, second] {
            let Answer::Found { found, .. } = a else {
                panic!()
            };
            assert!(found.is_empty());
        }
        assert_eq!(google.gets.lock().unwrap().len(), 1);
    }

    #[test]
    fn free_busy_questions_of_one_topic_overtake_each_other() {
        let google = Scripted::new(vec![
            (200, json!({"calendars": {"b@x.cz": {"busy": []}}})),
            (200, json!({"calendars": {"c@x.cz": {"busy": []}}})),
        ]);
        let (ask, asks) = async_channel::unbounded();
        let (answers, answered) = async_channel::unbounded();
        let fb = |id, topic, who: &str| Ask::FreeBusy {
            id,
            topic,
            emails: vec![who.into()],
            from: "2026-11-17T00:00:00Z".into(),
            to: "2026-11-18T00:00:00Z".into(),
        };
        ask.try_send(fb(1, 7, "a@x.cz")).unwrap();
        ask.try_send(fb(2, 7, "b@x.cz")).unwrap();
        ask.try_send(fb(3, 8, "c@x.cz")).unwrap();
        drop(ask);
        async_io::block_on(serve(
            "me@x.cz".into(),
            Role::Calendar,
            api(&google),
            asks,
            answers,
        ));
        let ids: Vec<u64> = std::iter::from_fn(|| answered.try_recv().ok())
            .map(|a| match a {
                Answer::Busy { id, .. } => id,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(ids, vec![2, 3]);
    }
}
