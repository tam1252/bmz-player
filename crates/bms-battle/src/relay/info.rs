//! `info` of the public relay and its `--info-file` (docs/battle-public-relay.md 4.4).

use bms_battle_proto::RelayResponse;
use serde::{Deserialize, Serialize};
use std::path::Path;

// Wire value of the relay `info`: stays "bmz-battle-relay" like the running servers
// (docs/battle-rename.md 4.2).
pub const SERVICE: &str = "bmz-battle-relay";
pub const NOTICE_MAX_CHARS: usize = 200;

/// The content of the info file. Every field is optional.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct InfoFile {
    pub min_build: Option<u32>,
    pub latest_build: Option<u32>,
    pub download_url: String,
    pub notice: String,
}

/// What `info` answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoDoc {
    pub build: u32,
    pub min_build: u32,
    pub latest_build: u32,
    pub download_url: String,
    pub notice: String,
}

impl InfoDoc {
    /// Without a file: the server's own build number, nothing else.
    pub fn defaults(build: u32) -> Self {
        Self {
            build,
            min_build: build,
            latest_build: build,
            download_url: String::new(),
            notice: String::new(),
        }
    }

    pub fn from_file(build: u32, file: InfoFile) -> Self {
        Self {
            build,
            min_build: file.min_build.unwrap_or(build),
            latest_build: file.latest_build.unwrap_or(build),
            download_url: file.download_url,
            notice: file.notice.chars().take(NOTICE_MAX_CHARS).collect(),
        }
    }

    pub fn response(&self) -> RelayResponse {
        RelayResponse::Info {
            service: SERVICE.to_string(),
            build: self.build,
            public: true,
            reports: true,
            min_build: self.min_build,
            latest_build: self.latest_build,
            download_url: self.download_url.clone(),
            notice: self.notice.clone(),
            features: vec![bms_battle_proto::feature::ARENA.to_string()],
        }
    }
}

/// The result of reading the info file.
pub enum Loaded {
    /// A readable, valid file (or no file at all: the defaults).
    Doc(InfoDoc, String),
    /// The file exists but cannot be used; the message is short and holds no path.
    Broken(String, String),
}

/// Reads `path`. The second string is the raw text, so an unchanged file is not parsed again.
pub fn load(path: &Path, build: u32) -> Loaded {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Loaded::Doc(InfoDoc::defaults(build), String::new());
        }
        Err(err) => return Loaded::Broken(format!("read: {:?}", err.kind()), String::new()),
    };
    let body = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str::<InfoFile>(body) {
        Ok(file) => Loaded::Doc(InfoDoc::from_file(build, file), text),
        Err(err) => Loaded::Broken(format!("parse: {}", err.classify_name()), text),
    }
}

trait ClassifyName {
    fn classify_name(&self) -> &'static str;
}

impl ClassifyName for serde_json::Error {
    fn classify_name(&self) -> &'static str {
        match self.classify() {
            serde_json::error::Category::Io => "io",
            serde_json::error::Category::Syntax => "syntax",
            serde_json::error::Category::Data => "data",
            serde_json::error::Category::Eof => "eof",
        }
    }
}
