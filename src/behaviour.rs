use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io;

use libp2p::PeerId;
use libp2p::identity::Keypair;
use libp2p::swarm::NetworkBehaviour;
use libp2p::{gossipsub, mdns};

#[derive(NetworkBehaviour)]
pub struct Behaviour {
    pub gossipsub: gossipsub::Behaviour,
    pub mdns: mdns::tokio::Behaviour,
}

pub type OrinoxBehaviour = Behaviour;
pub type OrinoxBehaviourEvent = BehaviourEvent;
pub const GOSSIPSUB_TOPIC: &str = "orinox-global";

/// Create the composite network behaviour (gossipsub + mDNS) for an Orinox node.
///
/// Subscribes to the default [`GOSSIPSUB_TOPIC`] on creation.
///
/// # Errors
///
/// Returns an `io::Error` if:
/// - The gossipsub configuration is invalid.
/// - The gossipsub behaviour cannot be created.
/// - Subscription to the default topic fails.
/// - The mDNS behaviour cannot be initialised.
pub fn create_behaviour(keypair: &Keypair) -> Result<OrinoxBehaviour, io::Error> {
    // Derive message IDs from source + sequence number + data to ensure
    // identical message text from different peers is not silently deduplicated.
    let message_id_fn = |message: &gossipsub::Message| {
        let mut hasher = DefaultHasher::new();
        if let Some(ref peer_id) = message.source {
            peer_id.to_bytes().hash(&mut hasher);
        }
        message.sequence_number.hash(&mut hasher);
        message.data.hash(&mut hasher);
        gossipsub::MessageId::from(hasher.finish().to_string())
    };

    let config = gossipsub::ConfigBuilder::default()
        .validation_mode(gossipsub::ValidationMode::Strict)
        .message_id_fn(message_id_fn)
        .protocol_id_prefix("/orinox")
        .build()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

    let mut gossipsub = gossipsub::Behaviour::new(
        gossipsub::MessageAuthenticity::Signed(keypair.clone()),
        config,
    )
    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

    let topic = gossipsub::IdentTopic::new(GOSSIPSUB_TOPIC);
    gossipsub
        .subscribe(&topic)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;

    let peer_id = PeerId::from_public_key(&keypair.public());
    let mdns = mdns::tokio::Behaviour::new(mdns::Config::default(), peer_id)
        .map_err(|e| io::Error::other(e.to_string()))?;

    Ok(Behaviour { gossipsub, mdns })
}
