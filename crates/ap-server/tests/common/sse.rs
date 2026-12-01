//! A minimal SSE client over the in-process router: opens `GET /api/c/mock/events` and parses
//! frames as they arrive.
#![allow(dead_code)]

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

use super::Harness;

#[derive(Debug, Clone)]
pub struct Frame {
    pub event: String,
    pub id: Option<String>,
    pub data: Value,
    pub comment: Option<String>,
}

/// An open event stream.
pub struct Stream {
    body: Body,
    buf: Vec<u8>,
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
}

impl Stream {
    pub async fn open(h: &Harness, last_event_id: Option<&str>) -> Stream {
        Self::open_with(h, last_event_id, &[]).await
    }

    pub async fn open_with(
        h: &Harness,
        last_event_id: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Stream {
        Self::open_cluster(h, "mock", last_event_id, extra).await
    }

    pub async fn open_cluster(
        h: &Harness,
        cluster: &str,
        last_event_id: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Stream {
        // The tab the harness plays, as the SPA sends it.
        Self::open_at(
            h,
            &format!("/api/c/{cluster}/events"),
            h.tab.is_some(),
            last_event_id,
            extra,
        )
        .await
    }

    /// Opens `GET path_and_query` (relative to the base path) with the cookies a browser would
    /// send to it. With `tab_header` the harness's tab id goes in the header; an EventSource
    /// cannot set headers and uses the `tab` query parameter instead, which the caller puts in
    /// `path_and_query`.
    pub async fn open_at(
        h: &Harness,
        path_and_query: &str,
        tab_header: bool,
        last_event_id: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Stream {
        let mut req = Request::builder()
            .method(Method::GET)
            .uri(format!("{}{path_and_query}", h.prefix));
        // The cookies a browser would send to this path.
        if let Some(c) = h.cookie_header_for(&format!("{}{path_and_query}", h.prefix)) {
            req = req.header("cookie", c);
        }
        if let (true, Some(tab)) = (tab_header, &h.tab) {
            req = req.header("x-aperio-tab", tab);
        }
        if let Some(id) = last_event_id {
            req = req.header("last-event-id", id);
        }
        for (k, v) in extra {
            req = req.header(*k, *v);
        }
        let resp = h
            .app
            .clone()
            .oneshot(req.body(Body::empty()).expect("request"))
            .await
            .expect("response");
        let (parts, body) = resp.into_parts();
        Stream {
            body,
            buf: Vec::new(),
            status: parts.status,
            headers: parts.headers,
        }
    }

    /// The next frame, or `None` when the stream ended or `wait` passed.
    pub async fn next(&mut self, wait: Duration) -> Option<Frame> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(at) = find(&self.buf, b"\n\n") {
                let raw: Vec<u8> = self.buf.drain(..at + 2).collect();
                return Some(parse(&String::from_utf8_lossy(&raw)));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.body.frame()).await {
                Ok(Some(Ok(frame))) => {
                    if let Some(d) = frame.data_ref() {
                        self.buf.extend_from_slice(d);
                    }
                }
                _ => return None,
            }
        }
    }

    /// Skips keepalive comments.
    pub async fn next_event(&mut self, wait: Duration) -> Option<Frame> {
        let deadline = Instant::now() + wait;
        loop {
            let f = self
                .next(deadline.saturating_duration_since(Instant::now()))
                .await?;
            if f.comment.is_none() {
                return Some(f);
            }
        }
    }

    /// Frames up to and including the first one named `event`.
    pub async fn until(&mut self, event: &str, wait: Duration) -> Vec<Frame> {
        let deadline = Instant::now() + wait;
        let mut out = Vec::new();
        while let Some(f) = self
            .next_event(deadline.saturating_duration_since(Instant::now()))
            .await
        {
            let hit = f.event == event;
            out.push(f);
            if hit {
                return out;
            }
        }
        panic!("no {event:?} frame in time; got {out:?}");
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse(raw: &str) -> Frame {
    let mut f = Frame {
        event: String::new(),
        id: None,
        data: Value::Null,
        comment: None,
    };
    let mut data = String::new();
    for line in raw.lines() {
        if let Some(c) = line.strip_prefix(':') {
            f.comment = Some(c.trim().to_owned());
        } else if let Some(v) = line.strip_prefix("event:") {
            f.event = v.trim().to_owned();
        } else if let Some(v) = line.strip_prefix("id:") {
            f.id = Some(v.trim().to_owned());
        } else if let Some(v) = line.strip_prefix("data:") {
            data.push_str(v.trim_start());
        }
    }
    if !data.is_empty() {
        f.data = serde_json::from_str(&data).expect("json data");
    }
    f
}
