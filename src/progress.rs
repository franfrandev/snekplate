//! Work-done progress for compiler checks, for clients that support it.
use lsp_server::{Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

enum State {
    Idle,
    /// Waiting for the client to accept the token.
    Creating(RequestId),
    /// The token is accepted but no progress has begun on it.
    Created,
    /// Progress is showing this message.
    Active(String),
}

pub struct Progress {
    supported: bool,
    state: State,
    count: u32,
}

impl Progress {
    pub fn new(init: &Value) -> Self {
        Progress {
            supported: init.pointer("/capabilities/window/workDoneProgress")
                == Some(&Value::Bool(true)),
            state: State::Idle,
            count: 0,
        }
    }

    fn token(&self) -> String {
        format!("snekplate/check/{}", self.count)
    }

    fn notify(&self, value: Value) -> Message {
        Message::Notification(Notification::new(
            "$/progress".into(),
            json!({"token": self.token(), "value": value}),
        ))
    }

    /// Returns the messages that bring the client's indicator to `message`,
    /// or that end it when `message` is None.
    pub fn show(&mut self, message: Option<String>) -> Option<Message> {
        if !self.supported {
            return None;
        }
        match (&self.state, message) {
            (State::Idle, Some(_)) => {
                self.count += 1;
                // String ids keep these apart from the numeric refresh ids.
                let id = RequestId::from(format!("snekplate/progress/{}", self.count));
                self.state = State::Creating(id.clone());
                Some(Message::Request(Request::new(
                    id,
                    "window/workDoneProgress/create".into(),
                    json!({"token": self.token()}),
                )))
            }
            (State::Created, Some(m)) => {
                let begin = self.notify(json!({
                    "kind": "begin", "title": "Vyper", "message": m, "cancellable": false
                }));
                self.state = State::Active(m);
                Some(begin)
            }
            (State::Active(old), Some(m)) if *old != m => {
                let report = self.notify(json!({"kind": "report", "message": m}));
                self.state = State::Active(m);
                Some(report)
            }
            (State::Active(_), None) => {
                let end = self.notify(json!({"kind": "end"}));
                self.state = State::Idle;
                Some(end)
            }
            _ => None,
        }
    }

    /// Accepts the client's answer to a token request. A refusal turns
    /// progress off for the session.
    pub fn response(&mut self, r: &Response) {
        if matches!(&self.state, State::Creating(id) if *id == r.id) {
            self.supported &= r.error.is_none();
            self.state = if self.supported {
                State::Created
            } else {
                State::Idle
            };
        }
    }
}
