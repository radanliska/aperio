//! The two processes under test (the mock and the server): starting them, and sampling their
//! memory, CPU time, and open files with `ps` and `lsof`.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};

pub struct Proc {
    pub child: Child,
    pub pid: u32,
}

pub fn spawn(
    bin: &Path,
    args: &[String],
    envs: &[(&str, &str)],
    log: &Path,
) -> Result<Proc, String> {
    let out = std::fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .kill_on_drop(true);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", bin.display()))?;
    let pid = child.id().ok_or("the process ended at once")?;
    Ok(Proc { child, pid })
}

/// Waits until `url` answers 200.
pub async fn wait_ready(
    client: &reqwest::Client,
    url: &str,
    limit: Duration,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if let Ok(r) = client.get(url).send().await
            && r.status().is_success()
        {
            return Ok(());
        }
        if start.elapsed() > limit {
            return Err(format!("{url} did not answer within {limit:?}"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[derive(Clone, Copy, Default)]
pub struct ProcSample {
    /// Milliseconds since the start of the users.
    pub t_ms: u64,
    pub rss_kb: u64,
    /// CPU time of the process so far (user plus system), seconds.
    pub cpu_s: f64,
    pub fds: Option<u32>,
}

/// `[[dd-]hh:]mm:ss[.ff]` as printed by `ps -o cputime`.
fn parse_cpu_time(text: &str) -> Option<f64> {
    let (days, rest) = match text.split_once('-') {
        Some((d, r)) => (d.parse::<f64>().ok()?, r),
        None => (0.0, text),
    };
    let mut total = 0.0;
    for part in rest.split(':') {
        total = total * 60.0 + part.parse::<f64>().ok()?;
    }
    Some(days * 86400.0 + total)
}

pub async fn ps(pid: u32) -> Option<(u64, f64)> {
    let out = Command::new("ps")
        .args(["-o", "rss=,cputime=", "-p", &pid.to_string()])
        .output()
        .await
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let mut it = text.split_whitespace();
    let rss = it.next()?.parse().ok()?;
    let cpu = parse_cpu_time(it.next()?)?;
    Some((rss, cpu))
}

/// Open file descriptors of a process (Linux: `/proc`, otherwise `lsof`).
pub async fn open_fds(pid: u32) -> Option<u32> {
    if let Ok(dir) = std::fs::read_dir(format!("/proc/{pid}/fd")) {
        return Some(dir.count() as u32);
    }
    let out = Command::new("lsof")
        .args(["-n", "-P", "-p", &pid.to_string()])
        .output()
        .await
        .ok()?;
    let lines = String::from_utf8_lossy(&out.stdout).lines().count();
    Some(lines.saturating_sub(1) as u32)
}

pub async fn sample_once(pid: u32) -> ProcSample {
    let (rss_kb, cpu_s) = ps(pid).await.unwrap_or_default();
    ProcSample {
        t_ms: 0,
        rss_kb,
        cpu_s,
        fds: open_fds(pid).await,
    }
}

/// Samples `ps` every second and the open files every fifth second until `stop`.
pub async fn sample_loop(pid: u32, t0: Instant, stop: Arc<AtomicBool>) -> Vec<ProcSample> {
    let mut out = Vec::new();
    let mut tick = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let t_ms = t0.elapsed().as_millis() as u64;
        if let Some((rss_kb, cpu_s)) = ps(pid).await {
            let fds = if tick.is_multiple_of(5) {
                open_fds(pid).await
            } else {
                None
            };
            out.push(ProcSample {
                t_ms,
                rss_kb,
                cpu_s,
                fds,
            });
        }
        tick += 1;
        tokio::time::sleep(Duration::from_millis(1000)).await;
    }
    out
}

/// What the samples of one process say about a window of the run.
pub struct Usage {
    pub rss_peak_mb: f64,
    pub rss_avg_mb: f64,
    pub cpu_avg_pct: f64,
    pub cpu_peak_pct: f64,
    pub fds_max: u32,
}

pub fn usage(samples: &[ProcSample], from_ms: u64, to_ms: u64) -> Usage {
    let window: Vec<&ProcSample> = samples
        .iter()
        .filter(|s| s.t_ms >= from_ms && s.t_ms <= to_ms)
        .collect();
    let mb = |kb: u64| kb as f64 / 1024.0;
    let rss_peak_mb = samples.iter().map(|s| mb(s.rss_kb)).fold(0.0, f64::max);
    let rss_avg_mb = if window.is_empty() {
        0.0
    } else {
        window.iter().map(|s| mb(s.rss_kb)).sum::<f64>() / window.len() as f64
    };
    let (cpu_avg_pct, cpu_peak_pct) = match (window.first(), window.last()) {
        (Some(a), Some(b)) if b.t_ms > a.t_ms => {
            let avg = (b.cpu_s - a.cpu_s) / ((b.t_ms - a.t_ms) as f64 / 1000.0) * 100.0;
            let peak = window
                .windows(2)
                .filter(|w| w[1].t_ms > w[0].t_ms)
                .map(|w| {
                    (w[1].cpu_s - w[0].cpu_s) / ((w[1].t_ms - w[0].t_ms) as f64 / 1000.0) * 100.0
                })
                .fold(0.0, f64::max);
            (avg, peak)
        }
        _ => (0.0, 0.0),
    };
    Usage {
        rss_peak_mb,
        rss_avg_mb,
        cpu_avg_pct,
        cpu_peak_pct,
        fds_max: samples.iter().filter_map(|s| s.fds).max().unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_time_formats() {
        assert_eq!(parse_cpu_time("0:03.45"), Some(3.45));
        assert_eq!(parse_cpu_time("01:02:03"), Some(3723.0));
        assert_eq!(parse_cpu_time("1-00:00:01"), Some(86401.0));
        assert_eq!(parse_cpu_time("x"), None);
    }

    #[test]
    fn usage_of_a_window() {
        let s = |t_ms, rss_kb, cpu_s| ProcSample {
            t_ms,
            rss_kb,
            cpu_s,
            fds: None,
        };
        let samples = [s(0, 1024, 0.0), s(1000, 2048, 0.5), s(2000, 4096, 2.5)];
        let u = usage(&samples, 1000, 2000);
        assert_eq!(u.rss_peak_mb, 4.0);
        assert_eq!(u.rss_avg_mb, 3.0);
        assert!((u.cpu_avg_pct - 200.0).abs() < 1e-9);
        assert!((u.cpu_peak_pct - 200.0).abs() < 1e-9);
    }
}
