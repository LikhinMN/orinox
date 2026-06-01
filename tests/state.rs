use libp2p::{PeerId, gossipsub, identity::Keypair};
use orinox::state::ChatState;

use orinox::storage::Storage;
use std::collections::{HashMap, HashSet, VecDeque};
use tempfile::tempdir;

fn setup_chat_state() -> (tempfile::TempDir, ChatState) {
    let tmp = tempdir().expect("temp dir should be created");
    let storage = Storage::new(tmp.path()).expect("Storage creation should succeed");

    let keypair = Keypair::generate_ed25519();
    let local_peer_id = PeerId::from_public_key(&keypair.public());

    let current_topic = gossipsub::IdentTopic::new("orinox-global");
    let current_topic_name = "orinox-global".to_string();

    let joined_topics = HashSet::from([current_topic_name.clone()]);
    let topic_names = HashMap::from([(current_topic.hash(), current_topic_name.clone())]);

    let state = ChatState {
        local_peer_id,
        current_topic,
        current_topic_name,
        local_username: "LocalUser".to_string(),
        joined_topics,
        topic_names,
        pending_messages: VecDeque::new(),
        peer_aliases: HashMap::new(),
        banned_peers: HashMap::new(),
        storage,
        local_keypair: keypair,
        hello_published: false,
        scroll_offset: 0,
        input_history: Vec::new(),
        history_index: None,
        messages: Vec::new(),
        offered_files: HashMap::new(),
        available_files: HashMap::new(),
        downloads: HashMap::new(),
    };

    (tmp, state)
}

#[test]
fn format_peer_name_should_truncate_to_first_eight_chars() {
    let peer_id = PeerId::random();
    let formatted = ChatState::format_peer_name(&peer_id);

    let expected_short = peer_id.to_string().chars().take(8).collect::<String>();
    assert_eq!(formatted, format!("user_{expected_short}"));
}

#[test]
fn display_name_should_return_alias_when_exists() {
    let (_tmp, mut state) = setup_chat_state();
    let peer_id = PeerId::random();

    // Default name
    let default_name = state.display_name(&peer_id);
    assert_ne!(default_name, "Alice");

    // With alias
    state.peer_aliases.insert(peer_id, "Alice".to_string());
    assert_eq!(state.display_name(&peer_id), "Alice");
}

#[test]
fn is_banned_should_return_correct_status() {
    let (_tmp, mut state) = setup_chat_state();
    let peer_id = PeerId::random();

    assert!(
        !state.is_banned(&peer_id),
        "Peer should not be banned initially"
    );

    state
        .banned_peers
        .insert(peer_id.to_string(), peer_id.to_string());
    assert!(
        state.is_banned(&peer_id),
        "Peer should be reported as banned"
    );
}

#[test]
fn print_system_should_append_system_message() {
    let (_tmp, mut state) = setup_chat_state();

    assert!(state.messages.is_empty());

    state.print_system("System upgrade in progress");

    assert_eq!(state.messages.len(), 1);
    let msg = &state.messages[0];
    assert!(msg.is_system);
    assert_eq!(msg.sender, "system");
    assert_eq!(msg.content, "System upgrade in progress");
    assert!(msg.timestamp.is_some());
}

#[test]
fn print_message_should_append_chat_message() {
    let (_tmp, mut state) = setup_chat_state();

    assert!(state.messages.is_empty());

    state.print_message("Alice", "orinox-global", "Hello there");

    assert_eq!(state.messages.len(), 1);
    let msg = &state.messages[0];
    assert!(!msg.is_system);
    assert_eq!(msg.sender, "Alice");
    assert_eq!(msg.topic, "orinox-global");
    assert_eq!(msg.content, "Hello there");
    assert!(msg.timestamp.is_some());
}
