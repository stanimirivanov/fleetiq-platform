use tokio::{io::AsyncReadExt, net::TcpStream};
// Independent rc.3 base vectors.
pub(super) fn vector(name: &str) -> Vec<u8> {
    let suite: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../contracts/fleetiq-tcp/v2/vendor/FleetIQ-TCP-v2.0.0-rc.3/vectors/base.json"
    ))
    .unwrap();
    suite["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == name)
        .unwrap()["hex"]
        .as_str()
        .unwrap()
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16).unwrap())
        .collect()
}

pub(super) async fn reply(peer: &mut TcpStream, name: &str) {
    let expected = vector(name);
    let mut actual = vec![0; expected.len()];
    peer.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, expected);
}

pub(super) async fn closed(peer: &mut TcpStream) {
    assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
}
