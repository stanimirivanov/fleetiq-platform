use super::{PostgresTcpOwner, Withheld, reset::lock_history};
use fleetiq_ingestion::Snapshot;
use serde_json::{Value, json};

impl PostgresTcpOwner {
    /// Apply one agreed candidate under the owner and queue-history fences.
    /// Invalid positions, retries, conflicts and stale snapshots do nothing.
    /// # Errors
    /// Ownership or storage failure leaves no usable new evidence.
    pub async fn snapshot(&self, snapshot: &Snapshot<'_>) -> Result<bool, Withheld> {
        let mut tx = self.guard().await?;
        let tenant = self.tenant.as_str();
        let device = self.device.as_str();
        lock_history(&mut tx, tenant, device).await?;
        let (kind, body, [boot, connection, revision]) = snapshot.original();
        let mut facts = fields(snapshot).ok_or(Withheld)?;
        if kind == 0x13 {
            let periods = sqlx::query_file_scalar!(
                "src/ingestion/tcp_owner/queue.sql",
                tenant,
                device,
                &snapshot.boots(),
                0_i16
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
            if !snapshot.coherent(&periods) {
                return Ok(false);
            }
            let queues = sqlx::query_file!(
                "src/ingestion/tcp_owner/snapshot_periods.sql",
                tenant,
                device
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
            for row in queues {
                let key = if row.queue == 0 {
                    "events"
                } else {
                    "telemetry"
                };
                if let Some(bounds) = facts.get_mut(key) {
                    if let Some(period) = row.period.filter(|p| *p <= i64::from(boot)) {
                        bounds
                            .as_object_mut()
                            .ok_or(Withheld)?
                            .insert("period".into(), json!(period));
                    } else {
                        facts.as_object_mut().ok_or(Withheld)?.remove(key);
                    }
                }
            }
        }
        let written = sqlx::query_file!(
            "src/ingestion/tcp_owner/snapshot.sql",
            tenant,
            device,
            i64::try_from(self.generation.get()).map_err(|_| Withheld)?,
            i64::from(boot),
            i64::from(connection),
            i16::from(kind),
            i64::from(revision),
            body,
            facts
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| Withheld)?
        .rows_affected();
        tx.commit().await.map_err(|_| Withheld)?;
        Ok(written == 1)
    }
}

fn word(bytes: &[u8], start: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(start..)?.first_chunk()?))
}

fn field<'a>(object: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    Some(
        object
            .as_object_mut()?
            .entry(key)
            .or_insert_with(|| json!({})),
    )
}

fn fields(snapshot: &Snapshot<'_>) -> Option<Value> {
    let (kind, body, _) = snapshot.original();
    let mut facts = if kind == 0x12 {
        json!({"capabilities":word(body,12)?,"bus_count":body.get(16)?})
    } else {
        let age = word(body, 22)?;
        json!({"uptime_ms":u64::from_be_bytes(*body.get(12..)?.first_chunk()?),
            "health":body.get(20)?,"clock":body.get(21)?,"age_s":(age!=u32::MAX).then_some(age)})
    };
    for &(tag, value) in snapshot.descriptors() {
        let scope = value.first()?.to_string();
        match (tag, value) {
            (1..=6, _) => {
                let name = [
                    "manufacturer",
                    "model",
                    "hardware",
                    "firmware",
                    "bootloader",
                    "profile",
                ]
                .get(usize::from(tag - 1))?;
                *field(&mut facts, name)? = json!(std::str::from_utf8(value).ok()?);
            }
            (0x10, [_, slot, formats, ..]) => {
                let reference = word(value, 3)?;
                *field(field(&mut facts, "can")?, &scope)? = json!({"slot":slot,"formats":formats,"reference":(reference!=0).then_some(reference)});
            }
            (0x20, [_, state]) => *field(field(&mut facts, "controllers")?, &scope)? = json!(state),
            (0x21, [queue, fill, ..]) => {
                let key = if *queue == 0 { "events" } else { "telemetry" };
                *field(&mut facts, key)? = json!({"fill":(*fill!=255).then_some(fill),"oldest":word(value,2)?,"next":word(value,6)?,
                    "drop":word(value,10).zip(word(value,14))});
            }
            (0x22, [complete, entries @ ..]) => {
                let mut active = Vec::new();
                for entry in entries.as_chunks::<13>().0 {
                    active.push(json!({"code":u16::from_be_bytes(*entry.first_chunk()?),"severity":entry.get(2)?,
                        "bus":entry.get(3)?,"slot":entry.get(4)?,"boot":word(entry,5)?,"sequence":word(entry,9)?}));
                }
                *field(&mut facts, "inventory")? = json!({"complete":*complete==1,"active":active});
            }
            (0x83, [_, _, a, b, ..]) => {
                let format = u16::from_be_bytes([*a, *b]);
                *field(
                    field(field(&mut facts, "limits")?, &scope)?,
                    &format.to_string(),
                )? = json!(value);
            }
            (0x84, [_, a, b, c, d]) => {
                *field(field(&mut facts, "sampler")?, &scope)? = json!({"used":u16::from_be_bytes([*a,*b]),"capacity":u16::from_be_bytes([*c,*d])});
            }
            (0x85, [_, known, active]) => {
                *field(field(&mut facts, "pressure")?, &scope)? =
                    json!({"known":known,"active":active});
            }
            _ => return None,
        }
    }
    Some(facts)
}
