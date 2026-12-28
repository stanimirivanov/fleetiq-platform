use super::{Failure, Rejected, Value, encode_value, json, reading};
use serde::Deserialize;
use std::collections::BTreeSet;

const MAX_CATALOGUE_LAYOUTS: usize = 11;

#[derive(Deserialize)]
struct Sample {
    frame: Option<usize>,
    i: u16,
    dt: u32,
    v: Value,
    q: u8,
}

#[derive(Deserialize)]
struct Frame {
    fl: Option<u8>,
}

#[derive(Deserialize)]
pub(super) struct Readings {
    src: String,
    cat: String,
    samples: Vec<Sample>,
    lost: Vec<(u16, u32, Value, u8)>,
    frames: Vec<Frame>,
}

impl Sample {
    fn sparse(&self) -> Value {
        if self.q == 0 {
            json!([self.i, self.dt, self.v])
        } else {
            json!([self.i, self.dt, self.v, self.q])
        }
    }
}

impl Readings {
    pub(super) fn sparse(&mut self) -> Result<Value, Failure> {
        if self.frames.len() > 1200 || self.samples.len() + self.lost.len() > 1200 {
            return Err(Rejected);
        }
        self.samples
            .extend(self.lost.drain(..).map(|(i, dt, v, q)| Sample {
                frame: None,
                i,
                dt,
                v,
                q,
            }));
        self.samples.sort_by_key(|s| s.dt);
        for sample in &mut self.samples {
            sample.v = reading(sample.v.take())?;
        }
        if self.samples.is_empty() {
            return Ok(json!([]));
        }
        let samples = self.samples.iter().map(Sample::sparse).collect::<Vec<_>>();
        Ok(json!([{"src": self.src, "cat": self.cat, "s": samples}]))
    }

    fn dense_periodic_header(&self, row: &[Sample]) -> Option<Vec<u16>> {
        let first = row.first()?;
        let flags = self.frames.get(first.frame?)?.fl.unwrap_or_default();
        if flags & 4 != 0 || !row.iter().all(|s| s.q == 0 && s.dt == first.dt) {
            return None;
        }
        Some(row.iter().map(|s| s.i).collect())
    }

    pub(super) fn compact(
        &self,
        envelope: &mut Value,
        position: Option<&[u8]>,
    ) -> Result<Vec<u8>, Failure> {
        let groups = self.samples.chunk_by(|a, b| a.frame == b.frame);
        let mut headers = BTreeSet::new();
        for row in groups.clone() {
            if let Some(header) = self.dense_periodic_header(row) {
                headers.insert(header);
                if headers.len() > MAX_CATALOGUE_LAYOUTS {
                    return Err(Rejected);
                }
            }
        }
        for header in headers {
            let mut rows = Vec::new();
            let mut sparse = Vec::new();
            for row in groups.clone() {
                if self.dense_periodic_header(row).as_ref() == Some(&header) {
                    let dt = row.first().ok_or(Rejected)?.dt;
                    let values = std::iter::once(json!(dt)).chain(row.iter().map(|s| s.v.clone()));
                    rows.push(Value::Array(values.collect()));
                } else {
                    sparse.extend(row.iter().map(Sample::sparse));
                }
            }
            let mut part = json!({"src": self.src, "cat": self.cat, "i": header, "r": rows});
            if !sparse.is_empty() {
                part.as_object_mut()
                    .ok_or(Rejected)?
                    .insert("s".into(), Value::Array(sparse));
            }
            *envelope.get_mut("p").ok_or(Rejected)? = Value::Array(vec![part]);
            let mut bytes = Vec::new();
            if encode_value(&mut bytes, envelope, position).is_ok() {
                return Ok(bytes);
            }
        }
        Err(Rejected)
    }
}
