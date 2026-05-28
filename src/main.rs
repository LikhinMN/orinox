use chrono::{Local, TimeZone, Utc};
use clap::{Parser, ValueEnum};
use futures::StreamExt;
use libp2p::Multiaddr;
use libp2p::PeerId;
use libp2p::gossipsub;
use libp2p::mdns::Event as MdnsEvent;
use libp2p::swarm::SwarmEvent;
use orinox::behaviour::{GOSSIPSUB_TOPIC, OrinoxBehaviourEvent};
use orinox::identity::get_or_create_identity;
use orinox::swarm::{OrinoxSwarm, create_swarm};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use tokio::io::{self, AsyncBufReadExt, BufReader};
use tokio::time::{self, Duration, MissedTickBehavior};
use tracing_subscriber::EnvFilter;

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

    /// Logging level
    #[arg(short = 'l', long, value_enum, default_value_t = LogLevel::Info, value_name = "LEVEL")]
    log_level: LogLevel,

    /// Username displayed in chat (default: auto-generated)
    #[arg(short = 'n', long, value_name = "NAME")]
    name: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ChatMessage {
    username: String,
    message: String,
    /// Milliseconds since Unix epoch (UTC).
    #[serde(default)]
    timestamp: Option<i64>,
}

struct PendingMessage {
    payload: String,
    display: String,
    topic: gossipsub::IdentTopic,
}

/// Mutable chat state passed to the input handler so `main()` stays thin.
struct ChatState {
    local_peer_id: PeerId,
    current_topic: gossipsub::IdentTopic,
    current_topic_name: String,
    local_username: String,
    joined_topics: HashSet<String>,
    topic_names: HashMap<gossipsub::TopicHash, String>,
    pending_messages: VecDeque<PendingMessage>,
    /// User-defined aliases for peer IDs (peer_id → display name).
    peer_aliases: HashMap<PeerId, String>,
}

/// Return value from [`handle_input`] telling the event loop what to do next.
enum InputAction {
    Continue,
    Exit,
}

impl ChatState {
    /// Resolve a display name for a peer: alias if set, otherwise short ID.
    fn display_name(&self, peer_id: &PeerId) -> String {
        if let Some(alias) = self.peer_aliases.get(peer_id) {
            alias.clone()
        } else {
            format_peer_name(peer_id)
        }
    }
}

fn format_peer_name(peer_id: &PeerId) -> String {
    let peer_text = peer_id.to_string();
    let short = peer_text.chars().take(8).collect::<String>();
    format!("user_{short}")
}

/// Format a UTC epoch-millis timestamp into local `[HH:MM]` display.
fn format_timestamp(epoch_ms: Option<i64>) -> String {
    match epoch_ms {
        Some(ms) => {
            let utc_dt = Utc
                .timestamp_millis_opt(ms)
                .single()
                .unwrap_or_else(Utc::now);
            let local_dt = utc_dt.with_timezone(&Local);
            format!("[{}]", local_dt.format("%H:%M"))
        }
        None => String::new(),
    }
}

fn now_epoch_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn build_chat_payload(username: &str, message: &str) -> Result<String, serde_json::Error> {
    serde_json::to_string(&ChatMessage {
        username: username.to_string(),
        message: message.to_string(),
        timestamp: Some(now_epoch_ms()),
    })
}

fn print_system(message: &str) {
    println!("[system] {message}");
}

fn print_prompt() {
    print!("> ");
    let _ = std::io::stdout().flush();
}

fn try_publish_hello(
    swarm: &mut OrinoxSwarm,
    chat_topic: &gossipsub::IdentTopic,
    hello_message: &str,
) -> bool {
    match swarm
        .behaviour_mut()
        .gossipsub
        .publish(chat_topic.clone(), hello_message.as_bytes())
    {
        Ok(_) => {
            print_system("Published hello message");
            true
        }
        Err(gossipsub::PublishError::InsufficientPeers) => false,
        Err(e) => {
            eprintln!("Failed to publish hello message: {e}");
            false
        }
    }
}

