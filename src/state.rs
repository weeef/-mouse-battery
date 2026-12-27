//! Battery state per mouse, with low-battery and fully-charged alerts and history logging.

use crate::devices::{Kind, Reading};
use crate::history::{self, Sample};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A mouse that has not answered for this long is dropped from the widget.
const STALE: Duration = Duration::from_secs(30 * 60);
/// Shown in red at or below this when low-battery alerts are off.
const DEFAULT_LOW: u8 = 20;
/// Follow-up warnings after the first alert.
const FOLLOW_UPS: [u8; 2] = [10, 5];
/// Some mice (the WLmouse Beast X family) report 100% as soon as the cable goes in, so
/// while charging the level is estimated from the last unplugged reading at this rate.
const FULL_CHARGE_MINUTES: f64 = 90.0;

/// What is remembered across restarts, so a charge in progress keeps its estimate.
#[derive(Serialize, Deserialize, Clone, Copy, Default, Debug, PartialEq)]
struct Saved {
    /// Last level reported while not charging.
    #[serde(default)]
    unplugged: Option<u8>,
    /// Level the current charge started from, and when (unix seconds).
    #[serde(default)]
    charge: Option<(u8, u64)>,
}

fn saved_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("MouseBattery").join("battery.json")
}

fn load_saved(key: &str) -> Saved {
    std::fs::read_to_string(saved_path())
        .ok()
        .and_then(|s| serde_json::from_str::<HashMap<String, Saved>>(&s).ok())
        .and_then(|m| m.get(key).copied())
        .unwrap_or_default()
}

fn store_saved(key: &str, saved: Saved) {
    let p = saved_path();
    let mut all: HashMap<String, Saved> = std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    all.insert(key.to_string(), saved);
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string_pretty(&all) {
        let _ = std::fs::write(&p, s);
    }
}

/// Estimated level `secs` seconds into a charge that started at `base`.
pub fn estimate(base: u8, secs: u64) -> u8 {
    let gained = secs as f64 / 60.0 * 100.0 / FULL_CHARGE_MINUTES;
    (base as f64 + gained).min(100.0) as u8
}

/// What the widget draws for one mouse.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    pub key: &'static str,
    pub kind: Kind,
    pub level: Option<u8>,
    pub charging: bool,
    pub asleep: bool,
    /// At or below the low-battery threshold (and not charging).
    pub low: bool,
    /// Charging and at 100%.
    pub full: bool,
}

/// Everything the hover card, menu and status file show for one mouse.
#[derive(Clone, Debug)]
pub struct Info {
    pub key: &'static str,
    pub kind: Kind,
    pub name: String,
    pub entry: Option<Entry>,
    /// Seconds since the last answer.
    pub seen_secs: Option<u64>,
    /// Hours until empty, if the history allows a guess.
    pub hours_left: Option<f64>,
    /// The level shown while charging is estimated (the mouse reports 100% on the cable).
    pub estimated: bool,
}

impl Info {
    pub fn status(&self) -> String {
        match self.entry {
            None if self.kind == Kind::Headset => "Off or out of range".into(),
            None => "Waiting for the mouse (move it to wake it)".into(),
            Some(e) if e.full => "Fully charged".into(),
            Some(_) if self.estimated => "Charging (level estimated)".into(),
            Some(e) if e.charging => "Charging".into(),
            Some(e) if e.asleep => {
                let mins = self.seen_secs.unwrap_or(0) / 60;
                format!("Asleep, last reading {mins} min ago")
            }
            Some(_) => match self.hours_left {
                Some(h) => format!("{} left", history::format_hours(h)),
                None => "On battery".into(),
            },
        }
    }

    /// "Attack Shark X3: 70%" style line.
    pub fn line(&self) -> String {
        match self.entry.and_then(|e| e.level) {
            Some(l) => format!("{}: {}% - {}", self.name, l, self.status()),
            None => format!("{}: {}", self.name, self.status()),
        }
    }
}

pub struct Mouse {
    pub name: String,
    key: &'static str,
    kind: Kind,
    saved: Saved,
    last: Option<(u8, bool, Instant)>,
    logged: Option<Sample>,
    hours_left: Option<f64>,
    /// Lowest threshold already warned about in this discharge.
    warned_at: Option<u8>,
    warned_full: bool,
}

