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
}

struct PendingMessage {
    payload: String,
    display: String,
    topic: gossipsub::IdentTopic,
}

fn format_peer_name(peer_id: &PeerId) -> String {
    let peer_text = peer_id.to_string();
    let short = peer_text.chars().take(8).collect::<String>();
    format!("user_{short}")
}

fn build_chat_payload(username: &str, message: &str) -> Result<String, serde_json::Error> {
    serde_json::to_string(&ChatMessage {
        username: username.to_string(),
        message: message.to_string(),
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
    let pending_count = pending_messages.len();
    for _ in 0..pending_count {
        let Some(message) = pending_messages.pop_front() else {
            break;
        };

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
    let filter = match std::env::var("RUST_LOG") {
        Ok(value) => EnvFilter::new(value),
        Err(_) => {
            let level = match log_level {
                LogLevel::Error => "error",
                LogLevel::Warn => "warn",
                LogLevel::Info => "info",
                LogLevel::Debug => "debug",
                LogLevel::Trace => "trace",
            };
            EnvFilter::new(format!("orinox={level},libp2p={level}"))
        }
    };

    tracing_subscriber::fmt().with_env_filter(filter).init();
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
    let mut current_topic = gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC);
    let mut current_topic_name = GOSSIPSUB_TOPIC.to_string();
    let mut local_username = requested_name.unwrap_or_else(|| format_peer_name(&local_peer_id));
    let hello_payload = match build_chat_payload(
        &local_username,
        &format!("Hello from {local_username}"),
    ) {
        Ok(payload) => payload,
        Err(e) => {
            eprintln!("Failed to build hello payload: {e}");
            std::process::exit(1);
        }
    };
    let mut hello_published = false;
    let mut pending_messages = VecDeque::new();
    let mut known_peers = HashSet::new();
    let mut joined_topics = HashSet::from([GOSSIPSUB_TOPIC.to_string()]);
    let mut topic_names = HashMap::from([(chat_topic_hash.clone(), GOSSIPSUB_TOPIC.to_string())]);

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
    let mut retry_interval = time::interval(Duration::from_millis(500));
    retry_interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    print_system(&format!(
        "Type a message and press Enter to publish to {GOSSIPSUB_TOPIC} (commands: /name, /peers, /join, /leave, /current, /rooms, /exit)"
    ));
    print_prompt();

    loop {
        tokio::select! {
            event = swarm.select_next_some() => {
                match event {
                    SwarmEvent::ConnectionEstablished { peer_id, endpoint, .. } => {
                        print_system(&format!("Connection established with {peer_id} via {endpoint:?}"));
                    }
                    SwarmEvent::ConnectionClosed { peer_id, .. } => {
                        print_system(&format!("Connection closed with {peer_id}"));
                    }
                    SwarmEvent::Behaviour(OrinoxBehaviourEvent::Gossipsub(
                        gossipsub::Event::Subscribed { peer_id, topic }
                    )) => {
                        let topic_label = topic_names
                            .get(&topic)
                            .cloned()
                            .unwrap_or_else(|| topic.to_string());
                        print_system(&format!("Peer {peer_id} joined {topic_label}"));
                        if topic == chat_topic_hash {
                            if !hello_published {
                                hello_published = try_publish_hello(&mut swarm, &chat_topic, &hello_payload);
                            }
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

                        let topic_label = topic_names
                            .get(&message.topic)
                            .cloned()
                            .unwrap_or_else(|| message.topic.to_string());
                        match serde_json::from_slice::<ChatMessage>(&message.data) {
                            Ok(chat) => {
                                println!("[{}][{}]: {}", chat.username, topic_label, chat.message);
                            }
                            Err(_) => {
                                let fallback = String::from_utf8_lossy(&message.data);
                                println!("[{sender}][{topic_label}]: {fallback}");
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
                                    print_system(&format!("Discovered peer: {peer_id}"));
                                    swarm.behaviour_mut().gossipsub.add_explicit_peer(&peer_id);

                                    if swarm.is_connected(&peer_id) {
                                        continue;
                                    }
                                    print_system(&format!("Connecting to {peer_id} via {multiaddr}"));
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
                                    print_system(&format!("Peer expired: {peer_id}"));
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

                try_flush_pending_messages(&mut swarm, &mut pending_messages);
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

                        if text == "/exit" {
                            print_system("Exiting...");
                            break;
                        }

                        if let Some(new_name) = text.strip_prefix("/name ") {
                            let new_name = new_name.trim();
                            if new_name.is_empty() {
                                print_system("Usage: /name <your_name>");
                                print_prompt();
                                continue;
                            }

                            local_username = new_name.to_string();
                            print_system(&format!("Username changed to {local_username}"));
                            print_prompt();
                             continue;
                        }

                        if text == "/peers" {
                            print_system("Connected peers:");
                            for peer_id in swarm.connected_peers() {
                                println!("- {peer_id}");
                            }
                            print_prompt();
                             continue;
                        }

                        if text == "/current" {
                            print_system(&format!("Current room: {current_topic_name}"));
                            print_prompt();
                            continue;
                        }

                        if text == "/rooms" {
                            let mut rooms: Vec<_> = joined_topics.iter().cloned().collect();
                            rooms.sort();
                            if rooms.is_empty() {
                                print_system("No joined rooms.");
                            } else {
                                print_system(&format!("Joined rooms: {}", rooms.join(", ")));
                            }
                            print_prompt();
                            continue;
                        }

                        if let Some(room_name) = text.strip_prefix("/join ") {
                            let room_name = room_name.trim();
                            if room_name.is_empty() {
                                print_system("Usage: /join <room>");
                                print_prompt();
                                continue;
                            }
                            if room_name == current_topic_name {
                                print_system(&format!("Already in room: {room_name}"));
                                print_prompt();
                                continue;
                            }

                            let new_topic = gossipsub::IdentTopic::new(room_name);
                            let new_topic_hash = new_topic.hash();
                            let needs_subscribe = !joined_topics.contains(room_name);
                            if needs_subscribe {
                                if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&new_topic) {
                                    eprintln!("Failed to join room {room_name}: {e}");
                                    print_prompt();
                                    continue;
                                }
                                joined_topics.insert(room_name.to_string());
                                topic_names.insert(new_topic_hash.clone(), room_name.to_string());
                            }

                            if let Err(e) = swarm.behaviour_mut().gossipsub.unsubscribe(&current_topic) {
                                eprintln!("Failed to leave room {current_topic_name}: {e}");
                            } else {
                                joined_topics.remove(&current_topic_name);
                                topic_names.remove(&current_topic.hash());
                            }

                            current_topic = new_topic;
                            current_topic_name = room_name.to_string();
                            print_system(&format!("Joined room: {current_topic_name}"));
                            print_prompt();
                            continue;
                         }

                        if text == "/leave" {
                            if current_topic_name == GOSSIPSUB_TOPIC {
                                print_system("Already in the global room.");
                                print_prompt();
                                continue;
                            }

                            if let Err(e) = swarm.behaviour_mut().gossipsub.unsubscribe(&current_topic) {
                                eprintln!("Failed to leave room {current_topic_name}: {e}");
                            } else {
                                joined_topics.remove(&current_topic_name);
                                topic_names.remove(&current_topic.hash());
                            }

                            current_topic = gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC);
                            current_topic_name = GOSSIPSUB_TOPIC.to_string();
                            if joined_topics.insert(GOSSIPSUB_TOPIC.to_string()) {
                                if let Err(e) = swarm.behaviour_mut().gossipsub.subscribe(&current_topic) {
                                    eprintln!("Failed to re-join global room: {e}");
                                    joined_topics.remove(GOSSIPSUB_TOPIC);
                                } else {
                                    topic_names.insert(current_topic.hash(), GOSSIPSUB_TOPIC.to_string());
                                }
                            }

                            print_system("Joined room: orinox-global");
                            print_prompt();
                            continue;
                        }

                        let payload = match build_chat_payload(&local_username, text) {
                            Ok(payload) => payload,
                            Err(e) => {
                                eprintln!("Failed to serialize message: {e}");
                                print_prompt();
                                continue;
                            }
                        };
                        match swarm
                            .behaviour_mut()
                            .gossipsub
                            .publish(current_topic.clone(), payload.as_bytes().to_vec())
                        {
                            Ok(_) => println!("[you][{current_topic_name}]: {text}"),
                            Err(gossipsub::PublishError::InsufficientPeers) => {
                                eprintln!("Waiting for peers to join... Message queued.");
                                pending_messages.push_back(PendingMessage {
                                    payload,
                                    display: format!("[{current_topic_name}]: {text}"),
                                    topic: current_topic.clone(),
                                });
                            }
                            Err(e) => eprintln!("Failed to publish message: {e}"),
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
            _ = retry_interval.tick(), if !pending_messages.is_empty() => {
                try_flush_pending_messages(&mut swarm, &mut pending_messages);
                if !stdin_closed {
                    print_prompt();
                }
            }
        }
    }
}
