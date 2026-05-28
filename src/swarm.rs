use libp2p::core::muxing::StreamMuxerBox;
use libp2p::core::upgrade::Version;
use libp2p::identity::Keypair;
use libp2p::swarm::Swarm;
use libp2p::{SwarmBuilder, Transport};
use libp2p::{noise, tcp, yamux};

use crate::behaviour::{OrinoxBehaviour, create_behaviour};

pub type OrinoxSwarm = Swarm<OrinoxBehaviour>;

/// Construct a libp2p Swarm with TCP/Noise/Yamux + Relay.
pub fn create_swarm(keypair: &Keypair) -> Result<OrinoxSwarm, Box<dyn std::error::Error>> {
    let (behaviour, relay_transport) = create_behaviour(keypair)?;

    let tcp_transport = tcp::tokio::Transport::default();

    // Combine TCP transport with Relay transport
    let transport = libp2p::core::transport::OrTransport::new(relay_transport, tcp_transport)
        .upgrade(Version::V1)
        .authenticate(noise::Config::new(keypair)?)
        .multiplex(yamux::Config::default())
        .timeout(std::time::Duration::from_secs(20))
        .boxed();

    let swarm = SwarmBuilder::with_existing_identity(keypair.clone())
        .with_tokio()
        .with_other_transport(|_key| transport)
        .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?
        .with_behaviour(|_key| behaviour)
        .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?
        .with_swarm_config(|config| {
            config.with_idle_connection_timeout(std::time::Duration::from_secs(60 * 60))
        })
        .build();

    Ok(swarm)
}
