use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit},
};
use curve25519_dalek::edwards::CompressedEdwardsY;
use libp2p::PeerId;
use libp2p::identity::Keypair;
use sha2::{Digest, Sha512};

#[derive(Debug)]
pub enum CryptoError {
    InvalidPeerId,
    EncryptionFailed,
    DecryptionFailed,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CryptoError::InvalidPeerId => write!(f, "Invalid PeerId for encryption"),
            CryptoError::EncryptionFailed => write!(f, "Encryption failed"),
            CryptoError::DecryptionFailed => write!(f, "Decryption failed"),
        }
    }
}

impl std::error::Error for CryptoError {}

pub fn derive_shared_secret(
    local_keypair: &Keypair,
    remote_peer: &PeerId,
) -> Result<[u8; 32], CryptoError> {
    // 1. Get our X25519 static secret from our Ed25519 keypair
    let local_ed = local_keypair
        .clone()
        .try_into_ed25519()
        .map_err(|_| CryptoError::InvalidPeerId)?;
    let mut hasher = Sha512::new();
    hasher.update(local_ed.secret().as_ref());
    let hash = hasher.finalize();
    let mut secret_bytes = [0u8; 32];
    secret_bytes.copy_from_slice(&hash[0..32]);
    let x25519_secret = x25519_dalek::StaticSecret::from(secret_bytes);

    // 2. Get remote's X25519 public key from their PeerId (which embeds Ed25519 pubkey)
    let mh = remote_peer.as_ref();
    let pk = libp2p::identity::PublicKey::try_decode_protobuf(mh.digest())
        .map_err(|_| CryptoError::InvalidPeerId)?;
    let remote_ed_pk = pk
        .try_into_ed25519()
        .map_err(|_| CryptoError::InvalidPeerId)?;

    let compressed_y = CompressedEdwardsY::from_slice(&remote_ed_pk.to_bytes())
        .map_err(|_| CryptoError::InvalidPeerId)?;
    let ed_point = compressed_y
        .decompress()
        .ok_or(CryptoError::InvalidPeerId)?;
    let x25519_pubkey_bytes = ed_point.to_montgomery().to_bytes();

    let x25519_pubkey = x25519_dalek::PublicKey::from(x25519_pubkey_bytes);

    // 3. Diffie-Hellman
    let shared_secret = x25519_secret.diffie_hellman(&x25519_pubkey);
    Ok(*shared_secret.as_bytes())
}

pub fn encrypt_message(shared_secret: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let cipher = ChaCha20Poly1305::new(shared_secret.into());
    let nonce_bytes: [u8; 12] = rand::random();
    let nonce = Nonce::from_slice(&nonce_bytes);

    let mut ciphertext = cipher
        .encrypt(nonce, plaintext)
        .map_err(|_| CryptoError::EncryptionFailed)?;

    // Prepend nonce to ciphertext
    let mut result = nonce_bytes.to_vec();
    result.append(&mut ciphertext);
    Ok(result)
}

pub fn decrypt_message(
    shared_secret: &[u8; 32],
    ciphertext_with_nonce: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if ciphertext_with_nonce.len() < 12 {
        return Err(CryptoError::DecryptionFailed);
    }
    let (nonce_bytes, ciphertext) = ciphertext_with_nonce.split_at(12);
    let nonce = Nonce::from_slice(nonce_bytes);
    let cipher = ChaCha20Poly1305::new(shared_secret.into());

    cipher
        .decrypt(nonce, ciphertext)
        .map_err(|_| CryptoError::DecryptionFailed)
}
