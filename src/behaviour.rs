use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io;

use libp2p::PeerId;
use libp2p::identity::Keypair;
use libp2p::kad::store::MemoryStore;
use libp2p::swarm::NetworkBehaviour;
use libp2p::{dcutr, gossipsub, identify, kad, mdns, relay};

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct FileChunkRequest {
    pub file_id: String,
    pub chunk_index: u64,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct FileChunkResponse {
    pub file_id: String,
    pub chunk_index: u64,
    pub data: Result<Vec<u8>, String>,
    pub is_last: bool,
}

#[derive(NetworkBehaviour)]
pub struct Behaviour {
    pub gossipsub: gossipsub::Behaviour,
    pub mdns: mdns::tokio::Behaviour,
    pub kademlia: kad::Behaviour<MemoryStore>,
    pub relay_client: relay::client::Behaviour,
    pub dcutr: dcutr::Behaviour,
    pub identify: identify::Behaviour,
    pub request_response:
        libp2p::request_response::json::Behaviour<FileChunkRequest, FileChunkResponse>,
}

pub type OrinoxBehaviour = Behaviour;
pub type OrinoxBehaviourEvent = BehaviourEvent;
pub const GOSSIPSUB_TOPIC: &str = "orinox-global";

/// Create the composite network behaviour for an Orinox node.
pub fn create_behaviour(
    keypair: &Keypair,
) -> Result<(OrinoxBehaviour, relay::client::Transport), io::Error> {
    let peer_id = PeerId::from_public_key(&keypair.public());

    // 1. Gossipsub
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

    // 2. mDNS
    let mdns = mdns::tokio::Behaviour::new(mdns::Config::default(), peer_id)
        .map_err(|e| io::Error::other(e.to_string()))?;

    // 3. Kademlia
    let store = MemoryStore::new(peer_id);
    let kademlia_config = kad::Config::new(libp2p::StreamProtocol::new("/orinox/kad/1.0.0"));
    let kademlia = kad::Behaviour::with_config(peer_id, store, kademlia_config);

    // 4. Relay Client & DCUtR
    let (relay_transport, relay_client) = relay::client::new(peer_id);
    let dcutr = dcutr::Behaviour::new(peer_id);

    // 5. Identify
    let identify = identify::Behaviour::new(identify::Config::new(
        "/orinox/1.0.0".into(),
        keypair.public(),
    ));

    // 6. RequestResponse
    let protocols = std::iter::once((
        libp2p::StreamProtocol::new("/orinox/file-transfer/1.0.0"),
        libp2p::request_response::ProtocolSupport::Full,
    ));
    let request_response = libp2p::request_response::json::Behaviour::<
        FileChunkRequest,
        FileChunkResponse,
    >::new(protocols, libp2p::request_response::Config::default());

    Ok((
        Behaviour {
            gossipsub,
            mdns,
            kademlia,
            relay_client,
            dcutr,
            identify,
            request_response,
        },
        relay_transport,
    ))
}
