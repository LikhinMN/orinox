use libp2p::PeerId;
use orinox::storage::{HistoryEntry, Storage};
use std::collections::{HashMap, HashSet};
use tempfile::tempdir;

#[test]
fn storage_new_should_create_orinox_dir_under_base() {
    let tmp = tempdir().expect("temp dir should be created");
    let orinox_dir = tmp.path().join(".orinox");

    assert!(
        !orinox_dir.exists(),
        "Directory should not exist before Storage initialization"
    );

    let _storage = Storage::new(tmp.path()).expect("Storage creation should succeed");

    assert!(
        orinox_dir.exists(),
        "Directory should exist after Storage initialization"
    );
    assert!(orinox_dir.is_dir(), ".orinox path must be a directory");
}

#[test]
fn append_history_and_read_history_should_persist_and_retrieve_entries() {
    let tmp = tempdir().unwrap();
    let storage = Storage::new(tmp.path()).unwrap();
    let topic = "orinox-global";

    let entry1 = HistoryEntry {
        username: "Alice".to_string(),
        message: "Hello world".to_string(),
        timestamp: Some(1000),
        topic: topic.to_string(),
    };
    let entry2 = HistoryEntry {
        username: "Bob".to_string(),
        message: "Hey Alice".to_string(),
        timestamp: Some(2000),
        topic: topic.to_string(),
    };

    storage.append_history(&entry1);
    storage.append_history(&entry2);

    let history = storage.read_history(topic, 10);
    assert_eq!(history.len(), 2);

    assert_eq!(history[0].username, "Alice");
    assert_eq!(history[0].message, "Hello world");
    assert_eq!(history[0].timestamp, Some(1000));
    assert_eq!(history[0].topic, topic);

    assert_eq!(history[1].username, "Bob");
    assert_eq!(history[1].message, "Hey Alice");
    assert_eq!(history[1].timestamp, Some(2000));
    assert_eq!(history[1].topic, topic);
}

#[test]
fn read_history_should_respect_limit() {
    let tmp = tempdir().unwrap();
    let storage = Storage::new(tmp.path()).unwrap();
    let topic = "room-a";

    for i in 1..=5 {
        let entry = HistoryEntry {
            username: format!("User{}", i),
            message: format!("Message {}", i),
            timestamp: Some(i * 100),
            topic: topic.to_string(),
        };
        storage.append_history(&entry);
    }

    let history = storage.read_history(topic, 3);
    assert_eq!(history.len(), 3, "Should limit to exactly 3 entries");

    // It should read the LAST 3 entries (3, 4, 5)
    assert_eq!(history[0].username, "User3");
    assert_eq!(history[1].username, "User4");
    assert_eq!(history[2].username, "User5");
}

#[test]
fn save_and_load_rooms_should_persist_and_retrieve_rooms() {
    let tmp = tempdir().unwrap();
    let storage = Storage::new(tmp.path()).unwrap();

    let mut rooms = HashSet::new();
    rooms.insert("rust-lobby".to_string());
    rooms.insert("tokio-network".to_string());

    storage.save_rooms(&rooms);

    let loaded = storage.load_rooms();
    assert_eq!(loaded, rooms);
}

#[test]
fn save_and_load_bans_should_persist_and_retrieve_banned_peers() {
    let tmp = tempdir().unwrap();
    let storage = Storage::new(tmp.path()).unwrap();

    let mut banned = HashMap::new();
    banned.insert("peer-id-1".to_string(), "peer-id-1".to_string());
    banned.insert("peer-id-2".to_string(), "peer-id-2".to_string());

    storage.save_bans(&banned);

    let loaded = storage.load_bans();
    assert_eq!(loaded, banned);
}

#[test]
fn save_and_load_aliases_should_persist_and_retrieve_aliases() {
    let tmp = tempdir().unwrap();
    let storage = Storage::new(tmp.path()).unwrap();

    let peer1 = PeerId::random();
    let peer2 = PeerId::random();

    let mut aliases = HashMap::new();
    aliases.insert(peer1, "Ferris".to_string());
    aliases.insert(peer2, "Crabby".to_string());

    storage.save_aliases(&aliases);

    let loaded = storage.load_aliases();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded.get(&peer1), Some(&"Ferris".to_string()));
    assert_eq!(loaded.get(&peer2), Some(&"Crabby".to_string()));
}

#[test]
fn load_operations_should_return_empty_defaults_when_files_missing() {
    let tmp = tempdir().unwrap();
    let storage = Storage::new(tmp.path()).unwrap();

    let rooms = storage.load_rooms();
    assert!(
        rooms.is_empty(),
        "Should return empty HashSet if rooms.json doesn't exist"
    );

    let bans = storage.load_bans();
    assert!(
        bans.is_empty(),
        "Should return empty HashMap if blocked.json doesn't exist"
    );

    let aliases = storage.load_aliases();
    assert!(
        aliases.is_empty(),
        "Should return empty HashMap if aliases.json doesn't exist"
    );
}
