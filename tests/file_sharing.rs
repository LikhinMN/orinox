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

#[test]
fn download_chunk_alignment_and_truncation() {
    use std::io::{Seek, Write};
    let tmp_dir = tempfile::tempdir().expect("should create temp dir");
    let temp_path = tmp_dir.path().join("temp_download.tmp");

    // Scenario 1: File does not exist.
    assert!(!temp_path.exists());
    let (mut file, chunk_index, received_bytes) = {
        let file = std::fs::File::create(&temp_path).expect("create file");
        (file, 0, 0)
    };
    assert_eq!(chunk_index, 0);
    assert_eq!(received_bytes, 0);

    // Scenario 2: Write 1.5 chunks of data (1.5 * 64 KiB = 96 KiB)
    const CHUNK_SIZE: usize = 64 * 1024;
    let data_to_write = vec![0u8; (1.5 * CHUNK_SIZE as f64) as usize];
    file.write_all(&data_to_write).expect("write bytes");
    drop(file);

    // Re-evaluate resumption logic
    assert!(temp_path.exists());
    let metadata = std::fs::metadata(&temp_path).expect("read metadata");
    let temp_size = metadata.len();
    assert_eq!(temp_size, 96 * 1024);

    let calculated_chunk_index = temp_size / CHUNK_SIZE as u64;
    let aligned_bytes = calculated_chunk_index * CHUNK_SIZE as u64;

    // chunk_index should align to 1, received_bytes should align to 64 KiB
    assert_eq!(calculated_chunk_index, 1);
    assert_eq!(aligned_bytes, 64 * 1024);

    // Truncate to aligned size
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&temp_path)
        .expect("open file");
    file.set_len(aligned_bytes).expect("truncate len");
    file.seek(std::io::SeekFrom::Start(aligned_bytes))
        .expect("seek to end");

    let final_metadata = file.metadata().expect("read final metadata");
    assert_eq!(final_metadata.len(), 64 * 1024);
}