impl Mouse {
    fn new(key: &'static str, name: &str, kind: Kind) -> Mouse {
        let recent = history::load(key, history::now().saturating_sub(3 * history::DAY));
        Mouse {
            name: name.to_string(),
            key,
            kind,
            saved: load_saved(key),
            last: None,
            logged: recent.last().copied(),
            hours_left: history::time_to_empty(&recent),
            warned_at: None,
            warned_full: false,
        }
    }

    fn set_saved(&mut self, saved: Saved) {
        if saved != self.saved {
            self.saved = saved;
            store_saved(self.key, saved);
        }
    }

    /// Turns the raw reading into the level to show, tracking charge sessions.
    fn charge_level(&mut self, reported: Option<u8>, charging: bool) -> Option<u8> {
        let mut saved = self.saved;
        let now = history::now();
        let shown = if charging {
            if saved.charge.is_none() {
                // no unplugged reading to start from yet: trust the mouse
                let Some(base) = saved.unplugged.or(reported) else { return reported };
                saved.charge = Some((base.min(reported.unwrap_or(100)), now));
            }
            let (base, start) = saved.charge.unwrap();
            let est = estimate(base, now.saturating_sub(start));
            Some(reported.map_or(est, |r| r.min(est)))
        } else {
            if let Some((base, start)) = saved.charge.take() {
                // cable came out: carry the estimate over until the mouse reports again
                saved.unplugged = Some(estimate(base, now.saturating_sub(start)));
            }
            if reported.is_some() {
                saved.unplugged = reported;
            }
            reported
        };
        self.set_saved(saved);
        shown
    }

    fn log(&mut self, level: u8, charging: bool) {
        let now = history::now();
        let due = match self.logged {
            None => true,
            Some(s) => s.level != level || s.charging != charging || now - s.t >= history::HEARTBEAT,
        };
        if due {
            let s = Sample { t: now, level, charging };
            history::append(self.key, s);
            self.logged = Some(s);
            let recent = history::load(self.key, now.saturating_sub(3 * history::DAY));
            self.hours_left = history::time_to_empty(&recent);
        }
    }

    fn update(&mut self, r: &Reading, alerts: &Alerts, notes: &mut Vec<String>) {
        if !r.name.is_empty() {
            self.name = r.name.clone();
        }
        // the charge estimate is for mice that report 100% as soon as the cable goes in
        let level = if self.kind == Kind::Headset { r.level } else { self.charge_level(r.level, r.charging) };
        let Some(level) = level.filter(|_| r.level.is_some() || r.charging) else {
            if let Some((_, _, t)) = self.last {
                if t.elapsed() >= STALE {
                    self.last = None;
                }
            }
            return;
        };
        self.last = Some((level, r.charging, Instant::now()));
        self.log(level, r.charging);

        // low battery: the threshold, then 10% and 5%
        if alerts.low > 0 && !r.charging {
            let due = std::iter::once(alerts.low)
                .chain(FOLLOW_UPS.into_iter().filter(|t| *t < alerts.low))
                .filter(|t| level <= *t && self.warned_at.is_none_or(|w| *t < w))
                .min();
            if let Some(t) = due {
                let text = if t == alerts.low {
                    format!("{} battery is at {}%. Time to charge.", self.name, level)
                } else {
                    format!("{} battery is very low ({}%). Charge it soon.", self.name, level)
                };
                notes.push(text);
                self.warned_at = Some(t);
            }
        }
        if r.charging || level > alerts.low.max(DEFAULT_LOW) + 5 {
            self.warned_at = None;
        }
        if r.charging && level >= 100 && !self.warned_full {
            if alerts.full {
                notes.push(format!("{} is fully charged. You can unplug it.", self.name));
            }
            self.warned_full = true;
        }
        if !r.charging {
            self.warned_full = false;
        }
    }

    fn asleep(&self, poll: Duration) -> bool {
        self.last.is_some_and(|(_, _, t)| t.elapsed() > poll * 3 / 2 + Duration::from_secs(5))
    }

