//! Test ACK ordering, checkpoint ownership and packet bounds without a broker.
#[path = "../examples/mqtt/window.rs"]
mod window;
use window::Window;

#[test]
fn completions_release_in_order_and_reject_replaced_owners() -> Result<(), &'static str> {
    let mut window = Window::new(1);
    let first = window.admit(7)?;
    assert!(window.admit(7).is_err());
    let second = window.admit(8)?;
    assert!(window.admit(9).is_err());
    assert_eq!(window.confirm(second), Ok(vec![]));
    assert!(window.confirm(second).is_err());
    assert_eq!(window.confirm(first), Ok(vec![7, 8]));
    let reused = window.admit(7)?;
    assert!(window.confirm(first).is_err());
    assert_eq!(window.confirm(reused), Ok(vec![7]));
    let mut replacement = Window::new(2);
    let current = replacement.admit(7)?;
    assert!(replacement.confirm(first).is_err());
    assert_eq!(replacement.confirm(current), Ok(vec![7]));
    Ok(())
}

#[path = "../examples/mqtt/store.rs"]
mod store;

#[test]
fn checkpoint_limit_fails_closed_before_decode() -> std::io::Result<()> {
    assert_eq!(store::bounded(vec![0; 4096])?.len(), 4096);
    assert_eq!(
        store::bounded(vec![0; 4097]).err().map(|e| e.kind()),
        Some(std::io::ErrorKind::InvalidData)
    );
    Ok(())
}

#[test]
fn exclusive_checkpoint_rejects_corruption_and_wrong_key() -> Result<(), rumqttc::SessionStoreError>
{
    use rumqttc::{SessionStore, SessionStoreKey};
    use std::fs;
    let dir = std::env::temp_dir().join(format!("mqtt-store-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let store = store::Store::open(dir.clone())?;
    assert!(store::Store::open(dir.clone()).is_err());
    let key = SessionStoreKey::new("lab", "probe");
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    assert!(runtime.block_on(store.load(&key))?.is_none());
    assert!(
        runtime
            .block_on(store.load(&SessionStoreKey::new("other", "probe")))
            .is_err()
    );
    for bytes in [vec![0; 4097], vec![1]] {
        fs::write(dir.join("checkpoint"), bytes)?;
        assert!(runtime.block_on(store.load(&key)).is_err());
    }
    runtime.block_on(store.clear(&key))?;
    assert!(runtime.block_on(store.load(&key))?.is_none());
    fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn decoder_rejects_oversize_publish_from_header_alone() {
    use rumqttc::{
        MqttOptions,
        mqttbytes::{Error, check},
    };
    let mut options = MqttOptions::new("probe", ("localhost", 8883));
    window::configure(&mut options);
    let limit = options.max_packet_size();
    // QoS 1 PUBLISH fixed header plus variable byte remaining length.
    // Total sizes 4096 and 4097, without sending the advertised body.
    assert!(matches!(
        check([0x32, 0xfd, 0x1f].iter(), limit),
        Err(Error::InsufficientBytes(4093))
    ));
    assert!(matches!(
        check([0x32, 0xfe, 0x1f].iter(), limit),
        Err(Error::PayloadSizeLimitExceeded {
            pkt_size: 4097,
            max: 4096
        })
    ));
    assert_eq!(options.receive_maximum(), Some(1));
    assert_eq!(options.get_outgoing_inflight_upper_limit(), Some(1));
}
