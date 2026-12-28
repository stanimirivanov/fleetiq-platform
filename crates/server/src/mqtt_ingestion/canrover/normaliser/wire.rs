use fleetiq_mqtt::Failure::{self, Rejected, Unavailable};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize, Serialize)]
#[serde(tag = "src", rename_all = "lowercase")]
enum Quality {
    Gnss { age: u32 },
    Ntp { age: u32 },
    Est { lo: u64, hi: u64 },
}

#[derive(Deserialize)]
struct Sample {
    i: u16,
    dt: u32,
    v: Value,
    q: u8,
}

#[derive(Deserialize)]
struct Identifier {
    id: u32,
    extended: bool,
}

#[derive(Deserialize)]
#[serde(tag = "mt", rename_all = "lowercase")]
enum Message {
    Tlm {
        b: u32,
        sq: u32,
        rev: u32,
        history: bool,
        t0: u64,
        tq: Quality,
        src: String,
        cat: String,
        samples: Vec<Sample>,
        lost: Vec<(u16, u32, Value, u8)>,
        pos_cbor: Option<Vec<u8>>,
    },
    Alm {
        aid: u32,
        st: String,
        k: String,
        t: u64,
        tq: Quality,
        src: String,
        sev: u8,
        v: Value,
        history: bool,
    },
    Evt {
        k: String,
        t: u64,
        tq: Quality,
        src: String,
        sev: u8,
        d: Value,
    },
}

fn reading(v: Value) -> Result<Value, Failure> {
    match v {
        Value::String(decimal) => {
            if let Ok(integer) = decimal.parse::<i64>() {
                return Ok(json!(integer));
            }
            serde_json::Number::from_f64(decimal.parse().map_err(|_| Rejected)?)
                .map(Value::Number)
                .ok_or(Rejected)
        }
        Value::Null | Value::Number(_) => Ok(v),
        _ => Err(Rejected),
    }
}

fn sparse(sample: Sample) -> Result<Value, Failure> {
    let v = reading(sample.v)?;
    Ok(if sample.q == 0 {
        json!([sample.i, sample.dt, v])
    } else {
        json!([sample.i, sample.dt, v, sample.q])
    })
}

fn event_details(key: &str, d: &Value) -> Result<Value, Failure> {
    Ok(match key {
        "data.unknown_id" => {
            let ids = Vec::<Identifier>::deserialize(d.get("ids").ok_or(Rejected)?)
                .map_err(|_| Rejected)?;
            let bus = u8::deserialize(d.get("bus").ok_or(Rejected)?).map_err(|_| Rejected)?;
            let numeric = ids.iter().map(|i| i.id).collect::<Vec<_>>();
            if ids.iter().any(|i| i.extended) {
                let extended = ids.iter().map(|i| i.extended).collect::<Vec<_>>();
                json!({"bus": bus, "ids": numeric, "extended": extended})
            } else {
                json!({"bus": bus, "ids": numeric})
            }
        }
        "data.lost" => {
            let sq = Vec::<(u32, u32)>::deserialize(d.get("sq").ok_or(Rejected)?)
                .map_err(|_| Rejected)?;
            let ring = d.get("ring").and_then(Value::as_str).ok_or(Rejected)?;
            json!({"ring": ring, "sq": sq})
        }
        _ => return Err(Rejected),
    })
}

pub(in super::super) fn encode(body: &Value) -> Result<Vec<u8>, Failure> {
    let mut position = None;
    let (mut message, history) = match Message::deserialize(body).map_err(|_| Rejected)? {
        Message::Tlm {
            b,
            sq,
            rev,
            history,
            t0,
            tq,
            src,
            cat,
            mut samples,
            lost,
            pos_cbor,
        } => {
            samples.extend(lost.into_iter().map(|(i, dt, v, q)| Sample { i, dt, v, q }));
            samples.sort_by_key(|s| s.dt);
            let mut parts = Vec::new();
            if !samples.is_empty() {
                let s = samples
                    .into_iter()
                    .map(sparse)
                    .collect::<Result<Vec<_>, _>>()?;
                parts.push(json!({"src": src, "cat": cat, "s": s}));
            }
            position = pos_cbor
                .as_deref()
                .map(fleetiq_canrover::BatteryEvidence::normaliser_position)
                .transpose()
                .map_err(|_| Rejected)?;
            (
                json!({"mt": "tlm", "b": b, "sq": sq, "rev": rev, "t0": t0, "tq": tq, "p": parts}),
                history,
            )
        }
        Message::Alm {
            aid,
            st,
            k,
            t,
            tq,
            src,
            sev,
            v,
            history,
        } => (
            json!({
                "mt": "alm", "aid": aid, "st": st, "k": k, "by": "equip",
                "t": t, "tq": tq, "src": src, "sev": sev, "v": reading(v)?
            }),
            history,
        ),
        Message::Evt {
            k,
            t,
            tq,
            src,
            sev,
            d,
        } => {
            let details = event_details(&k, &d)?;
            (
                json!({"mt": "evt", "k": k, "t": t, "tq": tq, "src": src, "sev": sev, "d": details}),
                false,
            )
        }
    };
    let header = message.as_object_mut().ok_or(Rejected)?;
    if history {
        header.insert("h".into(), Value::Bool(true));
    }
    if position.is_some() {
        header.insert("pos".into(), Value::Null);
    }
    header.insert("pv".into(), json!([1, 0]));
    let tp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Unavailable)?
        .as_millis();
    header.insert("tp".into(), json!(tp));
    let mut bytes = Vec::new();
    encode_value(&mut bytes, &message, position.as_deref())?;
    Ok(bytes)
}

