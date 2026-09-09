//! Graceful shutdown (ARCHITECTURE 5.5, 5.6): SIGTERM must end event streams, let a running bulk
//! operation finish its current batch, and exit within the deadline, instead of waiting for
//! open streams forever.
//!
//! The servers here are real: the `serve::run` function on a TCP port, and the compiled
//! `ap-server` binary receiving a real SIGTERM. Clients are raw TCP sockets.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ap_server::devauth::DevAuthProvider;
use ap_server::serve::{self, Outcome};
use common::{config, start_mock_state, state_with};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

struct Server {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<std::io::Result<Outcome>>,
}

impl Server {
    async fn start(mock_url: &str, grace: Duration) -> Self {
        let state = state_with(config(mock_url, ""), Arc::new(DevAuthProvider));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (stop, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(serve::run(
            listener,
            state,
            async move {
                let _ = rx.await;
            },
            grace,
        ));
        Self {
            addr,
            stop: Some(stop),
            task,
        }
    }

    /// Sends the shutdown signal.
    fn shutdown(&mut self) {
        let _ = self.stop.take().expect("shutdown once").send(());
    }

    /// The outcome of `serve::run`, waiting at most `within`.
    async fn finished(self, within: Duration) -> (Outcome, Duration) {
        let started = Instant::now();
        let outcome = tokio::time::timeout(within, self.task)
            .await
            .expect("serve::run did not return in time")
            .expect("join")
            .expect("serve io");
        (outcome, started.elapsed())
    }
}

/// An open connection: what was read after the header block so far.
struct Conn {
    stream: TcpStream,
    status: u16,
    head: String,
    body: Vec<u8>,
}

async fn open(addr: SocketAddr, request: &str) -> Conn {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut buf = Vec::new();
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let mut chunk = [0u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
            .await
            .expect("response head in time")
            .expect("read");
        assert!(n > 0, "connection closed before the response head");
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status");
    Conn {
        stream,
        status,
        head,
        body: buf[end + 4..].to_vec(),
    }
}

impl Conn {
    /// Reads until `needle` is in the body so far.
    async fn read_until(&mut self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !String::from_utf8_lossy(&self.body).contains(needle) {
            let left = deadline.saturating_duration_since(Instant::now());
            let mut chunk = [0u8; 4096];
            let n = tokio::time::timeout(left, self.stream.read(&mut chunk))
                .await
                .unwrap_or_else(|_| panic!("no {needle:?} in time; got {:?}", self.text()))
                .expect("read");
            assert!(n > 0, "closed before {needle:?}; got {:?}", self.text());
            self.body.extend_from_slice(&chunk[..n]);
        }
    }

    /// True when the peer closed the connection within `within` (everything is collected).
    async fn closed_within(&mut self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let mut chunk = [0u8; 4096];
            match tokio::time::timeout(left, self.stream.read(&mut chunk)).await {
                Err(_) => return false,
                Ok(Ok(0)) | Ok(Err(_)) => return true,
                Ok(Ok(n)) => self.body.extend_from_slice(&chunk[..n]),
            }
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

async fn login(addr: SocketAddr) -> String {
    let body = json!({"username": "alice", "password": "x"}).to_string();
    let mut conn = open(
        addr,
        &format!(
            "POST /api/auth/login HTTP/1.1\r\nhost: t\r\nconnection: close\r\n\
             x-requested-with: aperio\r\ncontent-type: application/json\r\n\
             content-length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(conn.status, 200, "{}", conn.head);
    let _ = conn.closed_within(Duration::from_secs(5)).await;
    conn.head
        .lines()
        .find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.eq_ignore_ascii_case("set-cookie")
                .then(|| value.trim().split(';').next().unwrap_or("").to_owned())
        })
        .expect("session cookie")
}

async fn open_events(addr: SocketAddr, cookie: &str) -> Conn {
    let mut conn = open(
        addr,
        &format!("GET /api/c/mock/events HTTP/1.1\r\nhost: t\r\ncookie: {cookie}\r\n\r\n"),
    )
    .await;
    assert_eq!(conn.status, 200, "{}", conn.head);
    conn.read_until("event: hello").await;
    conn
}

#[tokio::test]
async fn shutdown_closes_event_streams_and_returns_quickly() {
    let (url, _mock) = start_mock_state(50, 4, None).await;
    let mut server = Server::start(&url, Duration::from_secs(10)).await;
    let cookie = login(server.addr).await;
    let mut streams = Vec::new();
    for _ in 0..3 {
        streams.push(open_events(server.addr, &cookie).await);
    }
    let addr = server.addr;

    server.shutdown();
    for (i, stream) in streams.iter_mut().enumerate() {
        assert!(
            stream.closed_within(Duration::from_secs(3)).await,
            "stream {i} still open after shutdown"
        );
    }
    let (outcome, took) = server.finished(Duration::from_secs(5)).await;
    assert_eq!(outcome, Outcome::Clean);
    assert!(took < Duration::from_secs(3), "took {took:?}");
    // The listener is gone: nobody can connect to the old process any more.
    assert!(TcpStream::connect(addr).await.is_err());
}

#[tokio::test]
async fn a_stuck_request_is_cut_at_the_deadline() {
    let (url, _mock) = start_mock_state(20, 2, None).await;
    let mut server = Server::start(&url, Duration::from_millis(400)).await;
    let cookie = login(server.addr).await;
    let mut events = open_events(server.addr, &cookie).await;

    // A request that announces a body and never sends it: the handler waits forever.
    let mut stuck = TcpStream::connect(server.addr).await.expect("connect");
    stuck
        .write_all(
            b"POST /api/auth/login HTTP/1.1\r\nhost: t\r\nx-requested-with: aperio\r\n\
              content-type: application/json\r\ncontent-length: 100\r\n\r\n{\"user",
        )
        .await
        .expect("write");
    tokio::time::sleep(Duration::from_millis(200)).await;

    server.shutdown();
    assert!(events.closed_within(Duration::from_secs(3)).await);
    let (outcome, took) = server.finished(Duration::from_secs(5)).await;
    assert_eq!(outcome, Outcome::TimedOut);
    assert!(
        took >= Duration::from_millis(300) && took < Duration::from_secs(2),
        "took {took:?}"
    );
}

#[tokio::test]
async fn a_bulk_operation_ends_after_its_running_batches_with_a_complete_result() {
    let (url, mock) = start_mock_state(60, 4, None).await;
    mock.mutate(|c| {
        for i in 0..120 {
            c.add_index(&format!("{}-{i:03}", "s".repeat(180)), 1, 0);
        }
    });
    let names: Vec<String> = mock
        .snapshot()
        .indices
        .iter()
        .filter(|i| i.name.starts_with("ssss"))
        .map(|i| i.name.clone())
        .collect();
    assert_eq!(names.len(), 120);
    // About 6 names per batch, so around 20 batches; each write takes 300 ms.
    mock.faults().set_delay(Duration::from_millis(300));
    mock.faults().clear_log();

    let mut server = Server::start(&url, Duration::from_secs(10)).await;
    let cookie = login(server.addr).await;
    let body = json!({"action": "refresh", "target": {"names": names}}).to_string();
    let mut ops = open(
        server.addr,
        &format!(
            "POST /api/c/mock/indices/ops HTTP/1.1\r\nhost: t\r\ncookie: {cookie}\r\n\
             x-requested-with: aperio\r\ncontent-type: application/json\r\n\
             content-length: {}\r\n\r\n{body}",
            body.len()
        ),
    )
    .await;
    assert_eq!(ops.status, 200, "{}", ops.head);
    ops.read_until("\"type\":\"progress\"").await;
    // Let the first batches get going, then shut down.
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.shutdown();

    assert!(
        ops.closed_within(Duration::from_secs(5)).await,
        "the operation stream must end after its current batches"
    );
    let (outcome, took) = server.finished(Duration::from_secs(5)).await;
    assert_eq!(outcome, Outcome::Clean);
    assert!(took < Duration::from_secs(3), "took {took:?}");

    // The body is chunked: take the JSON lines out of it.
    let lines: Vec<Value> = ops
        .text()
        .lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str(l).expect("ndjson line"))
        .collect();
    let result = lines.last().expect("lines");
    assert_eq!(result["type"], "result", "{lines:?}");
    let failed = result["failed"].as_array().expect("failed");
    let done = result["done"].as_u64().expect("done");
    assert!(done > 0, "the running batches finished and counted");
    assert_eq!(
        done as usize + failed.len(),
        120,
        "every index is accounted for"
    );
    assert!(
        failed
            .iter()
            .all(|f| f["status"] == 503 && f["reason"].as_str().unwrap().contains("shutting down")),
        "{failed:?}"
    );
    let writes = mock.faults().write_requests().len();
    assert!(
        (1..=8).contains(&writes),
        "no new batch after the signal: {writes} writes of ~20"
    );
}

#[tokio::test]
async fn sigterm_stops_the_real_binary_within_the_deadline() {
    let (url, _mock) = start_mock_state(30, 3, None).await;
    // A free port: bind, note, release.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("probe")
        .local_addr()
        .expect("addr")
        .port();
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("ap.toml");
    std::fs::write(
        &config_path,
        format!("[[clusters]]\nid = \"mock\"\nname = \"Mock\"\nurl = \"{url}\"\n"),
    )
    .expect("config");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ap-server"))
        .args(["--dev-auth", "--insecure-cookies", "--listen"])
        .arg(format!("127.0.0.1:{port}"))
        .arg("--config")
        .arg(&config_path)
        .env_remove("APERIO_SESSION_KEY")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn ap-server");
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let up = Instant::now();
    while TcpStream::connect(addr).await.is_err() {
        assert!(
            up.elapsed() < Duration::from_secs(20),
            "server did not start"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let cookie = login(addr).await;
    let mut streams = vec![
        open_events(addr, &cookie).await,
        open_events(addr, &cookie).await,
    ];

    let signalled = Instant::now();
    let status = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill");
    assert!(status.success());
    let exit = loop {
        if let Some(exit) = child.try_wait().expect("wait") {
            break exit;
        }
        if signalled.elapsed() > Duration::from_secs(12) {
            let _ = child.kill();
            panic!("ap-server did not exit within the deadline after SIGTERM");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(exit.success(), "{exit:?}");
    assert!(
        signalled.elapsed() < Duration::from_secs(5),
        "exit took {:?}; with only event streams open it must be quick",
        signalled.elapsed()
    );
    for stream in &mut streams {
        assert!(stream.closed_within(Duration::from_secs(1)).await);
    }
}
