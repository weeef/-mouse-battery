//! Settings stored in %APPDATA%\MouseBattery\settings.json.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// How each mouse is drawn on the taskbar.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    /// Mouse outline + "93%".
    #[default]
    Icon,
    /// "93%" only.
    Compact,
    /// A ring that fills with the level, the number inside.
    Ring,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Config {
    /// Distance from the right edge of the taskbar to the widget's left edge, in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right_offset: Option<i32>,
    /// Whether the taskbar widget is shown.
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub style: Style,
    /// Thin level bar under each percentage.
    #[serde(default)]
    pub level_bar: bool,
    /// Grey out mice that are asleep (showing their last known level).
    #[serde(default = "yes")]
    pub dim_asleep: bool,
    /// Leave devices that stopped answering off the taskbar (they stay in the card and menu).
    #[serde(default = "yes")]
    pub hide_asleep: bool,
    /// Low-battery alert threshold in percent; 0 turns alerts off.
    #[serde(default = "default_alert")]
    pub alert_at: u8,
    /// Notification when a charging mouse reaches 100%.
    #[serde(default = "yes")]
    pub notify_full: bool,
    /// Seconds between battery reads.
    #[serde(default = "default_poll")]
    pub poll_secs: u64,
    /// Keys of mice hidden from the taskbar widget (still listed in the menu).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
}

fn yes() -> bool {
    true
}
fn default_alert() -> u8 {
    20
}
fn default_poll() -> u64 {
    60
}

pub const ALERT_CHOICES: [u8; 8] = [0, 5, 10, 15, 20, 25, 30, 40];
pub const POLL_CHOICES: [u64; 4] = [30, 60, 120, 300];

impl Default for Config {
    fn default() -> Self {
        serde_json::from_str("{}").expect("defaults")
    }
}

fn path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("MouseBattery").join("settings.json")
}

impl Config {
    pub fn load() -> Config {
        let mut c: Config = std::fs::read_to_string(path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        c.poll_secs = c.poll_secs.clamp(10, 3600);
        c.alert_at = c.alert_at.min(50);
        c
    }

    pub fn save(&self) {
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string_pretty(self) {
            if let Err(e) = std::fs::write(&p, s) {
                crate::dlog!("config save failed: {e}");
            }
        }
    }

    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden.iter().any(|k| k == key)
    }

    pub fn toggle_hidden(&mut self, key: &str) {
        if self.is_hidden(key) {
            self.hidden.retain(|k| k != key);
        } else {
            self.hidden.push(key.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_file_still_loads() {
        let c: Config = serde_json::from_str(r#"{"right_offset": 300, "visible": false}"#).unwrap();
        assert_eq!(c.right_offset, Some(300));
        assert!(!c.visible);
        assert_eq!(c.style, Style::Icon);
        assert_eq!(c.alert_at, 20);
        assert_eq!(c.poll_secs, 60);
        assert!(c.notify_full && c.dim_asleep && c.hide_asleep && !c.level_bar);
    }
}
