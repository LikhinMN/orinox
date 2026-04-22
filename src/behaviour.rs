use libp2p::{gossipsub, mdns};
use libp2p::identity::Keypair;
use libp2p::swarm::NetworkBehaviour;
use libp2p::PeerId;
use std::io;

#[derive(NetworkBehaviour)]
pub struct Behaviour {
    pub gossipsub: gossipsub::Behaviour,
    pub mdns: mdns::tokio::Behaviour,
}

pub type OrinoxBehaviour = Behaviour;
pub type OrinoxBehaviourEvent = BehaviourEvent;
pub const GOSSIPSUB_TOPIC: &str = "orinox-global";

pub fn create_behaviour(keypair: &Keypair) -> Result<OrinoxBehaviour, io::Error> {
    let message_id_fn = |message: &gossipsub::Message| {
        gossipsub::MessageId::from(String::from_utf8_lossy(&message.data).to_string())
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
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;

    Ok(Behaviour { gossipsub, mdns })
}
