use libp2p::identity::Keypair;
use std::fs;
use std::io;
use std::path::Path;

/// Load or create the node identity from `.orinox/identity.key` in the current directory.
///
/// # Errors
///
/// Returns an `io::Error` if the identity directory cannot be created, the key
/// file cannot be read or written, or an existing key file contains invalid data.
pub fn get_or_create_identity() -> Result<Keypair, io::Error> {
    get_or_create_identity_at(Path::new("."))
}

/// Load or create the node identity from `.orinox/identity.key` under `base_path`.
///
/// If the key file exists, it is decoded from protobuf. If it is missing, a new
/// Ed25519 keypair is generated and persisted.
///
/// # Errors
///
/// Returns an `io::Error` if:
/// - The `.orinox/` directory cannot be created.
/// - The key file cannot be read or written.
/// - An existing key file contains invalid protobuf data (`ErrorKind::InvalidData`).
pub fn get_or_create_identity_at(base_path: &Path) -> Result<Keypair, io::Error> {
    let identity_dir = base_path.join(".orinox");
    let identity_path = identity_dir.join("identity.key");

    fs::create_dir_all(&identity_dir)?;

    match fs::read(&identity_path) {
        Ok(content) => Keypair::from_protobuf_encoding(&content)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let key = Keypair::generate_ed25519();
            let encoded = key
                .to_protobuf_encoding()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
            fs::write(&identity_path, encoded)?;
            Ok(key)
        }
        Err(e) => Err(e),
    }
}
