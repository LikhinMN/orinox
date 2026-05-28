use rand::Rng;
fn main() {
    let mut rng = rand::rng();
    let mut buf = [0u8; 12];
    rng.fill_bytes(&mut buf);
}
