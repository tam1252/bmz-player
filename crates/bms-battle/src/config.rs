//! `bms-battle.json` settings (docs/battle.md 6.1).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// UTF-8 byte order mark.
pub const BOM: char = '\u{feff}';
pub const FILE_NAME: &str = "bms-battle.json";
/// The settings file name before the rename; read when `FILE_NAME` is missing
/// (docs/battle-rename.md 3).
pub const LEGACY_FILE_NAME: &str = "bmz-battle.json";
pub const NAME_MAX_CHARS: usize = 24;
pub const RELAY_URL_MAX_CHARS: usize = 512;
pub const PUBLIC_URL_MAX_CHARS: usize = 512;
pub const TUNNEL_AUTO: &str = "auto";
pub const TUNNEL_OFF: &str = "off";
pub const REPORTS_ASK: &str = "ask";
pub const REPORTS_ON: &str = "on";
pub const REPORTS_OFF: &str = "off";
pub const NOTE_SPEED_MIN: f32 = 0.5;
pub const NOTE_SPEED_MAX: f32 = 3.0;

/// Persisted settings. Missing fields use their defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub name: String,
    /// `ws://` or `wss://` URL of the relay; empty means not configured.
    pub relay_url: String,
    /// Local server port used when `--port` is not given.
    pub port: u16,
    pub note_speed: f32,
    /// `"auto"` (use cloudflared when found) or `"off"` (docs/battle.md 12.4).
    pub tunnel: String,
    /// Address others can reach the embedded relay at (`ws://host:port/room`); empty = none.
    pub public_url: String,
    /// Prepare the embedded relay and tunnel at startup (docs/battle.md 12.9).
    pub prewarm: bool,
    /// Which side the player plays on: `"1p"` (scratch on the left) or `"2p"` (scratch on the
    /// right) (docs/battle.md 17.2).
    pub side: String,
    /// Use the public relay when the build has one (docs/battle-public-relay.md 5.5).
    pub public_relay: bool,
    /// Whether match records are sent to the developer: `"ask"` / `"on"` / `"off"`
    /// (docs/battle-public-relay.md 7.2).
    pub reports: String,
    /// Get ready for the peer's chart and go on to the next round by itself (docs/battle.md 19.4).
    pub auto_flow: bool,
    /// Members of the room a new room is made for, 2 to 8; 3 or more is an arena room
    /// (docs/battle-arena.md 14.2).
    pub capacity: u8,
}

pub const SIDE_1P: &str = "1p";
pub const SIDE_2P: &str = "2p";

/// `"2p"` for any spelling of the 2P side, `"1p"` otherwise.
pub fn clean_side(side: &str) -> String {
    if side.trim().eq_ignore_ascii_case(SIDE_2P) { SIDE_2P } else { SIDE_1P }.to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: String::new(),
            relay_url: String::new(),
            port: bms_battle_proto::DEFAULT_LINK_PORT,
            note_speed: 1.0,
            tunnel: TUNNEL_AUTO.to_string(),
            public_url: String::new(),
            prewarm: true,
            side: SIDE_1P.to_string(),
            public_relay: true,
            reports: REPORTS_ASK.to_string(),
            auto_flow: true,
            capacity: bms_battle_proto::MIN_CAPACITY,
        }
    }
}

/// True for a plausible `ws://` / `wss://` URL: scheme (any case), a non-empty rest, and no
/// whitespace, control characters or `#`.
pub fn is_ws_url(url: &str) -> bool {
    let rest = if url.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("wss://")) {
        &url[6..]
    } else if url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("ws://")) {
        &url[5..]
    } else {
        return false;
    };
    !rest.is_empty() && !url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '#')
}

/// The default settings paths in `dir`, as `(save_path, load_path)`. Settings are always saved
/// to `bms-battle.json`; they are read from the legacy `bmz-battle.json` only when the new file
/// is missing and the legacy one exists (docs/battle-rename.md 3).
pub fn default_paths_in(dir: &Path) -> (PathBuf, PathBuf) {
    let save_path = dir.join(FILE_NAME);
    let legacy = dir.join(LEGACY_FILE_NAME);
    let load_path =
        if !save_path.exists() && legacy.is_file() { legacy } else { save_path.clone() };
    (save_path, load_path)
}

