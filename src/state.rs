use chrono::Utc;
use libp2p::{PeerId, gossipsub};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::path::PathBuf;
use std::time::Instant;

use crate::storage::Storage;
use crate::ui::DisplayMessage;

#[derive(Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub username: String,
    pub message: String,
    #[serde(default)]
    pub timestamp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FilePayload>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct FilePayload {
    pub filename: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FileOffer {
    pub file_id: String,
    pub filename: String,
    pub size: u64,
    pub sender: PeerId,
}

pub struct ActiveDownload {
    pub file_id: String,
    pub filename: String,
    pub size: u64,
    pub sender: PeerId,
    pub received_bytes: u64,
    pub next_chunk_index: u64,
    pub file_handle: File,
    pub temp_path: PathBuf,
    pub start_time: Instant,
    pub current_request_id: Option<libp2p::request_response::OutboundRequestId>,
}

pub struct PendingMessage {
    pub payload: Vec<u8>,
    pub display: String,
    pub topic: gossipsub::IdentTopic,
}

pub struct ChatState {
    pub local_peer_id: PeerId,
    pub current_topic: gossipsub::IdentTopic,
    pub current_topic_name: String,
    pub local_username: String,
    pub joined_topics: HashSet<String>,
    pub topic_names: HashMap<gossipsub::TopicHash, String>,
    pub pending_messages: VecDeque<PendingMessage>,
    pub peer_aliases: HashMap<PeerId, String>,
    pub banned_peers: HashMap<String, String>,
    pub storage: Storage,
    pub local_keypair: libp2p::identity::Keypair,
    pub hello_published: bool,
    pub scroll_offset: usize,
    pub input_history: Vec<String>,
    pub history_index: Option<usize>,

    // TUI additions
    pub messages: Vec<DisplayMessage>,

    // Direct P2P File Sharing structures
    pub offered_files: HashMap<String, (String, PathBuf)>,
    pub available_files: HashMap<String, FileOffer>,
    pub downloads: HashMap<String, ActiveDownload>,
}

impl ChatState {
    pub fn display_name(&self, peer_id: &PeerId) -> String {
        if let Some(alias) = self.peer_aliases.get(peer_id) {
            alias.clone()
        } else {
            Self::format_peer_name(peer_id)
        }
    }

    pub fn is_banned(&self, peer_id: &PeerId) -> bool {
        self.banned_peers.contains_key(&peer_id.to_string())
    }

    pub fn format_peer_name(peer_id: &PeerId) -> String {
        let peer_text = peer_id.to_string();
        let short = peer_text.chars().take(8).collect::<String>();
        format!("user_{short}")
    }

    pub fn print_system(&mut self, message: &str) {
        self.messages.push(DisplayMessage {
            timestamp: Some(Utc::now().timestamp_millis()),
            sender: "system".to_string(),
            topic: "".to_string(),
            content: message.to_string(),
            is_system: true,
        });
    }

    pub fn print_message(&mut self, sender: &str, topic: &str, content: &str) {
        self.print_message_with_timestamp(sender, topic, content, None);
    }

    pub fn print_message_with_timestamp(
        &mut self,
        sender: &str,
        topic: &str,
        content: &str,
        timestamp: Option<i64>,
    ) {
        self.messages.push(DisplayMessage {
            timestamp: timestamp.or_else(|| Some(Utc::now().timestamp_millis())),
            sender: sender.to_string(),
            topic: topic.to_string(),
            content: content.to_string(),
            is_system: false,
        });
    }
}
