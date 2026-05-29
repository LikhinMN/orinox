use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Central handle for all `.orinox/` persistent state.
pub struct Storage {
    base: PathBuf,
}

/// A single line in a JSONL history file.
#[derive(Debug, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub username: String,
    pub message: String,
    pub timestamp: Option<i64>,
    pub topic: String,
}

/// Persisted room list.
#[derive(Debug, Default, Serialize, Deserialize)]
struct RoomList {
    rooms: Vec<String>,
}

/// Persisted ban list.
#[derive(Debug, Default, Serialize, Deserialize)]
struct BanList {
    banned: Vec<String>,
}

impl Storage {
    /// Create a new storage handle rooted at `base/.orinox/`.
    ///
    /// # Errors
    ///
    /// Returns an `io::Error` if the `.orinox/` directory cannot be created.
    pub fn new(base: &Path) -> Result<Self, io::Error> {
        let orinox_dir = base.join(".orinox");
        fs::create_dir_all(&orinox_dir)?;
        Ok(Self { base: orinox_dir })
    }

    // ── History ──────────────────────────────────────────────────────────

    /// Sanitise a topic name into a safe filename component.
    fn history_file(&self, topic: &str) -> PathBuf {
        let safe_name: String = topic
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.base.join(format!("history_{safe_name}.jsonl"))
    }

    /// Append a single chat entry to the per-topic history file.
    pub fn append_history(&self, entry: &HistoryEntry) {
        let path = self.history_file(&entry.topic);
        if let Ok(line) = serde_json::to_string(entry) {
            // Best-effort write; don't crash on history failure.
            let _ = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut f| {
                    use std::io::Write;
                    writeln!(f, "{line}")
                });
        }
    }

    /// Read the last `n` entries from a topic's history file.
    pub fn read_history(&self, topic: &str, n: usize) -> Vec<HistoryEntry> {
        let path = self.history_file(topic);
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        content
            .lines()
            .rev()
            .take(n)
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    // ── Room persistence ────────────────────────────────────────────────

    fn rooms_file(&self) -> PathBuf {
        self.base.join("rooms.json")
    }

    /// Save the set of joined room names.
    pub fn save_rooms(&self, rooms: &HashSet<String>) {
        let list = RoomList {
            rooms: rooms.iter().cloned().collect(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&list) {
            let _ = fs::write(self.rooms_file(), json);
        }
    }

    /// Load previously joined room names.
    pub fn load_rooms(&self) -> HashSet<String> {
        let path = self.rooms_file();
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => return HashSet::new(),
        };
        match serde_json::from_str::<RoomList>(&content) {
            Ok(list) => list.rooms.into_iter().collect(),
            Err(_) => HashSet::new(),
        }
    }

    // ── Ban list ────────────────────────────────────────────────────────

    fn banlist_file(&self) -> PathBuf {
        self.base.join("blocked.json")
    }

    /// Save the set of banned peer ID strings.
    pub fn save_bans(&self, banned: &HashMap<String, String>) {
        let list = BanList {
            banned: banned.keys().cloned().collect(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&list) {
            let _ = fs::write(self.banlist_file(), json);
        }
    }

    /// Load previously banned peer ID strings.
    pub fn load_bans(&self) -> HashMap<String, String> {
        let path = self.banlist_file();
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => return HashMap::new(),
        };
        match serde_json::from_str::<BanList>(&content) {
            Ok(list) => list.banned.into_iter().map(|id| (id.clone(), id)).collect(),
            Err(_) => HashMap::new(),
        }
    }

    // ── Alias list ──────────────────────────────────────────────────────

    fn aliases_file(&self) -> PathBuf {
        self.base.join("aliases.json")
    }

    /// Save the map of peer aliases.
    pub fn save_aliases(&self, aliases: &HashMap<libp2p::PeerId, String>) {
        let string_map: HashMap<String, String> = aliases
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        if let Ok(json) = serde_json::to_string_pretty(&string_map) {
            let _ = fs::write(self.aliases_file(), json);
        }
    }

    /// Load saved peer aliases.
    pub fn load_aliases(&self) -> HashMap<libp2p::PeerId, String> {
        let path = self.aliases_file();
        let content = match fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => return HashMap::new(),
        };
        let string_map: HashMap<String, String> = match serde_json::from_str(&content) {
            Ok(m) => m,
            Err(_) => return HashMap::new(),
        };
        string_map
            .into_iter()
            .filter_map(|(k, v)| {
                if let Ok(peer_id) = k.parse::<libp2p::PeerId>() {
                    Some((peer_id, v))
                } else {
                    None
                }
            })
            .collect()
    }
}
