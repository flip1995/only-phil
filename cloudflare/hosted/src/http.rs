//! Requests from `js/worker.js`, and the answers it sends.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::db::DbError;

const NO_TABLES: &str = "This isn't ready yet: start the new only-phil on the PC once.";

#[derive(Deserialize)]
pub struct Request {
    pub method: String,
    /// `https://host`.
    pub origin: String,
    pub path: String,
    /// With its `?`.
    pub query: String,
    /// Names in lower case.
    pub headers: std::collections::HashMap<String, String>,
    pub body: String,
}

impl Request {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    pub fn cookie(&self, name: &str) -> &str {
        let cookies = self.header("cookie").split(';');
        let mut pairs = cookies.filter_map(|c| c.trim().split_once('='));
        pairs
            .find(|(n, _)| *n == name)
            .map_or("", |(_, value)| value)
    }

    /// A value in the address (numbers and flags only: nothing is decoded).
    pub fn parameter(&self, name: &str) -> &str {
        let query = self.query.trim_start_matches('?').split('&');
        let mut pairs = query.filter_map(|p| p.split_once('='));
        pairs
            .find(|(n, _)| *n == name)
            .map_or("", |(_, value)| value)
    }

    /// The visitor's address.
    pub fn ip(&self) -> &str {
        match self.header("cf-connecting-ip") {
            "" => "unknown",
            ip => ip,
        }
    }

    /// The JSON sent along; Null: none, or unreadable.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_default()
    }
}

pub enum Body {
    Text(String),
    /// One of the built-in files, by its path.
    File(String),
}

pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Body,
}

impl Answer {
    pub fn new(status: u16, kind: &str, body: Body) -> Self {
        Self {
            status,
            headers: vec![("content-type", kind.into())],
            body,
        }
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    /// Sets a cookie; `seconds` 0 removes it.
    pub fn cookie(self, name: &str, value: &str, seconds: u64) -> Self {
        let flags = "Path=/; HttpOnly; Secure; SameSite=Strict";
        self.header(
            "set-cookie",
            format!("{name}={value}; {flags}; Max-Age={seconds}"),
        )
    }

    /// `[status, [name, value, …], text or path, whether it's a path]`.
    pub fn into_js(self) -> js_sys::Array {
        let headers = js_sys::Array::new();
        for (name, value) in self.headers {
            headers.push(&name.into());
            headers.push(&value.into());
        }
        let (body, is_file) = match self.body {
            Body::Text(text) => (text, false),
            Body::File(path) => (path, true),
        };
        js_sys::Array::of4(&self.status.into(), &headers, &body.into(), &is_file.into())
    }
}

pub fn empty(status: u16) -> Answer {
    Answer {
        status,
        headers: Vec::new(),
        body: Body::Text(String::new()),
    }
}

fn with_status(status: u16, body: &Value) -> Answer {
    Answer::new(status, "application/json", Body::Text(body.to_string()))
        .header("cache-control", "no-store")
}

pub fn json(body: Value) -> Answer {
    with_status(200, &body)
}

/// Why something didn't work, as the pages expect it.
pub fn problem(status: u16, message: &str) -> Answer {
    with_status(status, &serde_json::json!({ "error": message }))
}

/// A problem with more to say.
pub fn problem_with(status: u16, body: &Value) -> Answer {
    with_status(status, body)
}

/// What the page sent as `T`, or the refusal.
pub fn read<T: DeserializeOwned>(body: &str) -> Result<T, Answer> {
    serde_json::from_str(body).map_err(|_| problem(400, "That request isn't valid."))
}

/// The answer to a change by the app's code.
pub fn done(result: Result<(), String>) -> Answer {
    match result {
        Ok(()) => json(serde_json::json!({ "ok": true })),
        Err(e) if crate::db::tables_missing(&e) => problem(503, NO_TABLES),
        Err(e) => problem(400, &e),
    }
}

/// The answer to a question, by the app's code.
pub fn shown(result: Result<Value, DbError>) -> Answer {
    match result {
        Ok(value) => json(value),
        Err(e) => failed(&e),
    }
}

pub fn failed(e: &DbError) -> Answer {
    match e.tables_missing() {
        true => problem(503, NO_TABLES),
        false => {
            tracing::error!("{e}");
            problem(503, crate::NO_DATABASE)
        }
    }
}
