use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::Utc;
use clap::{Parser, ValueEnum};
use libp2p::Multiaddr;
use libp2p::PeerId;
use libp2p::gossipsub;
use libp2p::mdns::Event as MdnsEvent;
use libp2p::swarm::SwarmEvent;
use orinox::behaviour::{
    FileChunkRequest, FileChunkResponse, GOSSIPSUB_TOPIC, OrinoxBehaviourEvent,
};
use orinox::identity::get_or_create_identity;
use orinox::storage::{HistoryEntry, Storage};
use orinox::swarm::{OrinoxSwarm, create_swarm};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use tracing_subscriber::EnvFilter;

#[allow(dead_code)]
const MAX_FILE_SIZE: u64 = 512 * 1024; // 512 KiB limit for file transfers

#[derive(ValueEnum, Debug, Clone)]
enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

#[derive(Parser, Debug)]
#[command(
    version,
    about = "Orinox - Decentralized P2P Chat",
    propagate_version = true,
    long_about = None
)]
struct Args {
    /// Port to listen on
    #[arg(short, long, default_value_t = 9000, value_name = "PORT")]
    port: u16,

    /// Connect to peer (e.g., /ip4/127.0.0.1/tcp/9001)
    #[arg(short, long, value_name = "ADDR")]
    connect: Vec<String>,

    /// Bootnodes for Kademlia DHT (e.g., /ip4/1.2.3.4/tcp/9000/p2p/12D3...)
    #[arg(short = 'b', long, value_name = "BOOTNODE_ADDR")]
    bootnodes: Vec<String>,

    /// Logging level
    #[arg(short = 'l', long, value_enum, default_value_t = LogLevel::Info, value_name = "LEVEL")]
    log_level: LogLevel,

    /// Username displayed in chat (default: auto-generated)
    #[arg(short = 'n', long, value_name = "NAME")]
    name: Option<String>,
}

use orinox::state::{
    ActiveDownload, ChatMessage, ChatState, FileOffer, FilePayload, PendingMessage,
};

/// Return value from [`handle_input`] telling the event loop what to do next.
enum InputAction {
    Continue,
    Exit,
}

fn format_peer_name(peer_id: &PeerId) -> String {
    let peer_text = peer_id.to_string();
    let short = peer_text.chars().take(8).collect::<String>();
    format!("user_{short}")
}

fn now_epoch_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn build_chat_payload(username: &str, message: &str) -> Result<String, serde_json::Error> {
    serde_json::to_string(&ChatMessage {
        username: username.to_string(),
        message: message.to_string(),
        timestamp: Some(now_epoch_ms()),
        file: None,
    })
}

#[allow(dead_code)]
fn build_file_payload(
    username: &str,
    filename: &str,
    data: &[u8],
) -> Result<String, serde_json::Error> {
    serde_json::to_string(&ChatMessage {
        username: username.to_string(),
        message: format!("📎 Sent file: {filename}"),
        timestamp: Some(now_epoch_ms()),
        file: Some(FilePayload {
            filename: filename.to_string(),
            data: Some(BASE64.encode(data)),
            size: data.len() as u64,
            file_id: None,
        }),
    })
}

fn build_file_offer_payload(
    username: &str,
    filename: &str,
    size: u64,
    file_id: &str,
) -> Result<String, serde_json::Error> {
    serde_json::to_string(&ChatMessage {
        username: username.to_string(),
        message: format!("📎 Offered file: {filename}"),
        timestamp: Some(now_epoch_ms()),
        file: Some(FilePayload {
            filename: filename.to_string(),
            size,
            file_id: Some(file_id.to_string()),
            data: None,
        }),
    })
}

fn try_publish_hello(
    swarm: &mut OrinoxSwarm,
    state: &mut orinox::state::ChatState,
    chat_topic: &gossipsub::IdentTopic,
    hello_message: &str,
) -> bool {
    match swarm
        .behaviour_mut()
        .gossipsub
        .publish(chat_topic.clone(), hello_message.as_bytes())
    {
        Ok(_) => {
            state.print_system("Published hello message");
            true
        }
        Err(gossipsub::PublishError::InsufficientPeers) => false,
        Err(e) => {
            state.print_system(&format!("Failed to publish hello message: {e}"));
            false
        }
    }
}

pub fn try_flush_pending_messages(swarm: &mut OrinoxSwarm, state: &mut orinox::state::ChatState) {
    while let Some(message) = state.pending_messages.pop_front() {
        match swarm
            .behaviour_mut()
            .gossipsub
            .publish(message.topic.clone(), message.payload.clone())
        {
            Ok(_) => {
                let topic = state.current_topic_name.clone();
                state.print_message("you", &topic, &format!("{} (sent)", message.display))
            }
            Err(gossipsub::PublishError::InsufficientPeers) => {
                state.pending_messages.push_front(message);
                break;
            }
            Err(e) => state.print_system(&format!("Failed to publish queued message: {e}")),
        }
    }
}

fn init_logging(log_level: &LogLevel) {
    let filter = if let Ok(value) = std::env::var("RUST_LOG") {
        EnvFilter::new(value)
    } else {
        let level = match log_level {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        };
        EnvFilter::new(format!("orinox={level},libp2p={level}"))
    };

    tracing_subscriber::fmt().with_env_filter(filter).init();
}

/// Build the DM topic name for two peers. The topic is deterministic regardless
/// of who initiates: both peer IDs are sorted so A→B and B→A use the same topic.
fn dm_topic_name(a: &PeerId, b: &PeerId) -> String {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    format!("dm-{lo}-{hi}")
}

/// Try to resolve a peer ID from user input. Accepts a full peer ID string or a
/// known alias (case-insensitive).
fn resolve_peer(input: &str, state: &ChatState) -> Option<PeerId> {
    // Try parsing as a literal PeerId first.
    if let Ok(peer_id) = input.parse::<PeerId>() {
        return Some(peer_id);
    }
    // Fall back to alias lookup (case-insensitive).
    let lower = input.to_lowercase();
    state
        .peer_aliases
        .iter()
        .find(|(_, alias)| alias.to_lowercase() == lower)
        .map(|(pid, _)| *pid)
}

