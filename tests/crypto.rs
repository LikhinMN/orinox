use libp2p::PeerId;
use libp2p::identity::Keypair;
use orinox::crypto::{CryptoError, decrypt_message, derive_shared_secret, encrypt_message};

#[test]
fn derive_shared_secret_should_produce_matching_secrets_for_both_peers() {
    let kp_a = Keypair::generate_ed25519();
    let peer_a = PeerId::from_public_key(&kp_a.public());

    let kp_b = Keypair::generate_ed25519();
    let peer_b = PeerId::from_public_key(&kp_b.public());

    let secret_a =
        derive_shared_secret(&kp_a, &peer_b).expect("Should derive shared secret at Node A");
    let secret_b =
        derive_shared_secret(&kp_b, &peer_a).expect("Should derive shared secret at Node B");

    assert_eq!(
        secret_a, secret_b,
        "Derived secrets from both sides must match"
    );
}

#[test]
fn encrypt_and_decrypt_should_roundtrip_successfully() {
    let kp_a = Keypair::generate_ed25519();
    let peer_a = PeerId::from_public_key(&kp_a.public());

    let kp_b = Keypair::generate_ed25519();
    let peer_b = PeerId::from_public_key(&kp_b.public());

    let secret_a = derive_shared_secret(&kp_a, &peer_b).unwrap();
    let secret_b = derive_shared_secret(&kp_b, &peer_a).unwrap();

    let plaintext = b"Hello, Orinox Secure Channel!";
    let ciphertext = encrypt_message(&secret_a, plaintext).expect("Encryption should succeed");

    // Ciphertext must be longer than the 12-byte nonce
    assert!(ciphertext.len() > 12);

    let decrypted = decrypt_message(&secret_b, &ciphertext).expect("Decryption should succeed");

    assert_eq!(decrypted, plaintext);
}

#[test]
fn decrypt_should_fail_when_ciphertext_is_too_short() {
    let secret = [0u8; 32];
    let too_short_ciphertext = vec![0u8; 11];

    let result = decrypt_message(&secret, &too_short_ciphertext);
    assert!(
        matches!(result, Err(CryptoError::DecryptionFailed)),
        "Expected DecryptionFailed for short inputs"
    );
}

#[test]
fn decrypt_should_fail_when_ciphertext_is_tampered() {
    let kp_a = Keypair::generate_ed25519();
    let peer_a = PeerId::from_public_key(&kp_a.public());

    let kp_b = Keypair::generate_ed25519();
    let peer_b = PeerId::from_public_key(&kp_b.public());

    let secret_a = derive_shared_secret(&kp_a, &peer_b).unwrap();
    let secret_b = derive_shared_secret(&kp_b, &peer_a).unwrap();

    let plaintext = b"Top secret message";
    let mut ciphertext = encrypt_message(&secret_a, plaintext).unwrap();

    // Tamper with one byte in the encrypted payload (after the 12-byte nonce)
    let last_index = ciphertext.len() - 1;
    ciphertext[last_index] ^= 0xff;

    let result = decrypt_message(&secret_b, &ciphertext);
    assert!(
        matches!(result, Err(CryptoError::DecryptionFailed)),
        "Expected DecryptionFailed when ciphertext is tampered"
    );
}

#[test]
fn decrypt_should_fail_with_wrong_secret() {
    let kp_a = Keypair::generate_ed25519();
    let _peer_a = PeerId::from_public_key(&kp_a.public());

    let kp_b = Keypair::generate_ed25519();
    let peer_b = PeerId::from_public_key(&kp_b.public());

    let secret_a = derive_shared_secret(&kp_a, &peer_b).unwrap();

    // A completely different, random secret
    let wrong_secret = [0x55u8; 32];

    let plaintext = b"Message for Alice";
    let ciphertext = encrypt_message(&secret_a, plaintext).unwrap();

    let result = decrypt_message(&wrong_secret, &ciphertext);
    assert!(
        matches!(result, Err(CryptoError::DecryptionFailed)),
        "Expected DecryptionFailed when decrypting with the wrong secret"
    );
}
