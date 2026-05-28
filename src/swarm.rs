use crate::behaviour::{OrinoxBehaviour, create_behaviour};
use crate::transport::build_tcp_transport;
use libp2p::swarm::{Config, Swarm};
use std::io;
use std::time::Duration;

pub type OrinoxSwarm = Swarm<OrinoxBehaviour>;

/// Build and return a fully configured Orinox swarm.
///
/// Composes the TCP/Noise/Yamux transport with the gossipsub + mDNS behaviour
/// and sets an idle connection timeout of 1 hour.
///
/// # Errors
///
/// Returns an `io::Error` if the transport or behaviour cannot be created.
pub fn create_swarm(keypair: &libp2p::identity::Keypair) -> Result<OrinoxSwarm, io::Error> {
    let peer_id = libp2p::PeerId::from_public_key(&keypair.public());
    let transport = build_tcp_transport(keypair)?;
    let behaviour = create_behaviour(keypair)?;

    Ok(Swarm::new(
        transport,
        behaviour,
        peer_id,
        Config::with_tokio_executor().with_idle_connection_timeout(Duration::from_secs(60 * 60)),
    ))
}