/// Handle the received file payload: save to `.orinox/received_files/`.
fn handle_received_file(
    storage_base: &Path,
    file: &FilePayload,
    sender: &str,
    state: &mut ChatState,
) {
    let recv_dir = storage_base.join(".orinox").join("received_files");
    if std::fs::create_dir_all(&recv_dir).is_err() {
        state.print_system("Failed to create received_files directory");
        return;
    }

    let data_str = match &file.data {
        Some(d) => d,
        None => return,
    };
    let decoded = match BASE64.decode(data_str) {
        Ok(d) => d,
        Err(e) => {
            state.print_system(&format!("Failed to decode file data: {e}"));
            return;
        }
    };

    // Sanitise filename — strip path components.
    let safe_name = Path::new(&file.filename)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let dest = recv_dir.join(safe_name.as_ref());

    match std::fs::write(&dest, &decoded) {
        Ok(()) => {
            state.print_system(&format!(
                "📎 File from {sender} saved to {}",
                dest.display()
            ));
        }
        Err(e) => state.print_system(&format!("Failed to save file: {e}")),
    }
}

/// Process a single line of user input, dispatching commands or publishing chat
/// messages. Returns [`InputAction::Exit`] when the user types `/exit`.
fn handle_input(text: &str, swarm: &mut OrinoxSwarm, state: &mut ChatState) -> InputAction {
    if text == "/exit" {
        state.print_system("Exiting...");
        return InputAction::Exit;
    }

    if let Some(new_name) = text.strip_prefix("/name ") {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            state.print_system("Usage: /name <your_name>");
        } else {
            state.local_username = new_name.to_string();
            state.print_system(&format!("Username changed to {}", state.local_username));
        }
        return InputAction::Continue;
    }

    if text == "/peers" {
        state.print_system("Connected peers:");
        for peer_id in swarm.connected_peers() {
            let display = state.display_name(peer_id);
            let banned = if state.is_banned(peer_id) {
                " [BANNED]"
            } else {
                ""
            };
            println!("  - {display} ({peer_id}){banned}");
        }
        return InputAction::Continue;
    }

    if text == "/current" {
        state.print_system(&format!("Current room: {}", state.current_topic_name));
        return InputAction::Continue;
    }

    if text == "/rooms" {
        let mut rooms: Vec<_> = state.joined_topics.iter().cloned().collect();
        rooms.sort();
        if rooms.is_empty() {
            state.print_system("No joined rooms.");
        } else {
            state.print_system(&format!("Joined rooms: {}", rooms.join(", ")));
        }
        return InputAction::Continue;
    }

    if let Some(room_name) = text.strip_prefix("/join ") {
        let room_name = room_name.trim();
        if room_name.is_empty() {
            state.print_system("Usage: /join <room>");
            return InputAction::Continue;
        }
        if room_name == state.current_topic_name {
            state.print_system(&format!("Already in room: {room_name}"));
            return InputAction::Continue;
        }

        let new_topic = gossipsub::IdentTopic::new(room_name);
        let new_topic_hash = new_topic.hash();
        let needs_subscribe = !state.joined_topics.contains(room_name);
        if needs_subscribe {
            if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&new_topic) {
                state.print_system(&format!("Failed to join room {room_name}: {e}"));
                return InputAction::Continue;
            }
            state.joined_topics.insert(room_name.to_string());
            state
                .topic_names
                .insert(new_topic_hash.clone(), room_name.to_string());
        }

        // Switch the active room without unsubscribing from the previous one.
        state.current_topic = new_topic;
        state.current_topic_name = room_name.to_string();
        state.storage.save_rooms(&state.joined_topics);
        state.print_system(&format!("Switched to room: {}", state.current_topic_name));
        return InputAction::Continue;
    }

    if text == "/leave" {
        if state.current_topic_name == GOSSIPSUB_TOPIC {
            state.print_system("Cannot leave the global room.");
            return InputAction::Continue;
        }

        if let Err(e) = swarm
            .behaviour_mut()
            .gossipsub
            .unsubscribe(&state.current_topic)
        {
            state.print_system(&format!(
                "Failed to leave room {}: {e}",
                state.current_topic_name
            ));
        } else {
            state.joined_topics.remove(&state.current_topic_name);
            state.topic_names.remove(&state.current_topic.hash());
        }

        state.current_topic = gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC);
        state.current_topic_name = GOSSIPSUB_TOPIC.to_string();
        if state.joined_topics.insert(GOSSIPSUB_TOPIC.to_string()) {
            if let Err(e) = swarm
                .behaviour_mut()
                .gossipsub
                .subscribe(&state.current_topic)
            {
                state.print_system(&format!("Failed to re-join global room: {e}"));
                state.joined_topics.remove(GOSSIPSUB_TOPIC);
            } else {
                state
                    .topic_names
                    .insert(state.current_topic.hash(), GOSSIPSUB_TOPIC.to_string());
            }
        }

        state.storage.save_rooms(&state.joined_topics);
        state.print_system("Returned to room: orinox-global");
        return InputAction::Continue;
    }

    // /history [N] — show the last N messages from the current room (default 20).
    if text == "/history" || text.starts_with("/history ") {
        let n: usize = text
            .strip_prefix("/history ")
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(20);
        let entries = state.storage.read_history(&state.current_topic_name, n);
        if entries.is_empty() {
            state.print_system(&format!(
                "No history for room: {}",
                state.current_topic_name
            ));
        } else {
            state.print_system(&format!(
                "Last {} message(s) in {}:",
                entries.len(),
                state.current_topic_name
            ));
            for entry in &entries {
                let topic = state.current_topic_name.clone();
                state.print_message_with_timestamp(
                    &entry.username,
                    &topic,
                    &entry.message,
                    entry.timestamp,
                );
            }
        }
        return InputAction::Continue;
    }

    // /alias <peer_id_or_alias> <new_alias> — assign a human-readable name to a peer.
    if let Some(rest) = text.strip_prefix("/alias ") {
        let parts: Vec<&str> = rest.splitn(2, ' ').collect();
        if parts.len() < 2 || parts[1].trim().is_empty() {
            state.print_system("Usage: /alias <peer_id> <name>");
            return InputAction::Continue;
        }
        let peer_input = parts[0].trim();
        let alias = parts[1].trim();

        match resolve_peer(peer_input, state) {
            Some(peer_id) => {
                state.peer_aliases.insert(peer_id, alias.to_string());
                state.storage.save_aliases(&state.peer_aliases);
                state.print_system(&format!("Alias set: {peer_id} → {alias}"));
            }
            None => {
                state.print_system(&format!("Unknown peer: {peer_input}"));
            }
        }
        return InputAction::Continue;
    }

    if text == "/aliases" {
        if state.peer_aliases.is_empty() {
            state.print_system("No aliases set.");
        } else {
            state.print_system("Peer aliases:");
            let mut entries: Vec<_> = state.peer_aliases.clone().into_iter().collect();
            entries.sort_by_key(|(_, alias)| alias.to_lowercase());
            for (peer_id, alias) in entries {
                state.print_system(&format!("  - {alias} ({peer_id})"));
            }
        }
        return InputAction::Continue;
    }

    // /ban <peer_id_or_alias> [reason] — block messages from a peer.
    if let Some(rest) = text.strip_prefix("/ban ") {
        let parts: Vec<&str> = rest.splitn(2, ' ').collect();
        let peer_input = parts[0].trim();
        let reason = parts
            .get(1)
            .map(|s| s.trim())
            .unwrap_or("No reason given")
            .to_string();

        if peer_input.is_empty() {
            state.print_system("Usage: /ban <peer_id_or_alias> [reason]");
            return InputAction::Continue;
        }

        match resolve_peer(peer_input, state) {
            Some(peer_id) => {
                if peer_id == state.local_peer_id {
                    state.print_system("Cannot ban yourself.");
                    return InputAction::Continue;
                }
                let display = state.display_name(&peer_id);
                state
                    .banned_peers
                    .insert(peer_id.to_string(), reason.clone());
                state.storage.save_bans(&state.banned_peers);
                state.print_system(&format!("Banned {display} ({peer_id}): {reason}"));
            }
            None => {
                state.print_system(&format!("Unknown peer: {peer_input}"));
            }
        }
        return InputAction::Continue;
    }

    // /unban <peer_id_or_alias> — remove a peer from the ban list.
    if let Some(peer_input) = text.strip_prefix("/unban ") {
        let peer_input = peer_input.trim();
        if peer_input.is_empty() {
            state.print_system("Usage: /unban <peer_id_or_alias>");
            return InputAction::Continue;
        }

        match resolve_peer(peer_input, state) {
            Some(peer_id) => {
                let key = peer_id.to_string();
                if state.banned_peers.remove(&key).is_some() {
                    state.storage.save_bans(&state.banned_peers);
                    let display = state.display_name(&peer_id);
                    state.print_system(&format!("Unbanned {display} ({peer_id})"));
                } else {
                    state.print_system(&format!("Peer {} is not banned", peer_id));
                }
            }
            None => {
                state.print_system(&format!("Unknown peer: {peer_input}"));
            }
        }
        return InputAction::Continue;
    }

    if text == "/bans" {
        if state.banned_peers.is_empty() {
            state.print_system("No banned peers.");
        } else {
            state.print_system("Banned peers:");
            let cloned_bans = state.banned_peers.clone();
            for (peer_id, reason) in cloned_bans {
                state.print_system(&format!("  - {peer_id}: {reason}"));
            }
        }
        return InputAction::Continue;
    }

    // /dm <peer_id_or_alias> <message> — send a direct message via a private topic.
    if let Some(rest) = text.strip_prefix("/dm ") {
        let parts: Vec<&str> = rest.splitn(2, ' ').collect();
        if parts.len() < 2 || parts[1].trim().is_empty() {
            state.print_system("Usage: /dm <peer_id_or_alias> <message>");
            return InputAction::Continue;
        }
        let target_input = parts[0].trim();
        let dm_text = parts[1].trim();

        let target_peer = match resolve_peer(target_input, state) {
            Some(pid) => pid,
            None => {
                state.print_system(&format!(
                    "Unknown peer: {target_input}. Use a full peer ID or an alias set via /alias."
                ));
                return InputAction::Continue;
            }
        };

        if target_peer == state.local_peer_id {
            state.print_system("Cannot DM yourself.");
            return InputAction::Continue;
        }

        let topic_name = dm_topic_name(&state.local_peer_id, &target_peer);
        let dm_topic = gossipsub::IdentTopic::new(&topic_name);
        let dm_topic_hash = dm_topic.hash();

        // Subscribe to the DM topic if not already subscribed.
        if !state.joined_topics.contains(&topic_name) {
            if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&dm_topic) {
                state.print_system(&format!("Failed to subscribe to DM topic: {e}"));
                return InputAction::Continue;
            }
            state.joined_topics.insert(topic_name.clone());
            state.topic_names.insert(dm_topic_hash, topic_name.clone());
        }

        let mut payload_bytes = match build_chat_payload(&state.local_username, dm_text) {
            Ok(p) => p.into_bytes(),
            Err(e) => {
                state.print_system(&format!("Failed to serialize DM: {e}"));
                return InputAction::Continue;
            }
        };

        // Encrypt the DM payload
        match orinox::crypto::derive_shared_secret(&state.local_keypair, &target_peer) {
            Ok(secret) => match orinox::crypto::encrypt_message(&secret, &payload_bytes) {
                Ok(enc) => payload_bytes = enc,
                Err(e) => {
                    state.print_system(&format!("Failed to encrypt DM: {e}"));
                    return InputAction::Continue;
                }
            },
            Err(e) => {
                state.print_system(&format!("Failed to derive shared secret: {e}"));
                return InputAction::Continue;
            }
        }

        let target_display = state.display_name(&target_peer);
        match swarm
            .behaviour_mut()
            .gossipsub
            .publish(dm_topic.clone(), payload_bytes.clone())
        {
            Ok(_) => state.print_message("you", "DM", &format!("→ {target_display}: {dm_text}")),
            Err(gossipsub::PublishError::InsufficientPeers) => {
                state.print_system("Peer not available yet. DM queued.");
                state.pending_messages.push_back(PendingMessage {
                    payload: payload_bytes,
                    display: format!(" → {target_display}]: {dm_text}"),
                    topic: dm_topic,
                });
            }
            Err(e) => state.print_system(&format!("Failed to send DM: {e}")),
        }
        return InputAction::Continue;
    }

    // /send <path> — offer a file for peer download.
    if let Some(path_str) = text.strip_prefix("/send ") {
        let path_str = path_str.trim();
        if path_str.is_empty() {
            state.print_system("Usage: /send <file_path>");
            return InputAction::Continue;
        }

        let path = Path::new(path_str);
        if !path.is_file() {
            state.print_system(&format!("File not found: {path_str}"));
            return InputAction::Continue;
        }

        let metadata = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) => {
                state.print_system(&format!("Cannot read file metadata: {e}"));
                return InputAction::Continue;
            }
        };

        let file_size = metadata.len();
        if file_size > 1024 * 1024 * 1024 {
            // 1 GiB limit
            state.print_system("File is too large (limit is 1 GiB)");
            return InputAction::Continue;
        }

        let filename = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        // Generate unique random file_id
        let random_bytes: [u8; 16] = rand::random();
        let file_id = random_bytes
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect::<String>();

        let absolute_path = match std::fs::canonicalize(path) {
            Ok(p) => p,
            Err(_) => path.to_path_buf(),
        };
        state
            .offered_files
            .insert(file_id.clone(), (filename.clone(), absolute_path));

        let payload =
            match build_file_offer_payload(&state.local_username, &filename, file_size, &file_id) {
                Ok(p) => p,
                Err(e) => {
                    state.print_system(&format!("Failed to serialize file offer payload: {e}"));
                    return InputAction::Continue;
                }
            };

        match swarm
            .behaviour_mut()
            .gossipsub
            .publish(state.current_topic.clone(), payload.as_bytes().to_vec())
        {
            Ok(_) => {
                let topic = state.current_topic_name.clone();
                let short_id = &file_id[..8];
                state.print_message(
                    "you",
                    &topic,
                    &format!("📎 Offered file: {filename} ({file_size} bytes) | ID: {short_id}"),
                );
            }
            Err(gossipsub::PublishError::InsufficientPeers) => {
                state.print_system("Waiting for peers to join... File offer queued.");
                state.pending_messages.push_back(PendingMessage {
                    payload: payload.into_bytes(),
                    display: format!("[{}] 📎 Offered file: {filename}", state.current_topic_name),
                    topic: state.current_topic.clone(),
                });
            }
            Err(e) => state.print_system(&format!("Failed to send file: {e}")),
        }
        return InputAction::Continue;
    }

    // /download <file_id_or_short_id> — download an offered file.
    if let Some(download_input) = text.strip_prefix("/download ") {
        let download_input = download_input.trim();
        if download_input.is_empty() {
            state.print_system("Usage: /download <file_id_or_short_id>");
            return InputAction::Continue;
        }

        let matched_offers: Vec<FileOffer> = state
            .available_files
            .values()
            .filter(|offer| offer.file_id.starts_with(download_input))
            .cloned()
            .collect();

        if matched_offers.is_empty() {
            state.print_system(&format!("No offered file matches ID: {download_input}"));
            return InputAction::Continue;
        }

        if matched_offers.len() > 1 {
            state.print_system(&format!(
                "Multiple offered files match ID prefix: {download_input}. Please be more specific."
            ));
            return InputAction::Continue;
        }

        let offer = &matched_offers[0];

        if state.downloads.contains_key(&offer.file_id) {
            state.print_system(&format!(
                "Download already in progress for file: {}",
                offer.filename
            ));
            return InputAction::Continue;
        }

        let recv_dir = Path::new(".").join(".orinox").join("received_files");
        if let Err(e) = std::fs::create_dir_all(&recv_dir) {
            state.print_system(&format!("Failed to create received_files directory: {e}"));
            return InputAction::Continue;
        }

        let temp_filename = format!(".tmp_{}", offer.file_id);
        let temp_path = recv_dir.join(temp_filename);

        use std::io::Seek;
        let (file_handle, start_chunk_index, received_bytes) = if temp_path.exists() {
            let metadata = match std::fs::metadata(&temp_path) {
                Ok(m) => m,
                Err(e) => {
                    state.print_system(&format!("Failed to read temporary file metadata: {e}"));
                    return InputAction::Continue;
                }
            };
            let temp_size = metadata.len();
            const CHUNK_SIZE: u64 = 64 * 1024;
            let chunk_index = temp_size / CHUNK_SIZE;
            let aligned_bytes = chunk_index * CHUNK_SIZE;

            let file_open_res = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&temp_path);

            let mut file = match file_open_res {
                Ok(f) => f,
                Err(e) => {
                    state.print_system(&format!("Failed to open temporary file: {e}"));
                    return InputAction::Continue;
                }
            };

            if let Err(e) = file.set_len(aligned_bytes) {
                state.print_system(&format!("Failed to truncate temporary file: {e}"));
                return InputAction::Continue;
            }

            if let Err(e) = file.seek(std::io::SeekFrom::Start(aligned_bytes)) {
                state.print_system(&format!("Failed to seek temporary file: {e}"));
                return InputAction::Continue;
            }

            (file, chunk_index, aligned_bytes)
        } else {
            let file = match std::fs::File::create(&temp_path) {
                Ok(f) => f,
                Err(e) => {
                    state.print_system(&format!("Failed to create temporary file: {e}"));
                    return InputAction::Continue;
                }
            };
            (file, 0, 0)
        };

        let active_download = ActiveDownload {
            file_id: offer.file_id.clone(),
            filename: offer.filename.clone(),
            size: offer.size,
            sender: offer.sender,
            received_bytes,
            next_chunk_index: start_chunk_index,
            file_handle,
            temp_path,
            start_time: std::time::Instant::now(),
            current_request_id: None,
        };

        state
            .downloads
            .insert(offer.file_id.clone(), active_download);

        if start_chunk_index > 0 {
            state.print_system(&format!(
                "Resuming download of {} from chunk {} ({} bytes already downloaded)...",
                offer.filename, start_chunk_index, received_bytes
            ));
        } else {
            state.print_system(&format!("Starting download of {}...", offer.filename));
        }

        let request = FileChunkRequest {
            file_id: offer.file_id.clone(),
            chunk_index: start_chunk_index,
        };
        let req_id = swarm
            .behaviour_mut()
            .request_response
            .send_request(&offer.sender, request);

        if let Some(download) = state.downloads.get_mut(&offer.file_id) {
            download.current_request_id = Some(req_id);
        }

        return InputAction::Continue;
    }

    if text == "/help" {
        state.print_system("Orinox Command Reference:");
        state.print_system("  /name <new_name>        - Change your username");
        state.print_system("  /join <room_name>       - Join/switch to a chat room");
        state.print_system(
            "  /leave                  - Leave the current room and return to global",
        );
        state.print_system("  /rooms                  - List all joined rooms");
        state.print_system("  /current                - Show the active room name");
        state.print_system("  /peers                  - List currently connected peers");
        state.print_system("  /alias <peer> <name>    - Assign a human-readable alias to a PeerId");
        state.print_system("  /aliases                - Show all set peer aliases");
        state.print_system("  /dm <peer> <msg>        - Send an encrypted direct message");
        state.print_system("  /send <file_path>       - Offer a file for peer download");
        state.print_system("  /download <id>          - Download an offered file by ID");
        state.print_system("  /history [N]            - View last N messages (default 20)");
        state.print_system("  /ban <peer> [reason]    - Ignore messages from a peer");
        state.print_system("  /unban <peer>           - Stop ignoring a peer");
        state.print_system("  /bans                   - List ignored peers");
        state.print_system("  /exit                   - Close the application");
        state.print_system("Navigation Keybindings:");
        state.print_system("  PageUp / PageDown       - Scroll chat message view");
        state.print_system("  Up / Down arrows        - Cycle through input history");
        return InputAction::Continue;
    }

    // Catch unrecognized slash commands before treating as a chat message.
    if text.starts_with('/') {
        state.print_system(&format!(
            "Unknown command: {text}. Available: /help, /name, /peers, /join, /leave, /current, /rooms, /alias, /aliases, /dm, /send, /download, /history, /ban, /unban, /bans, /exit"
        ));
        return InputAction::Continue;
    }

    // Regular chat message.
    let payload = match build_chat_payload(&state.local_username, text) {
        Ok(payload) => payload,
        Err(e) => {
            state.print_system(&format!("Failed to serialize message: {e}"));
            return InputAction::Continue;
        }
    };
    match swarm
        .behaviour_mut()
        .gossipsub
        .publish(state.current_topic.clone(), payload.as_bytes().to_vec())
    {
        Ok(_) => {
            let topic = state.current_topic_name.clone();
            state.print_message("you", &topic, text);
            state.storage.append_history(&HistoryEntry {
                username: state.local_username.clone(),
                message: text.to_string(),
                timestamp: Some(now_epoch_ms()),
                topic: state.current_topic_name.clone(),
            });
        }
        Err(gossipsub::PublishError::InsufficientPeers) => {
            state.print_system("Waiting for peers to join... Message queued.");
            state.pending_messages.push_back(PendingMessage {
                payload: payload.into_bytes(),
                display: format!("[{}]: {text}", state.current_topic_name),
                topic: state.current_topic.clone(),
            });
        }
        Err(e) => state.print_system(&format!("Failed to publish message: {e}")),
    }

    InputAction::Continue
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let port = args.port;
    let connect_urls = args.connect;
    let bootnode_urls = args.bootnodes;
    let log_level = args.log_level;
    let requested_name = args.name;
    init_logging(&log_level);
    println!("Starting orinox with port: {port}");
    println!("Starting orinox connection urls: {connect_urls:?}");
    println!("Starting orinox logs: {log_level:?}");

    let keypair = match get_or_create_identity() {
        Ok(keypair) => keypair,
        Err(e) => {
            eprintln!("Failed to initialize identity: {e}");
            std::process::exit(1);
        }
    };

    let local_peer_id = PeerId::from_public_key(&keypair.public());
    println!("Local peer id: {local_peer_id}");

    let storage = match Storage::new(Path::new(".")) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to initialize storage: {e}");
            std::process::exit(1);
        }
    };

    let chat_topic = gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC);
    let chat_topic_hash = chat_topic.hash();
    let local_username = requested_name.unwrap_or_else(|| format_peer_name(&local_peer_id));

    // Load persisted bans.
    let banned_peers = storage.load_bans();
    if !banned_peers.is_empty() {
        eprintln!(
            "Loaded {} banned peer(s) from blocked.json",
            banned_peers.len()
        );
    }

    // Load persisted aliases.
    let peer_aliases = storage.load_aliases();
    if !peer_aliases.is_empty() {
        eprintln!(
            "Loaded {} peer alias(es) from aliases.json",
            peer_aliases.len()
        );
    }

    // Load persisted rooms and build initial topic set.
    let saved_rooms = storage.load_rooms();
    let joined_topics = HashSet::from([GOSSIPSUB_TOPIC.to_string()]);
    let topic_names: HashMap<gossipsub::TopicHash, String> =
        HashMap::from([(chat_topic_hash.clone(), GOSSIPSUB_TOPIC.to_string())]);

    let mut state = ChatState {
        local_peer_id,
        current_topic: gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC),
        current_topic_name: GOSSIPSUB_TOPIC.to_string(),
        local_username,
        joined_topics,
        topic_names,
        pending_messages: VecDeque::new(),
        peer_aliases,
        banned_peers,
        storage,
        local_keypair: keypair.clone(),
        hello_published: false,
        scroll_offset: 0,
        input_history: Vec::new(),
        history_index: None,
        messages: Vec::new(),
        offered_files: HashMap::new(),
        available_files: HashMap::new(),
        downloads: HashMap::new(),
    };

    let mut swarm = match create_swarm(&keypair) {
        Ok(swarm) => swarm,
        Err(e) => {
            state.print_system(&format!("Failed to create swarm: {e}"));
            std::process::exit(1);
        }
    };

    // Re-subscribe to previously joined rooms.
    for room in &saved_rooms {
        if room == GOSSIPSUB_TOPIC {
            continue; // Already subscribed by default.
        }
        let topic = gossipsub::IdentTopic::new(room.as_str());
        let topic_hash = topic.hash();
        if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&topic) {
            state.print_system(&format!("Failed to re-join saved room {room}: {e}"));
        } else {
            state.joined_topics.insert(room.clone());
            state.topic_names.insert(topic_hash, room.clone());
        }
    }
    if !saved_rooms.is_empty() {
        let rejoined: Vec<_> = state
            .joined_topics
            .iter()
            .filter(|r| *r != GOSSIPSUB_TOPIC)
            .cloned()
            .collect();
        if !rejoined.is_empty() {
            state.print_system(&format!("Rejoined saved rooms: {}", rejoined.join(", ")));
        }
    }

    let listen_addr: Multiaddr = match format!("/ip4/0.0.0.0/tcp/{port}").parse() {
        Ok(addr) => addr,
        Err(e) => {
            state.print_system(&format!("Invalid listen address for port {port}: {e}"));
            std::process::exit(1);
        }
    };

    if let Err(e) = swarm.listen_on(listen_addr.clone()) {
        state.print_system(&format!("Failed to start listening on {listen_addr}: {e}"));
        std::process::exit(1);
    }
    println!("Swarm listening on {listen_addr}");

    for bootnode_url in bootnode_urls {
        let addr: Multiaddr = match bootnode_url.parse() {
            Ok(addr) => addr,
            Err(e) => {
                state.print_system(&format!(
                    "Skipping invalid bootnode address '{bootnode_url}': {e}"
                ));
                continue;
            }
        };

        // Extract peer id from multiaddr
        let mut addr_clone = addr.clone();
        if let Some(libp2p::multiaddr::Protocol::P2p(peer_id)) = addr_clone.pop() {
            println!("Adding bootnode {peer_id} at {addr_clone}");
            swarm
                .behaviour_mut()
                .kademlia
                .add_address(&peer_id, addr_clone);
        } else {
            state.print_system(&format!(
                "Bootnode address must include a peer ID (e.g., /p2p/...): {bootnode_url}"
            ));
        }
    }

    if let Err(e) = swarm.behaviour_mut().kademlia.bootstrap() {
        state.print_system(&format!("Failed to bootstrap Kademlia DHT: {e}"));
    }

    for connect_url in connect_urls {
        let remote_addr: Multiaddr = match connect_url.parse() {
            Ok(addr) => addr,
            Err(e) => {
                state.print_system(&format!(
                    "Skipping invalid --connect address '{connect_url}': {e}"
                ));
                continue;
            }
        };

        println!("Dialing {remote_addr}");
        if let Err(e) = swarm.dial(remote_addr.clone()) {
            state.print_system(&format!("Failed to dial {remote_addr}: {e}"));
        }
    }

    state.print_system("Commands: /name, /peers, /join, /leave, /current, /rooms, /alias, /aliases, /dm, /send, /history, /ban, /unban, /bans, /exit");

    if let Err(e) = orinox::tui_app::run_tui(
        &mut swarm,
        &mut state,
        |text, s, st| match handle_input(text, s, st) {
            InputAction::Exit => false,
            InputAction::Continue => true,
        },
        |event, s, st, peers| {
            handle_swarm_event(event, s, st, peers);
        },
        |s, st| {
            try_flush_pending_messages(s, st);
        },
    )
    .await
    {
        state.print_system(&format!("TUI Error: {}", e));
    }
}