fn head(bytes: &mut Vec<u8>, major: u8, value: u64) {
    let tag = major << 5;
    let [.., e, f, g, h] = value.to_be_bytes();
    match value {
        0..=23 => bytes.push(tag | h),
        24..=255 => bytes.extend([tag | 0x18, h]),
        256..=65_535 => bytes.extend([tag | 0x19, g, h]),
        65_536..=4_294_967_295 => bytes.extend([tag | 0x1a, e, f, g, h]),
        _ => {
            bytes.push(tag | 0x1b);
            bytes.extend(value.to_be_bytes());
        }
    }
}

fn text(bytes: &mut Vec<u8>, value: &str) {
    head(bytes, 3, value.len() as u64);
    bytes.extend(value.as_bytes());
}

// Pinned catalogue decimals have at most two places. No nonzero
// measurement is subnormal in binary16. Preserve the shortest exact width.
fn float(bytes: &mut Vec<u8>, n: f64) -> Result<(), Failure> {
    let bits = n.to_bits();
    let exponent = i32::try_from((bits >> 52) & 2047).map_err(|_| Rejected)? - 1023;
    if (-14..=15).contains(&exponent) && bits.trailing_zeros() >= 42 {
        let sign = (bits >> 48) & 0x8000;
        let fraction = (bits >> 42) & 1023;
        let biased = u64::try_from(exponent + 15).map_err(|_| Rejected)?;
        let half = u16::try_from(sign | (biased << 10) | fraction).map_err(|_| Rejected)?;
        bytes.push(0xf9);
        bytes.extend(half.to_be_bytes());
    } else if (-126..=127).contains(&exponent) && bits.trailing_zeros() >= 29 {
        let sign = (bits >> 32) & 0x8000_0000;
        let fraction = (bits >> 29) & 0x007f_ffff;
        let biased = u64::try_from(exponent + 127).map_err(|_| Rejected)?;
        let single = u32::try_from(sign | (biased << 23) | fraction).map_err(|_| Rejected)?;
        bytes.push(0xfa);
        bytes.extend(single.to_be_bytes());
    } else {
        bytes.push(0xfb);
        bytes.extend(n.to_be_bytes());
    }
    Ok(())
}

fn encode_value(
    bytes: &mut Vec<u8>,
    value: &Value,
    position: Option<&[u8]>,
) -> Result<(), Failure> {
    match value {
        Value::Null => bytes.push(0xf6),
        Value::Bool(b) => bytes.push(if *b { 0xf5 } else { 0xf4 }),
        Value::Number(n) => {
            if let Some(unsigned) = n.as_u64() {
                head(bytes, 0, unsigned);
            } else if let Some(signed) = n.as_i64() {
                head(bytes, 1, signed.unsigned_abs() - 1);
            } else {
                float(bytes, n.as_f64().ok_or(Rejected)?)?;
            }
        }
        Value::String(s) => text(bytes, s),
        Value::Array(values) => {
            head(bytes, 4, values.len() as u64);
            for item in values {
                encode_value(bytes, item, None)?;
            }
        }
        Value::Object(map) => {
            head(bytes, 5, map.len() as u64);
            let mut fields = map.iter().collect::<Vec<_>>();
            fields.sort_unstable_by_key(|(key, _)| (key.len(), *key));
            for (key, v) in fields {
                text(bytes, key);
                if key == "pos" {
                    bytes.extend(position.ok_or(Rejected)?);
                } else {
                    encode_value(bytes, v, None)?;
                }
            }
        }
    }
    if bytes.len() > 16_384 {
        return Err(Rejected);
    }
    Ok(())
}
