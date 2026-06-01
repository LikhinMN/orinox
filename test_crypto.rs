use libp2p::identity::Keypair;
use libp2p::PeerId;

fn main() {
    let kp = Keypair::generate_ed25519();
    let peer_id = PeerId::from_public_key(&kp.public());
    let mh = peer_id.as_ref();
    println!("Multihash code: {}", mh.code());
    println!("Multihash size: {}", mh.size());
    println!("Multihash digest: {:?}", mh.digest());
    
    if let Ok(pk) = libp2p::identity::PublicKey::try_decode_protobuf(mh.digest()) {
        println!("Decoded public key!");
    }
}
