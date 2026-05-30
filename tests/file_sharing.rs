use orinox::state::{ChatMessage, FilePayload};

#[test]
fn serializes_and_deserializes_file_offer() {
    let payload = ChatMessage {
        username: "Alice".to_string(),
        message: "📎 Offered file: test.txt".to_string(),
        timestamp: Some(123456789),
        file: Some(FilePayload {
            filename: "test.txt".to_string(),
            size: 100,
            file_id: Some("abcdef1234567890".to_string()),
            data: None,
        }),
    };

    let serialized = serde_json::to_string(&payload).expect("should serialize");
    let deserialized: ChatMessage = serde_json::from_str(&serialized).expect("should deserialize");

    assert_eq!(deserialized.username, "Alice");
    let file_info = deserialized.file.expect("should have file payload");
    assert_eq!(file_info.filename, "test.txt");
    assert_eq!(file_info.size, 100);
    assert_eq!(file_info.file_id.as_deref(), Some("abcdef1234567890"));
    assert!(file_info.data.is_none());
}

#[test]
fn legacy_gossipsub_file_payload_serialization() {
    let payload = ChatMessage {
        username: "Bob".to_string(),
        message: "📎 Sent file: test.txt".to_string(),
        timestamp: Some(123456789),
        file: Some(FilePayload {
            filename: "test.txt".to_string(),
            size: 4,
            file_id: None,
            data: Some("dGVzdA==".to_string()), // "test" base64
        }),
    };

    let serialized = serde_json::to_string(&payload).expect("should serialize");
    let deserialized: ChatMessage = serde_json::from_str(&serialized).expect("should deserialize");

    assert_eq!(deserialized.username, "Bob");
    let file_info = deserialized.file.expect("should have file payload");
    assert_eq!(file_info.filename, "test.txt");
    assert_eq!(file_info.size, 4);
    assert_eq!(file_info.data.as_deref(), Some("dGVzdA=="));
    assert!(file_info.file_id.is_none());
}
