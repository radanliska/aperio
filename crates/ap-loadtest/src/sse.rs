//! One held-open event stream (`GET /api/c/{c}/events`), read the way the browser's
//! `EventSource` would: reconnect after a drop with `Last-Event-ID`, and count what arrives.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::stats::SseStats;

const STALL: Duration = Duration::from_secs(35);

fn lock(s: &Mutex<SseStats>) -> std::sync::MutexGuard<'_, SseStats> {
    s.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads frames out of `buf` (up to a blank line each) and updates the counters.
fn consume(buf: &mut Vec<u8>, stats: &Mutex<SseStats>, last_id: &mut Option<String>) -> bool {
    let mut hello = false;
    while let Some(pos) = buf.windows(2).position(|w| w == b"\n\n") {
        let frame: Vec<u8> = buf.drain(..pos + 2).collect();
        let text = String::from_utf8_lossy(&frame);
        let mut event = None;
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("event:") {
                event = Some(v.trim().to_owned());
            } else if let Some(v) = line.strip_prefix("id:") {
                *last_id = Some(v.trim().to_owned());
            }
        }
        let mut s = lock(stats);
        match event.as_deref() {
            Some("hello") => {
                s.hello += 1;
                hello = true;
            }
            Some("invalidate") => s.invalidate += 1,
            Some("change") => s.change += 1,
            Some("reset") => s.reset += 1,
            Some("error") => s.error += 1,
            Some(_) => {}
            None => s.keepalive += 1,
        }
    }
    hello
}

/// Holds a stream open until `end`, reopening it after every drop. The counters live in `stats`
/// so they survive when the task is aborted (the user moved to another cluster).
pub async fn run(
    client: reqwest::Client,
    url: String,
    cookie: Option<String>,
    end: Instant,
    stats: Arc<Mutex<SseStats>>,
) {
    let mut last_id: Option<String> = None;
    let mut first = true;
    while Instant::now() < end {
        if !first {
            lock(&stats).reconnects += 1;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        first = false;
        let started = Instant::now();
        let mut rb = client.get(&url).header("accept", "text/event-stream");
        if let Some(c) = &cookie {
            rb = rb.header("cookie", c);
        }
        if let Some(id) = &last_id {
            rb = rb.header("last-event-id", id);
        }
        let mut resp = match rb.send().await {
            Ok(r) => r,
            Err(_) => {
                *lock(&stats).refused.entry(0).or_insert(0) += 1;
                continue;
            }
        };
        if resp.status() != 200 {
            *lock(&stats)
                .refused
                .entry(resp.status().as_u16())
                .or_insert(0) += 1;
            // The server says when to come back (`Retry-After`); a stream that cannot open
            // is retried then instead of every second.
            let wait = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(1);
            tokio::time::sleep(Duration::from_secs(wait.clamp(1, 30))).await;
            continue;
        }
        lock(&stats).opened += 1;
        let mut buf = Vec::new();
        let mut last_rx = Instant::now();
        let mut stalled = Duration::ZERO;
        let mut saw_hello = false;
        loop {
            let chunk = tokio::select! {
                c = tokio::time::timeout(STALL, resp.chunk()) => c,
                () = tokio::time::sleep_until(end.into()) => return,
            };
            match chunk {
                Ok(Ok(Some(bytes))) => {
                    let gap = last_rx.elapsed();
                    last_rx = Instant::now();
                    stalled = Duration::ZERO;
                    {
                        let mut s = lock(&stats);
                        s.bytes += bytes.len() as u64;
                        s.max_gap_ms = s
                            .max_gap_ms
                            .max(gap.as_millis().min(u128::from(u32::MAX)) as u32);
                    }
                    buf.extend_from_slice(&bytes);
                    if consume(&mut buf, &stats, &mut last_id) && !saw_hello {
                        saw_hello = true;
                        let us = started.elapsed().as_micros().min(u128::from(u32::MAX)) as u32;
                        lock(&stats).hello_us.push(us);
                    }
                }
                Ok(Ok(None)) | Ok(Err(_)) => {
                    lock(&stats).drops += 1;
                    break;
                }
                Err(_) => {
                    stalled += STALL;
                    let mut s = lock(&stats);
                    s.stalls += 1;
                    // Two keepalives missed in a row: a browser would not wait any longer.
                    if stalled >= 2 * STALL {
                        s.drops += 1;
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_counted_across_chunk_boundaries() {
        let stats = Mutex::new(SseStats::default());
        let mut id = None;
        let mut buf = b"event: hello\ndata: {}\n\n: keepal".to_vec();
        assert!(consume(&mut buf, &stats, &mut id));
        buf.extend_from_slice(b"ive\n\nevent: invalidate\nid: 7\ndata: {}\n\n");
        assert!(!consume(&mut buf, &stats, &mut id));
        let s = lock(&stats);
        assert_eq!((s.hello, s.keepalive, s.invalidate), (1, 1, 1));
        assert_eq!(id.as_deref(), Some("7"));
    }
}