pub fn handle_swarm_event(
    event: libp2p::swarm::SwarmEvent<orinox::behaviour::OrinoxBehaviourEvent>,
    swarm: &mut orinox::swarm::OrinoxSwarm,
    state: &mut orinox::state::ChatState,
    known_peers: &mut std::collections::HashSet<libp2p::PeerId>,
) {
    let local_peer_id = state.local_peer_id;

    match event {
        SwarmEvent::ConnectionEstablished {
            peer_id, endpoint, ..
        } => {
            let display = state.display_name(&peer_id);
            state.print_system(&format!("{display} ({peer_id}) connected via {endpoint:?}"));
        }
        SwarmEvent::ConnectionClosed { peer_id, .. } => {
            let display = state.display_name(&peer_id);
            state.print_system(&format!("{display} ({peer_id}) disconnected"));
        }
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::Gossipsub(gossipsub::Event::Subscribed {
            peer_id,
            topic,
        })) => {
            let topic_label = state
                .topic_names
                .get(&topic)
                .cloned()
                .unwrap_or_else(|| topic.to_string());
            let display = state.display_name(&peer_id);
            state.print_system(&format!("{display} joined {topic_label}"));

            if !state.hello_published && topic_label == GOSSIPSUB_TOPIC {
                let hello_payload = match build_chat_payload(
                    &state.local_username,
                    &format!("Hello from {}", state.local_username),
                ) {
                    Ok(payload) => payload,
                    Err(e) => {
                        state.print_system(&format!("Failed to build hello payload: {e}"));
                        String::new()
                    }
                };
                if !hello_payload.is_empty() {
                    let global_topic = gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC);
                    if try_publish_hello(swarm, state, &global_topic, &hello_payload) {
                        state.hello_published = true;
                        // Also show the message locally
                        let text = format!("Hello from {}", state.local_username);
                        state.print_message("you", GOSSIPSUB_TOPIC, &text);
                        state.storage.append_history(&HistoryEntry {
                            username: state.local_username.clone(),
                            message: text,
                            timestamp: Some(now_epoch_ms()),
                            topic: GOSSIPSUB_TOPIC.to_string(),
                        });
                    }
                }
            }
        }
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::Gossipsub(gossipsub::Event::Message {
            propagation_source,
            message,
            ..
        })) => {
            let sender = message.source.unwrap_or(propagation_source);
            if sender == local_peer_id {
                return;
            }

            // Filter banned peers.
            if state.is_banned(&sender) {
                return;
            }

            let topic_label = state
                .topic_names
                .get(&message.topic)
                .cloned()
                .unwrap_or_else(|| message.topic.to_string());

            // Detect if this is a DM topic.
            let is_dm = topic_label.starts_with("dm-");

            // Attempt to decrypt the payload if it's a DM.
            let mut payload_bytes = message.data.clone();
            if is_dm {
                if let Ok(secret) =
                    orinox::crypto::derive_shared_secret(&state.local_keypair, &sender)
                {
                    if let Ok(dec) = orinox::crypto::decrypt_message(&secret, &payload_bytes) {
                        payload_bytes = dec;
                    } else {
                        state.print_system(&format!("Failed to decrypt DM from {sender}"));
                        return;
                    }
                } else {
                    state.print_system(&format!("Failed to derive secret for DM from {sender}"));
                    return;
                }
            }

            match serde_json::from_slice::<ChatMessage>(&payload_bytes) {
                Ok(chat) => {
                    let display_sender = state.display_name(&sender);

                    if let Some(file_data) = chat.file {
                        let file_size = file_data.size;
                        if let Some(ref file_id) = file_data.file_id {
                            let offer = FileOffer {
                                file_id: file_id.clone(),
                                filename: file_data.filename.clone(),
                                size: file_size,
                                sender,
                            };
                            state.available_files.insert(file_id.clone(), offer);

                            let short_id = &file_id[..8];
                            let offer_msg = format!(
                                "📎 Offered file: {} ({} bytes) | ID: {} | Type '/download {}' to fetch",
                                file_data.filename, file_size, short_id, short_id
                            );

                            if is_dm {
                                state.print_message_with_timestamp(
                                    &display_sender,
                                    "DM",
                                    &offer_msg,
                                    chat.timestamp,
                                );
                            } else {
                                state.print_message_with_timestamp(
                                    &display_sender,
                                    &topic_label,
                                    &offer_msg,
                                    chat.timestamp,
                                );
                            }
                        } else {
                            if is_dm {
                                state.print_message_with_timestamp(
                                    &display_sender,
                                    "DM",
                                    &format!(
                                        "Sent file {} ({} bytes)",
                                        file_data.filename, file_size
                                    ),
                                    chat.timestamp,
                                );
                            } else {
                                state.print_message_with_timestamp(
                                    &display_sender,
                                    &topic_label,
                                    &format!(
                                        "Sent file {} ({} bytes)",
                                        file_data.filename, file_size
                                    ),
                                    chat.timestamp,
                                );
                            }
                            handle_received_file(
                                Path::new("."),
                                &file_data,
                                &display_sender,
                                state,
                            );
                        }
                    } else {
                        if is_dm {
                            state.print_message_with_timestamp(
                                &display_sender,
                                "DM",
                                &chat.message,
                                chat.timestamp,
                            );
                        } else {
                            state.print_message_with_timestamp(
                                &display_sender,
                                &topic_label,
                                &chat.message,
                                chat.timestamp,
                            );
                        }

                        // Log to history.
                        state
                            .storage
                            .append_history(&orinox::storage::HistoryEntry {
                                username: chat.username,
                                message: chat.message,
                                timestamp: chat.timestamp,
                                topic: topic_label.clone(),
                            });
                    }
                }
                Err(_) => {
                    let fallback = String::from_utf8_lossy(&payload_bytes);
                    if is_dm {
                        state.print_message(&sender.to_string(), "DM", &fallback);
                    } else {
                        state.print_message(&sender.to_string(), &topic_label, &fallback);
                    }
                }
            }
        }
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::Mdns(event)) => match event {
            MdnsEvent::Discovered(peers) => {
                for (peer_id, multiaddr) in peers {
                    if peer_id == local_peer_id {
                        continue;
                    }
                    if known_peers.contains(&peer_id) {
                        continue;
                    }

                    known_peers.insert(peer_id);
                    let display = state.display_name(&peer_id);
                    state.print_system(&format!("Discovered peer via mDNS: {display} ({peer_id})"));
                    swarm.behaviour_mut().gossipsub.add_explicit_peer(&peer_id);

                    if swarm.is_connected(&peer_id) {
                        continue;
                    }
                    state.print_system(&format!("Connecting to {display} via {multiaddr}"));
                    if let Err(e) = swarm.dial(multiaddr.clone()) {
                        state.print_system(&format!("Failed to dial {multiaddr}: {e}"));
                    }
                }
            }
            MdnsEvent::Expired(peers) => {
                for (peer_id, _multiaddr) in peers {
                    if peer_id == local_peer_id {
                        continue;
                    }
                    if !known_peers.remove(&peer_id) {
                        continue;
                    }
                    swarm
                        .behaviour_mut()
                        .gossipsub
                        .remove_explicit_peer(&peer_id);
                    let display = state.display_name(&peer_id);
                    state.print_system(&format!("Peer expired: {display} ({peer_id})"));
                }
            }
        },
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::Kademlia(event)) => {
            use libp2p::kad;
            match event {
                kad::Event::RoutingUpdated {
                    peer,
                    is_new_peer,
                    addresses,
                    ..
                } if is_new_peer && peer != local_peer_id && !known_peers.contains(&peer) => {
                    known_peers.insert(peer);
                    let display = state.display_name(&peer);
                    state
                        .print_system(&format!("Discovered peer via Kademlia: {display} ({peer})"));
                    swarm.behaviour_mut().gossipsub.add_explicit_peer(&peer);

                    if !swarm.is_connected(&peer) {
                        let first_addr = addresses.iter().next();
                        if let Some(addr) = first_addr {
                            state.print_system(&format!("Connecting to {display} via {addr}"));
                            let _ = swarm.dial(addr.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::Identify(event)) => {
            use libp2p::identify;
            if let identify::Event::Received { peer_id, info, .. } = event {
                for addr in info.listen_addrs {
                    swarm.behaviour_mut().kademlia.add_address(&peer_id, addr);
                }
            }
        }
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::RelayClient(_event)) => {
            // Relay client events can be logged if needed
        }
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::Dcutr(_event)) => {
            // DCUtR events can be logged if needed
        }
        SwarmEvent::Behaviour(OrinoxBehaviourEvent::RequestResponse(event)) => {
            handle_request_response_event(event, swarm, state);
        }
        SwarmEvent::OutgoingConnectionError { peer_id, error, .. } => match peer_id {
            Some(peer_id) => {
                state.print_system(&format!("Outgoing connection error to {peer_id}: {error}"))
            }
            None => state.print_system(&format!("Outgoing connection error: {error}")),
        },
        SwarmEvent::IncomingConnectionError {
            send_back_addr,
            error,
            ..
        } => {
            state.print_system(&format!(
                "Incoming connection error from {send_back_addr}: {error}"
            ));
        }
        SwarmEvent::NewListenAddr { address, .. } => {
            state.print_system(&format!("Listening on {address}"));
        }
        _ => {}
    }
}

fn handle_request_response_event(
    event: libp2p::request_response::Event<FileChunkRequest, FileChunkResponse>,
    swarm: &mut OrinoxSwarm,
    state: &mut ChatState,
) {
    use libp2p::request_response::{Event, Message};

    match event {
        Event::Message { peer, message } => match message {
            Message::Request {
                request_id: _,
                request,
                channel,
            } => {
                let response = handle_chunk_request(request, state);
                let _ = swarm
                    .behaviour_mut()
                    .request_response
                    .send_response(channel, response);
            }
            Message::Response {
                request_id,
                response,
            } => {
                handle_chunk_response(response, request_id, peer, swarm, state);
            }
        },
        Event::OutboundFailure {
            peer,
            request_id,
            error,
        } => {
            let mut failed_file_id = None;
            for (file_id, download) in &state.downloads {
                if download.current_request_id == Some(request_id) {
                    failed_file_id = Some(file_id.clone());
                    break;
                }
            }

            if let Some(download) =
                failed_file_id.and_then(|file_id| state.downloads.remove(&file_id))
            {
                let display_peer = state.display_name(&peer);
                state.print_system(&format!(
                    "❌ Download of {} failed: connection error with {} ({}). Run /download again to resume.",
                    download.filename, display_peer, error
                ));
                drop(download.file_handle);
            }
        }
        Event::InboundFailure {
            peer: _,
            request_id: _,
            error: _,
        } => {}
        _ => {}
    }
}

fn handle_chunk_request(request: FileChunkRequest, state: &mut ChatState) -> FileChunkResponse {
    use std::io::{Read, Seek, SeekFrom};
    const CHUNK_SIZE: u64 = 64 * 1024; // 64 KiB chunks

    let offered = match state.offered_files.get(&request.file_id) {
        Some(o) => o,
        None => {
            return FileChunkResponse {
                file_id: request.file_id,
                chunk_index: request.chunk_index,
                data: Err("File not offered by this peer".to_string()),
                is_last: true,
            };
        }
    };

    let path = &offered.1;
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            return FileChunkResponse {
                file_id: request.file_id,
                chunk_index: request.chunk_index,
                data: Err(format!("Failed to open file: {e}")),
                is_last: true,
            };
        }
    };

    let metadata = match file.metadata() {
        Ok(m) => m,
        Err(e) => {
            return FileChunkResponse {
                file_id: request.file_id,
                chunk_index: request.chunk_index,
                data: Err(format!("Failed to read metadata: {e}")),
                is_last: true,
            };
        }
    };

    let file_size = metadata.len();
    let offset = request.chunk_index * CHUNK_SIZE;

    if offset >= file_size {
        return FileChunkResponse {
            file_id: request.file_id,
            chunk_index: request.chunk_index,
            data: Ok(Vec::new()),
            is_last: true,
        };
    }

    if let Err(e) = file.seek(SeekFrom::Start(offset)) {
        return FileChunkResponse {
            file_id: request.file_id,
            chunk_index: request.chunk_index,
            data: Err(format!("Seek failed: {e}")),
            is_last: true,
        };
    }

    let remaining = file_size - offset;
    let to_read = remaining.min(CHUNK_SIZE) as usize;
    let mut buffer = vec![0u8; to_read];

    match file.read_exact(&mut buffer) {
        Ok(_) => {
            let is_last = offset + to_read as u64 >= file_size;
            FileChunkResponse {
                file_id: request.file_id,
                chunk_index: request.chunk_index,
                data: Ok(buffer),
                is_last,
            }
        }
        Err(e) => FileChunkResponse {
            file_id: request.file_id,
            chunk_index: request.chunk_index,
            data: Err(format!("Read failed: {e}")),
            is_last: true,
        },
    }
}