impl Config {
    /// The default settings paths next to the executable (falls back to the working directory):
    /// see [`default_paths_in`].
    pub fn default_paths() -> (PathBuf, PathBuf) {
        match std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
            Some(dir) => default_paths_in(&dir),
            None => default_paths_in(Path::new("")),
        }
    }

    /// Loads the file; a missing or broken file gives the defaults.
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            // Notepad and PowerShell may save a UTF-8 byte order mark (docs/battle-public-relay.md 12).
            Ok(text) => text.strip_prefix(BOM).map(str::to_string).unwrap_or(text),
            Err(err) => {
                if err.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!("cannot read {}: {err}", path.display());
                }
                return Self::default();
            }
        };
        match serde_json::from_str::<Config>(&text) {
            Ok(mut config) => {
                config.sanitize();
                config
            }
            Err(err) => {
                tracing::warn!("invalid {}: {err}; using defaults", path.display());
                Self::default()
            }
        }
    }

    /// Writes the file (via a temporary file so a crash cannot leave a half-written file).
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    /// `"on"` / `"off"` for those spellings, `"ask"` for anything else.
    pub fn clean_reports(value: &str) -> String {
        let value = value.trim();
        if value.eq_ignore_ascii_case(REPORTS_ON) {
            REPORTS_ON
        } else if value.eq_ignore_ascii_case(REPORTS_OFF) {
            REPORTS_OFF
        } else {
            REPORTS_ASK
        }
        .to_string()
    }

    /// Clamps every field into its valid range.
    pub fn sanitize(&mut self) {
        self.name = crate::truncate_chars(self.name.trim(), NAME_MAX_CHARS);
        self.relay_url = crate::truncate_chars(self.relay_url.trim(), RELAY_URL_MAX_CHARS);
        self.tunnel = if self.tunnel.trim().eq_ignore_ascii_case(TUNNEL_OFF) {
            TUNNEL_OFF.to_string()
        } else {
            TUNNEL_AUTO.to_string()
        };
        // An unusable public address would only produce broken invite codes; drop it.
        self.public_url = crate::truncate_chars(self.public_url.trim(), PUBLIC_URL_MAX_CHARS);
        if !is_ws_url(&self.public_url) {
            self.public_url.clear();
        }
        self.side = clean_side(&self.side);
        self.reports = Self::clean_reports(&self.reports);
        self.capacity =
            self.capacity.clamp(bms_battle_proto::MIN_CAPACITY, bms_battle_proto::MAX_CAPACITY);
        if self.port == 0 {
            self.port = bms_battle_proto::DEFAULT_LINK_PORT;
        }
        self.note_speed = if self.note_speed.is_finite() {
            self.note_speed.clamp(NOTE_SPEED_MIN, NOTE_SPEED_MAX)
        } else {
            1.0
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bms-battle-test-config-{name}-{}-{:x}",
            std::process::id(),
            crate::random_u64()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn write_name(path: &Path, name: &str) {
        let config = Config { name: name.to_string(), ..Config::default() };
        config.save(path).expect("write config");
    }

    #[test]
    fn legacy_file_is_read_when_it_is_the_only_one() {
        let dir = temp_dir("legacy-only");
        write_name(&dir.join(LEGACY_FILE_NAME), "old");
        let (save_path, load_path) = default_paths_in(&dir);
        assert_eq!(save_path, dir.join(FILE_NAME));
        assert_eq!(load_path, dir.join(LEGACY_FILE_NAME));
        assert_eq!(Config::load(&load_path).name, "old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_file_wins_over_the_legacy_file() {
        let dir = temp_dir("both");
        write_name(&dir.join(LEGACY_FILE_NAME), "old");
        write_name(&dir.join(FILE_NAME), "new");
        let (save_path, load_path) = default_paths_in(&dir);
        assert_eq!(load_path, save_path);
        assert_eq!(Config::load(&load_path).name, "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_after_a_legacy_read_leaves_the_legacy_file_alone() {
        let dir = temp_dir("save");
        let legacy = dir.join(LEGACY_FILE_NAME);
        write_name(&legacy, "old");
        let legacy_text = std::fs::read_to_string(&legacy).expect("read legacy");
        let (save_path, load_path) = default_paths_in(&dir);
        let mut config = Config::load(&load_path);
        config.name = "changed".to_string();
        config.save(&save_path).expect("save");
        assert_eq!(Config::load(&dir.join(FILE_NAME)).name, "changed");
        assert_eq!(std::fs::read_to_string(&legacy).expect("read legacy"), legacy_text);
        // From now on the new file is the one that is read.
        assert_eq!(default_paths_in(&dir).1, dir.join(FILE_NAME));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_are_used_when_neither_file_exists() {
        let dir = temp_dir("none");
        let (save_path, load_path) = default_paths_in(&dir);
        assert_eq!(load_path, save_path);
        assert_eq!(Config::load(&load_path), Config::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