fn try_flush_pending_messages(
    swarm: &mut OrinoxSwarm,
    pending_messages: &mut VecDeque<PendingMessage>,
) {
    while let Some(message) = pending_messages.pop_front() {
        match swarm
            .behaviour_mut()
            .gossipsub
            .publish(message.topic.clone(), message.payload.as_bytes().to_vec())
        {
            Ok(_) => println!("[you]{} (sent)", message.display),
            Err(gossipsub::PublishError::InsufficientPeers) => {
                pending_messages.push_front(message);
                break;
            }
            Err(e) => eprintln!("Failed to publish queued message: {e}"),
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

/// Process a single line of user input, dispatching commands or publishing chat
/// messages. Returns [`InputAction::Exit`] when the user types `/exit`.
fn handle_input(text: &str, swarm: &mut OrinoxSwarm, state: &mut ChatState) -> InputAction {
    if text == "/exit" {
        print_system("Exiting...");
        return InputAction::Exit;
    }

    if let Some(new_name) = text.strip_prefix("/name ") {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            print_system("Usage: /name <your_name>");
        } else {
            state.local_username = new_name.to_string();
            print_system(&format!("Username changed to {}", state.local_username));
        }
        return InputAction::Continue;
    }

    if text == "/peers" {
        print_system("Connected peers:");
        for peer_id in swarm.connected_peers() {
            let display = state.display_name(peer_id);
            println!("  - {display} ({peer_id})");
        }
        return InputAction::Continue;
    }

    if text == "/current" {
        print_system(&format!("Current room: {}", state.current_topic_name));
        return InputAction::Continue;
    }

    if text == "/rooms" {
        let mut rooms: Vec<_> = state.joined_topics.iter().cloned().collect();
        rooms.sort();
        if rooms.is_empty() {
            print_system("No joined rooms.");
        } else {
            print_system(&format!("Joined rooms: {}", rooms.join(", ")));
        }
        return InputAction::Continue;
    }

    if let Some(room_name) = text.strip_prefix("/join ") {
        let room_name = room_name.trim();
        if room_name.is_empty() {
            print_system("Usage: /join <room>");
            return InputAction::Continue;
        }
        if room_name == state.current_topic_name {
            print_system(&format!("Already in room: {room_name}"));
            return InputAction::Continue;
        }

        let new_topic = gossipsub::IdentTopic::new(room_name);
        let new_topic_hash = new_topic.hash();
        let needs_subscribe = !state.joined_topics.contains(room_name);
        if needs_subscribe {
            if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&new_topic) {
                eprintln!("Failed to join room {room_name}: {e}");
                return InputAction::Continue;
            }
            state.joined_topics.insert(room_name.to_string());
            state
                .topic_names
                .insert(new_topic_hash.clone(), room_name.to_string());
        }

        // Switch the active room without unsubscribing from the previous one.
        // The user can explicitly `/leave` a room to unsubscribe.
        state.current_topic = new_topic;
        state.current_topic_name = room_name.to_string();
        print_system(&format!("Switched to room: {}", state.current_topic_name));
        return InputAction::Continue;
    }

    if text == "/leave" {
        if state.current_topic_name == GOSSIPSUB_TOPIC {
            print_system("Cannot leave the global room.");
            return InputAction::Continue;
        }

        if let Err(e) = swarm
            .behaviour_mut()
            .gossipsub
            .unsubscribe(&state.current_topic)
        {
            eprintln!("Failed to leave room {}: {e}", state.current_topic_name);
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
                eprintln!("Failed to re-join global room: {e}");
                state.joined_topics.remove(GOSSIPSUB_TOPIC);
            } else {
                state
                    .topic_names
                    .insert(state.current_topic.hash(), GOSSIPSUB_TOPIC.to_string());
            }
        }

        print_system("Returned to room: orinox-global");
        return InputAction::Continue;
    }

    // /alias <peer_id_or_alias> <new_alias> — assign a human-readable name to a peer.
    if let Some(rest) = text.strip_prefix("/alias ") {
        let parts: Vec<&str> = rest.splitn(2, ' ').collect();
        if parts.len() < 2 || parts[1].trim().is_empty() {
            print_system("Usage: /alias <peer_id> <name>");
            return InputAction::Continue;
        }
        let peer_input = parts[0].trim();
        let alias = parts[1].trim();

        match resolve_peer(peer_input, state) {
            Some(peer_id) => {
                state.peer_aliases.insert(peer_id, alias.to_string());
                print_system(&format!("Alias set: {peer_id} → {alias}"));
            }
            None => {
                print_system(&format!("Unknown peer: {peer_input}"));
            }
        }
        return InputAction::Continue;
    }

    if text == "/aliases" {
        if state.peer_aliases.is_empty() {
            print_system("No aliases set.");
        } else {
            print_system("Peer aliases:");
            let mut entries: Vec<_> = state.peer_aliases.iter().collect();
            entries.sort_by_key(|(_, alias)| alias.to_lowercase());
            for (peer_id, alias) in entries {
                println!("  - {alias} ({peer_id})");
            }
        }
        return InputAction::Continue;
    }

    // /dm <peer_id_or_alias> <message> — send a direct message via a private topic.
    if let Some(rest) = text.strip_prefix("/dm ") {
        let parts: Vec<&str> = rest.splitn(2, ' ').collect();
        if parts.len() < 2 || parts[1].trim().is_empty() {
            print_system("Usage: /dm <peer_id_or_alias> <message>");
            return InputAction::Continue;
        }
        let target_input = parts[0].trim();
        let dm_text = parts[1].trim();

        let target_peer = match resolve_peer(target_input, state) {
            Some(pid) => pid,
            None => {
                print_system(&format!(
                    "Unknown peer: {target_input}. Use a full peer ID or an alias set via /alias."
                ));
                return InputAction::Continue;
            }
        };

        if target_peer == state.local_peer_id {
            print_system("Cannot DM yourself.");
            return InputAction::Continue;
        }

        let topic_name = dm_topic_name(&state.local_peer_id, &target_peer);
        let dm_topic = gossipsub::IdentTopic::new(&topic_name);
        let dm_topic_hash = dm_topic.hash();

        // Subscribe to the DM topic if not already subscribed.
        if !state.joined_topics.contains(&topic_name) {
            if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&dm_topic) {
                eprintln!("Failed to subscribe to DM topic: {e}");
                return InputAction::Continue;
            }
            state.joined_topics.insert(topic_name.clone());
            state.topic_names.insert(dm_topic_hash, topic_name.clone());
        }

        let payload = match build_chat_payload(&state.local_username, dm_text) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("Failed to serialize DM: {e}");
                return InputAction::Continue;
            }
        };

        let target_display = state.display_name(&target_peer);
        match swarm
            .behaviour_mut()
            .gossipsub
            .publish(dm_topic.clone(), payload.as_bytes().to_vec())
        {
            Ok(_) => println!("[you → {target_display}]: {dm_text}"),
            Err(gossipsub::PublishError::InsufficientPeers) => {
                eprintln!("Peer not available yet. DM queued.");
                state.pending_messages.push_back(PendingMessage {
                    payload,
                    display: format!(" → {target_display}]: {dm_text}"),
                    topic: dm_topic,
                });
            }
            Err(e) => eprintln!("Failed to send DM: {e}"),
        }
        return InputAction::Continue;
    }

    // Catch unrecognized slash commands before treating as a chat message.
    if text.starts_with('/') {
        print_system(&format!(
            "Unknown command: {text}. Available: /name, /peers, /join, /leave, /current, /rooms, /alias, /aliases, /dm, /exit"
        ));
        return InputAction::Continue;
    }

    // Regular chat message.
    let payload = match build_chat_payload(&state.local_username, text) {
        Ok(payload) => payload,
        Err(e) => {
            eprintln!("Failed to serialize message: {e}");
            return InputAction::Continue;
        }
    };
    match swarm
        .behaviour_mut()
        .gossipsub
        .publish(state.current_topic.clone(), payload.as_bytes().to_vec())
    {
        Ok(_) => println!("[you][{}]: {text}", state.current_topic_name),
        Err(gossipsub::PublishError::InsufficientPeers) => {
            eprintln!("Waiting for peers to join... Message queued.");
            state.pending_messages.push_back(PendingMessage {
                payload,
                display: format!("[{}]: {text}", state.current_topic_name),
                topic: state.current_topic.clone(),
            });
        }
        Err(e) => eprintln!("Failed to publish message: {e}"),
    }

    InputAction::Continue
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let port = args.port;
    let connect_urls = args.connect;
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

    let chat_topic = gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC);
    let chat_topic_hash = chat_topic.hash();
    let local_username = requested_name.unwrap_or_else(|| format_peer_name(&local_peer_id));
    let hello_payload =
        match build_chat_payload(&local_username, &format!("Hello from {local_username}")) {
            Ok(payload) => payload,
            Err(e) => {
                eprintln!("Failed to build hello payload: {e}");
                std::process::exit(1);
            }
        };
    let mut hello_published = false;

    let mut state = ChatState {
        local_peer_id,
        current_topic: gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC),
        current_topic_name: GOSSIPSUB_TOPIC.to_string(),
        local_username,
        joined_topics: HashSet::from([GOSSIPSUB_TOPIC.to_string()]),
        topic_names: HashMap::from([(chat_topic_hash.clone(), GOSSIPSUB_TOPIC.to_string())]),
        pending_messages: VecDeque::new(),
        peer_aliases: HashMap::new(),
    };

    let mut swarm = match create_swarm(&keypair) {
        Ok(swarm) => swarm,
        Err(e) => {
            eprintln!("Failed to create swarm: {e}");
            std::process::exit(1);
        }
    };

    let listen_addr: Multiaddr = match format!("/ip4/0.0.0.0/tcp/{port}").parse() {
        Ok(addr) => addr,
        Err(e) => {
            eprintln!("Invalid listen address for port {port}: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = swarm.listen_on(listen_addr.clone()) {
        eprintln!("Failed to start listening on {listen_addr}: {e}");
        std::process::exit(1);
    }
    println!("Swarm listening on {listen_addr}");

    for connect_url in connect_urls {
        let remote_addr: Multiaddr = match connect_url.parse() {
            Ok(addr) => addr,
            Err(e) => {
                eprintln!("Skipping invalid --connect address '{connect_url}': {e}");
                continue;
            }
        };

        println!("Dialing {remote_addr}");
        if let Err(e) = swarm.dial(remote_addr.clone()) {
            eprintln!("Failed to dial {remote_addr}: {e}");
        }
    }

    let stdin = io::stdin();
    let mut stdin_lines = BufReader::new(stdin).lines();
    let mut stdin_closed = false;
    let mut known_peers = HashSet::new();
    let mut retry_interval = time::interval(Duration::from_millis(500));
    retry_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    print_system(&format!(
        "Type a message and press Enter to publish to {GOSSIPSUB_TOPIC} (commands: /name, /peers, /join, /leave, /current, /rooms, /alias, /aliases, /dm, /exit)"
    ));
    print_prompt();

    loop {
        tokio::select! {
            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::ConnectionEstablished { peer_id, endpoint, .. } => {
                        let display = state.display_name(&peer_id);
                        print_system(&format!("{display} ({peer_id}) connected via {endpoint:?}"));
                    }
                    SwarmEvent::ConnectionClosed { peer_id, .. } => {
                        let display = state.display_name(&peer_id);
                        print_system(&format!("{display} ({peer_id}) disconnected"));
                    }
                    SwarmEvent::Behaviour(OrinoxBehaviourEvent::Gossipsub(
                        gossipsub::Event::Subscribed { peer_id, topic }
                    )) => {
                        let topic_label = state.topic_names
                            .get(&topic)
                            .cloned()
                            .unwrap_or_else(|| topic.to_string());
                        let display = state.display_name(&peer_id);
                        print_system(&format!("{display} joined {topic_label}"));
                        if topic == chat_topic_hash && !hello_published {
                            hello_published = try_publish_hello(&mut swarm, &chat_topic, &hello_payload);
                        }
                    }
                    SwarmEvent::Behaviour(OrinoxBehaviourEvent::Gossipsub(
                        gossipsub::Event::Message {
                            propagation_source,
                            message,
                            ..
                        }
                    )) => {
                        let sender = message.source.unwrap_or(propagation_source);
                        if sender == local_peer_id {
                            continue;
                        }

                        let topic_label = state.topic_names
                            .get(&message.topic)
                            .cloned()
                            .unwrap_or_else(|| message.topic.to_string());

                        // Detect if this is a DM topic.
                        let is_dm = topic_label.starts_with("dm-");

                        match serde_json::from_slice::<ChatMessage>(&message.data) {
                            Ok(chat) => {
                                let ts = format_timestamp(chat.timestamp);
                                if is_dm {
                                    println!("{ts}[DM from {}]: {}", chat.username, chat.message);
                                } else {
                                    println!("{ts}[{}][{}]: {}", chat.username, topic_label, chat.message);
                                }
                            }
                            Err(_) => {
                                let fallback = String::from_utf8_lossy(&message.data);
                                if is_dm {
                                    println!("[DM from {sender}]: {fallback}");
                                } else {
                                    println!("[{sender}][{topic_label}]: {fallback}");
                                }
                            }
                        }
                    }
                    SwarmEvent::Behaviour(OrinoxBehaviourEvent::Mdns(event)) => {
                        match event {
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
                                    print_system(&format!("Discovered peer: {display} ({peer_id})"));
                                    swarm.behaviour_mut().gossipsub.add_explicit_peer(&peer_id);

                                    if swarm.is_connected(&peer_id) {
                                        continue;
                                    }
                                    print_system(&format!("Connecting to {display} via {multiaddr}"));
                                    if let Err(e) = swarm.dial(multiaddr.clone()) {
                                        eprintln!("Failed to dial {multiaddr}: {e}");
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
                                    swarm.behaviour_mut().gossipsub.remove_explicit_peer(&peer_id);
                                    let display = state.display_name(&peer_id);
                                    print_system(&format!("Peer expired: {display} ({peer_id})"));
                                }
                            }
                        }
                    }
                    SwarmEvent::OutgoingConnectionError { peer_id, error, .. } => {
                        match peer_id {
                            Some(peer_id) => eprintln!("Outgoing connection error to {peer_id}: {error}"),
                            None => eprintln!("Outgoing connection error: {error}"),
                        }
                    }
                    SwarmEvent::IncomingConnectionError { send_back_addr, error, .. } => {
                        eprintln!("Incoming connection error from {send_back_addr}: {error}");
                    }
                    SwarmEvent::NewListenAddr { address, .. } => {
                        print_system(&format!("Listening on {address}"));
                    }
                    _ => {}
                }

                try_flush_pending_messages(&mut swarm, &mut state.pending_messages);
                if !stdin_closed {
                    print_prompt();
                }
            }
            line_result = stdin_lines.next_line(), if !stdin_closed => {
                match line_result {
                    Ok(Some(line)) => {
                        let text = line.trim();
                        if text.is_empty() {
                            print_prompt();
                            continue;
                        }

                        match handle_input(text, &mut swarm, &mut state) {
                            InputAction::Exit => break,
                            InputAction::Continue => {}
                        }
                        print_prompt();
                    }
                    Ok(None) => {
                        stdin_closed = true;
                        eprintln!("Standard input closed; continuing to process swarm events");
                    }
                    Err(e) => {
                        eprintln!("Failed to read input: {e}");
                        print_prompt();
                    }
                }
            }
            _ = retry_interval.tick(), if !state.pending_messages.is_empty() => {
                try_flush_pending_messages(&mut swarm, &mut state.pending_messages);
                if !stdin_closed {
                    print_prompt();
                }
            }
        }
    }
}
