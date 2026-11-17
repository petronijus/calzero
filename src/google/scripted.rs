//! A scripted Google for the API tests: answers in order, logs every
//! request.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use super::{CalendarApi, Credentials, Outgoing, Response, RetryPolicy, Transport, test_token};
use crate::auth::{self, AccessToken};

/// Answers in order; every request is logged.
#[derive(Default)]
pub(crate) struct Scripted {
    replies: Mutex<VecDeque<Response>>,
    pub(crate) sent: Mutex<Vec<Outgoing>>,
    pub(crate) gets: Mutex<Vec<String>>,
}

impl Scripted {
    pub(crate) fn new(replies: Vec<(u16, Value)>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(
                replies
                    .into_iter()
                    .map(|(status, body)| Response {
                        status,
                        body: body.to_string(),
                        retry_after: None,
                    })
                    .collect(),
            ),
            ..Self::default()
        })
    }

    fn next(&self) -> Response {
        self.replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("no answer scripted")
    }
}

impl Transport for Arc<Scripted> {
    async fn get(&self, url: String, _: String) -> Result<Response, ureq::Error> {
        self.gets.lock().unwrap().push(url);
        Ok(self.next())
    }

    async fn send(&self, request: Outgoing, _: String) -> Result<Response, ureq::Error> {
        self.sent.lock().unwrap().push(request);
        Ok(self.next())
    }
}

pub(crate) struct Token;

impl Credentials for Token {
    async fn access_token(&mut self, _: bool) -> Result<AccessToken, auth::Error> {
        Ok(test_token("t"))
    }
}

pub(crate) fn api(google: &Arc<Scripted>) -> CalendarApi<Arc<Scripted>, Token> {
    CalendarApi::new(Arc::clone(google), Token).with_retry(RetryPolicy::IMMEDIATE)
}
