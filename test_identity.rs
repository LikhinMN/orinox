use libp2p::identity::Keypair;
fn main() {
    let kp = Keypair::generate_ed25519();
    if let Keypair::Ed25519(ed) = kp {
        let secret = ed.secret();
        println!("Secret length: {}", secret.as_ref().len());
    }
}
