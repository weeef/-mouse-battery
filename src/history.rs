//! Battery history, one line per reading in
//! %LOCALAPPDATA%\MouseBattery\battery_history.tsv:
//!
//!     <unix seconds> \t <mouse key> \t <level %> \t <1 if charging else 0>
//!
//! A line is written when the level or charging state changes, and at least every
//! `HEARTBEAT` while the mouse keeps answering, so gaps in the chart mean it was asleep/off.

use std::io::Write;
use std::path::PathBuf;

pub const DAY: u64 = 24 * 3600;
/// Kept on disk; older lines are dropped at startup.
const KEEP: u64 = 31 * DAY;
pub const HEARTBEAT: u64 = 15 * 60;
/// Two samples further apart than this are not joined in the chart.
pub const GAP: u64 = HEARTBEAT * 2 + 5 * 60;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub t: u64,
    pub level: u8,
    pub charging: bool,
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("MouseBattery")
}

fn path() -> PathBuf {
    dir().join("battery_history.tsv")
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn append(key: &str, s: Sample) {
    let _ = std::fs::create_dir_all(dir());
    let line = format!("{}\t{}\t{}\t{}\n", s.t, key, s.level, s.charging as u8);
    let r = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path())
        .and_then(|mut f| f.write_all(line.as_bytes()));
    if let Err(e) = r {
        crate::dlog!("history write failed: {e}");
    }
}

fn parse(line: &str) -> Option<(&str, Sample)> {
    let mut it = line.split('\t');
    let t = it.next()?.parse().ok()?;
    let key = it.next()?;
    let level: u8 = it.next()?.parse().ok()?;
    let charging = it.next()?.trim() == "1";
    (level <= 100).then_some((key, Sample { t, level, charging }))
}

/// Samples of one mouse since `since` (unix seconds), oldest first.
pub fn load(key: &str, since: u64) -> Vec<Sample> {
    let Ok(text) = std::fs::read_to_string(path()) else { return vec![] };
    let mut out: Vec<Sample> = text
        .lines()
        .filter_map(parse)
        .filter(|(k, s)| *k == key && s.t >= since)
        .map(|(_, s)| s)
        .collect();
    out.sort_by_key(|s| s.t);
    out
}

/// Drop lines older than `KEEP` (run once at startup).
pub fn prune() {
    let Ok(text) = std::fs::read_to_string(path()) else { return };
    let cutoff = now().saturating_sub(KEEP);
    let kept: Vec<&str> = text.lines().filter(|l| parse(l).is_some_and(|(_, s)| s.t >= cutoff)).collect();
    if kept.len() != text.lines().count() {
        let mut s = kept.join("\n");
        if !s.is_empty() {
            s.push('\n');
        }
        let _ = std::fs::write(path(), s);
    }
}

/// Hours until empty, from the current discharge: the newest run of not-charging samples
/// (the level never going up), needing at least an hour and a 3% drop to be trusted.
pub fn time_to_empty(samples: &[Sample]) -> Option<f64> {
    let last = samples.last()?;
    if last.charging || last.level == 0 {
        return None;
    }
    let mut first = last;
    for s in samples.iter().rev().skip(1) {
        if s.charging || s.level < first.level || last.t - s.t > 3 * DAY {
            break;
        }
        first = s;
    }
    let hours = (last.t - first.t) as f64 / 3600.0;
    let drop = first.level as f64 - last.level as f64;
    if hours < 1.0 || drop < 3.0 {
        return None;
    }
    Some(last.level as f64 / (drop / hours))
}

pub fn format_hours(h: f64) -> String {
    if h >= 48.0 {
        format!("about {} days", (h / 24.0).round() as u64)
    } else if h >= 1.5 {
        format!("about {} h", h.round() as u64)
    } else {
        format!("about {} min", (h * 60.0).round().max(1.0) as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: u64, level: u8, charging: bool) -> Sample {
        Sample { t, level, charging }
    }

    #[test]
    fn parses_lines() {
        assert_eq!(parse("100\twlmouse\t93\t0"), Some(("wlmouse", s(100, 93, false))));
        assert_eq!(parse("100\twlmouse\t93\t1\r"), Some(("wlmouse", s(100, 93, true))));
        assert_eq!(parse("junk"), None);
        assert_eq!(parse("1\tx\t200\t0"), None);
    }

    #[test]
    fn estimates_time_left() {
        // 10% per hour from 80% -> 60% left = 6 h
        let run = [s(0, 100, true), s(3600, 80, false), s(5400, 70, false), s(3 * 3600, 60, false)];
        let h = time_to_empty(&run).unwrap();
        assert!((h - 6.0).abs() < 0.01, "{h}");
        // too little data
        assert_eq!(time_to_empty(&[s(0, 80, false), s(600, 79, false)]), None);
        // charging now
        assert_eq!(time_to_empty(&[s(0, 80, false), s(9000, 50, true)]), None);
    }
}
