use super::*;
use fleetiq_canrover::StableBytes;
use serde_json::json;

struct Limits;

fn offsets() -> impl Iterator<Item = u16> {
    std::iter::once(0).chain(1001..=1399)
}

impl BootTurn for Limits {
    async fn execute(
        &self,
        release: &ProtocolPackageRelease,
        payload: &[u8],
    ) -> Result<(LiveRequest, LiveDisposition), Failure> {
        let (request, mut disposition) = EmptyTurn.execute(release, payload).await?;
        if let LiveDisposition::Processed(response) = &mut disposition {
            for offset in offsets() {
                for (signal, unit) in [
                    ("battery.charge_current_limit", "A"),
                    ("battery.discharge_current_limit", "A"),
                    ("battery.discharged_energy", "kW.h"),
                ] {
                    response.turn.as_mut().unwrap().outputs.push(
                        serde_json::from_value(json!({
                            "endpoint": "a1", "signal": signal, "value": {"Decimal": "1.1"},
                            "unit": unit, "time": BASE + u64::from(offset), "quality": "good"
                        }))
                        .unwrap(),
                    );
                }
            }
        }
        Ok((request, disposition))
    }
}

fn batch_at_limit(on_change: bool) -> Vec<u8> {
    let mut raw = hex("a7616201617081a36166990190");
    for offset in offsets() {
        raw.extend([if on_change { 0x85 } else { 0x84 }, 0x19, 3, 2]);
        dt(&mut raw, offset);
        raw.extend([0x48, 0, 11, 0, 11, 11, 0, 0, 0, 1]);
        if on_change {
            raw.push(4);
        }
    }
    raw.extend(b"cbus\x00csrcba1bmtctlmbpv\x82\x01\x00bsq\x01bt0\x1b");
    raw.extend(BASE.to_be_bytes());
    raw.extend(b"btq\xa2cage\x01csrcdgnss");
    raw
}

fn dt(bytes: &mut Vec<u8>, offset: u16) {
    if offset == 0 {
        bytes.push(0);
    } else {
        bytes.push(0x19);
        bytes.extend(offset.to_be_bytes());
    }
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn full_periodic_batch_fits_one_lossless_revision(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Limits,
    );
    live.max_payload = 16_384;
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = batch_at_limit(false);
    assert!(
        live.commit(input(&raw, LIVE, 1, 2000))
            .await
            .unwrap()
            .1
            .is_some()
    );
    let messages = outbox(&pool).await;
    assert_eq!(messages.len(), 1);
    let wire = normaliser::encode(&messages[0]).unwrap();
    assert!(wire.len() <= 16_384);
    let mut expected = hex("a8616201617081a46169830506076172990190");
    for offset in offsets() {
        expected.push(0x84);
        dt(&mut expected, offset);
        for _ in 0..3 {
            expected.push(0xfb);
            expected.extend(1.1_f64.to_be_bytes());
        }
    }
    expected.extend(hex(concat!(
        "63636174703737386633393336386166343664383463737263626131626d7463746c6d",
        "627076820100627371016274301b000001a2a77e4500627471a263616765016373726364676e73736372657601"
    )));
    assert_eq!(
        StableBytes::from_publication(&wire).unwrap().as_bytes(),
        expected
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn excessive_on_change_revision_cannot_grant_custody(pool: PgPool) {
    let (mapping, policy) = provision(&pool).await;
    let mut host = Commissioning::new("lab".into(), vec![]).unwrap();
    let mut live = with_worker(
        &pool,
        &mut host,
        &mapping,
        &policy,
        reject_snapshot,
        &Limits,
    );
    live.max_payload = 16_384;
    live.records = telemetry();
    live.subscribed(false).await.unwrap();
    let raw = batch_at_limit(true);
    assert!(live.commit(input(&raw, LIVE, 1, 2000)).await.is_err());
    assert_eq!(counts(&pool).await, (0, 0, 0, 0));
    assert_eq!(outbox(&pool).await, [] as [serde_json::Value; 0]);
}

#[test]
fn history_projection_keeps_estimates_source_nulls_silence_and_position_precision() {
    let pos = hex("a461741b000001a2a77e45006366697802636c6174fa42641000636c6f6ef94f90");
    let mut revision = json!({
        "mt":"tlm","b":1,"sq":1,"rev":1,"t0":BASE,
        "tq":{"src":"est","lo":BASE-10,"hi":BASE+10},
        "history":true,"src":"a1","cat":"778f39368af46d84","pos_cbor":pos,
        "frames":[],"samples":[],"lost":[]
    });
    let suffix = hex(concat!(
        "626d7463746c6d627076820100627371016274301b000001a2a77e4500627471a36268691b",
        "000001a2a77e450a626c6f1b000001a2a77e44f6637372636365737463706f73",
        "a461741b000001a2a77e45006366697802636c6174fa42641000636c6f6ef94f906372657601"
    ));
    for prefix in [
        "a9616201617080",
        concat!(
            "a9616201617081a3617382840200f60384070ff605636361747037373866333933",
            "36386166343664383463737263626131"
        ),
    ] {
        let wire = normaliser::encode(&revision).unwrap();
        assert_eq!(&wire[4..7], b"ah\xf5");
        assert_eq!(
            StableBytes::from_publication(&wire).unwrap().as_bytes(),
            [hex(prefix), suffix.clone()].concat()
        );
        revision["frames"] = json!([{"id": 769, "fl": 4}]);
        revision["samples"] = json!([{"frame": 0, "i": 2, "dt": 0, "v": null, "q": 3}]);
        revision["lost"] = json!([[7, 15, null, 5]]);
    }
}

#[test]
fn corrected_alarm_reuses_its_id_and_original_clock() {
    let alarm = json!({
        "mt":"alm","k":"battery.fault","sev":3,"src":"a1","aid":1,"st":"active",
        "history":false,"t":BASE,"tq":{"src":"gnss","age":1},"v":4
    });
    let wire = normaliser::encode(&alarm).unwrap();
    assert_eq!(
        StableBytes::from_publication(&wire).unwrap().as_bytes(),
        hex(concat!(
            "ab616b6d626174746572792e6661756c7461741b000001a2a77e450061760462627965657175697062",
            "6d7463616c6d62707682010062737466616374697665627471a263616765016373726364676e737363",
            "61696401637365760363737263626131"
        ))
    );
}