fn handle_chunk_response(
    response: FileChunkResponse,
    _request_id: libp2p::request_response::OutboundRequestId,
    peer: PeerId,
    swarm: &mut OrinoxSwarm,
    state: &mut ChatState,
) {
    use std::io::Write;

    let file_id = response.file_id.clone();

    // First, inspect download metadata in a short read-only borrow block
    let (filename, total_size) = {
        let download = match state.downloads.get(&file_id) {
            Some(d) => d,
            None => return,
        };
        (download.filename.clone(), download.size)
    };

    let chunk_bytes = match response.data {
        Ok(bytes) => bytes,
        Err(e) => {
            state.print_system(&format!(
                "❌ Download of {} failed: peer error: {}. Run /download again to resume.",
                filename, e
            ));
            if let Some(d) = state.downloads.remove(&file_id) {
                drop(d.file_handle);
            }
            return;
        }
    };

    // Write chunk using a short block
    let write_result = {
        let download = match state.downloads.get_mut(&file_id) {
            Some(d) => d,
            None => return,
        };
        if response.chunk_index != download.next_chunk_index {
            return;
        }
        download.file_handle.write_all(&chunk_bytes)
    };

    if let Err(e) = write_result {
        state.print_system(&format!(
            "❌ Download of {} failed: write error: {}",
            filename, e
        ));
        if let Some(d) = state.downloads.remove(&file_id) {
            drop(d.file_handle);
            let _ = std::fs::remove_file(d.temp_path);
        }
        return;
    }

    // Update progress using a short block
    let (new_received_bytes, new_next_chunk_index) = {
        let download = match state.downloads.get_mut(&file_id) {
            Some(d) => d,
            None => return,
        };
        download.received_bytes += chunk_bytes.len() as u64;
        download.next_chunk_index += 1;
        (download.received_bytes, download.next_chunk_index)
    };

    let prev_progress_mb = (new_received_bytes - chunk_bytes.len() as u64) / (1024 * 1024);
    let curr_progress_mb = new_received_bytes / (1024 * 1024);

    if curr_progress_mb > prev_progress_mb && !response.is_last {
        let percent = if total_size > 0 {
            (new_received_bytes * 100) / total_size
        } else {
            0
        };
        state.print_system(&format!(
            "Downloading {}... {}% ({} MiB)",
            filename, percent, curr_progress_mb
        ));
    }

    if response.is_last {
        if let Some(d) = state.downloads.remove(&file_id) {
            drop(d.file_handle);

            let recv_dir = Path::new(".").join(".orinox").join("received_files");
            let safe_name = Path::new(&d.filename)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let dest_path = recv_dir.join(safe_name.as_ref());

            if let Err(e) = std::fs::rename(&d.temp_path, &dest_path) {
                state.print_system(&format!(
                    "❌ Failed to save downloaded file {}: {}",
                    d.filename, e
                ));
                let _ = std::fs::remove_file(d.temp_path);
            } else {
                let duration = d.start_time.elapsed().as_secs_f64();
                let speed = if duration > 0.0 {
                    (d.received_bytes as f64) / (1024.0 * 1024.0) / duration
                } else {
                    0.0
                };
                let display_peer = state.display_name(&peer);
                state.print_system(&format!(
                    "✅ Downloaded {} from {} in {:.2}s ({:.2} MiB/s). Saved to {}",
                    d.filename,
                    display_peer,
                    duration,
                    speed,
                    dest_path.display()
                ));
            }
        }
    } else {
        let request = FileChunkRequest {
            file_id: file_id.clone(),
            chunk_index: new_next_chunk_index,
        };
        let req_id = swarm
            .behaviour_mut()
            .request_response
            .send_request(&peer, request);
        if let Some(download) = state.downloads.get_mut(&file_id) {
            download.current_request_id = Some(req_id);
        }
    }
}