    fn info(&self, alerts: &Alerts) -> Info {
        let low_at = if alerts.low > 0 { alerts.low } else { DEFAULT_LOW };
        let entry = self.last.map(|(level, charging, _)| Entry {
            key: self.key,
            kind: self.kind,
            level: Some(level),
            charging,
            asleep: self.asleep(alerts.poll),
            low: !charging && level <= low_at,
            full: charging && level >= 100,
        });
        Info {
            key: self.key,
            kind: self.kind,
            name: self.name.clone(),
            entry,
            seen_secs: self.last.map(|(_, _, t)| t.elapsed().as_secs()),
            hours_left: self.hours_left,
            estimated: self.saved.charge.is_some() && entry.is_some_and(|e| e.charging && !e.full),
        }
    }
}

/// Alert and timing settings the polling thread needs (copied from the config).
#[derive(Clone, Copy, Debug)]
pub struct Alerts {
    pub low: u8,
    pub full: bool,
    pub poll: Duration,
}

impl Default for Alerts {
    fn default() -> Self {
        Alerts { low: 20, full: true, poll: Duration::from_secs(60) }
    }
}

#[derive(Default)]
pub struct AppState {
    pub mice: Vec<(&'static str, Mouse)>,
    /// Notifications waiting to be shown by the UI thread.
    pub notes: Vec<String>,
    pub alerts: Alerts,
}

impl AppState {
    pub fn apply(&mut self, readings: Vec<Reading>) {
        // a receiver that was unplugged disappears right away
        self.mice.retain(|(key, _)| readings.iter().any(|r| r.key == *key));
        let alerts = self.alerts;
        for r in &readings {
            let i = match self.mice.iter().position(|(k, _)| *k == r.key) {
                Some(i) => i,
                None => {
                    self.mice.push((r.key, Mouse::new(r.key, &r.name, r.kind)));
                    self.mice.len() - 1
                }
            };
            let (_, mouse) = &mut self.mice[i];
            mouse.update(r, &alerts, &mut self.notes);
        }
        write_status(&self.infos());
    }

    pub fn infos(&self) -> Vec<Info> {
        self.mice.iter().map(|(_, m)| m.info(&self.alerts)).collect()
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.infos().into_iter().filter_map(|i| i.entry).collect()
    }

    /// Tooltip text and the entry for the tray icon (the emptiest mouse).
    pub fn tray(&self) -> (String, Option<Entry>) {
        let infos: Vec<Info> = self.infos().into_iter().filter(|i| i.entry.is_some()).collect();
        if infos.is_empty() {
            return (format!("{}: no mouse found", crate::APP_NAME), None);
        }
        let lowest = infos.iter().filter_map(|i| i.entry).min_by_key(|e| e.level.unwrap_or(0));
        let tip = infos.iter().map(|i| i.line()).collect::<Vec<_>>().join("\n");
        (tip, lowest)
    }
}

/// JSON view of the mice, for --json and %LOCALAPPDATA%\MouseBattery\status.json.
pub fn status_json(infos: &[Info]) -> String {
    let list: Vec<serde_json::Value> = infos
        .iter()
        .map(|i| {
            serde_json::json!({
                "key": i.key,
                "name": i.name,
                "kind": match i.kind { Kind::Mouse => "mouse", Kind::Headset => "headset" },
                "level": i.entry.and_then(|e| e.level),
                "charging": i.entry.is_some_and(|e| e.charging),
                "asleep": i.entry.is_some_and(|e| e.asleep),
                "low": i.entry.is_some_and(|e| e.low),
                "hours_left": i.hours_left.map(|h| (h * 10.0).round() / 10.0),
                "status": i.status(),
            })
        })
        .collect();
    serde_json::to_string_pretty(&serde_json::json!({ "updated": history::now(), "devices": list }))
        .unwrap_or_default()
}

fn write_status(infos: &[Info]) {
    let _ = std::fs::create_dir_all(history::dir());
    let _ = std::fs::write(history::dir().join("status.json"), status_json(infos));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charge_estimate() {
        assert_eq!(estimate(60, 0), 60);
        assert_eq!(estimate(60, 5 * 60), 65);
        assert_eq!(estimate(60, 45 * 60), 100);
        assert_eq!(estimate(0, 45 * 60), 50);
    }
}
