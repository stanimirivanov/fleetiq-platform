use super::{
    Claim, Disposition, PgConnection, PostgresRecordCustody, RecordCopy, RoutePin, Withheld, exact,
};
use fleetiq_ingestion::tcp_catalogue::{Assignment, Observations, Outcome, Reading};
use serde_json::{Value, json};

#[derive(PartialEq, Eq)]
struct Selection {
    assignment: Option<Assignment>,
    generation: Option<i64>,
}

/// Opaque precomputed evidence for a single scope, pin and original body.
pub struct BenchPlan<'a> {
    copy: RecordCopy<'a>,
    pin: RoutePin,
    selection: Selection,
    samples: Value,
    diagnostics: Option<Value>,
    winner: Option<(i64, bool)>,
}

async fn selection(
    db: &mut PgConnection,
    copy: RecordCopy<'_>,
    pin: &RoutePin,
) -> Result<Selection, Withheld> {
    let row = sqlx::query_file!(
        "src/ingestion/tcp_custody/selection.sql",
        copy.tenant().as_str(),
        copy.device().as_str(),
        pin.channel.as_str(),
        i64::from(pin.revision.get())
    )
    .fetch_one(db)
    .await
    .map_err(|_| Withheld)?;
    let assignment = match row.assignment {
        None => None,
        Some(id) => Some(Assignment {
            id,
            catalogue: row.catalogue.ok_or(Withheld)?,
            from_ms: row.valid_from_ms.ok_or(Withheld)?,
            until_ms: row.valid_until_ms.ok_or(Withheld)?,
            uncertainty_ms: row.uncertainty_ms.ok_or(Withheld)?,
        }),
    };
    Ok(Selection {
        assignment,
        generation: row.generation,
    })
}

impl PostgresRecordCustody {
    /// Snapshot assignment and state, then compute the synthetic proposal
    /// without holding the connection or a write transaction.
    /// # Errors
    /// Withhold when the item cannot be tied to the exact original bytes.
    pub async fn prepare_bench<'a>(
        &self,
        copy: RecordCopy<'a>,
        pin: &RoutePin,
        observations: Observations<'_>,
    ) -> Result<BenchPlan<'a>, Withheld> {
        let evidence = observations.evidence();
        let body = evidence.item.body();
        if body != copy.body() {
            return Err(Withheld);
        }
        let selected = selection(
            &mut *self.pool.acquire().await.map_err(|_| Withheld)?,
            copy,
            pin,
        )
        .await?;
        let mut winner = None;
        let mut samples = Vec::new();
        for (frame, outcome) in observations.interpret(selected.assignment) {
            let start = frame
                .payload
                .as_ptr()
                .addr()
                .checked_sub(body.as_ptr().addr())
                .ok_or(Withheld)?;
            let end = start.checked_add(frame.payload.len()).ok_or(Withheld)?;
            if body.get(start..end) != Some(frame.payload) {
                return Err(Withheld);
            }
            let (quality, signal) = match outcome {
                Outcome::Unbound => ("unbound", None),
                Outcome::Uncertain => ("ambiguous_time", None),
                Outcome::Unknown => ("unknown_frame", None),
                Outcome::Layout => ("incompatible_layout", None),
                Outcome::Signal(value) => {
                    let time = i64::try_from(frame.capture_ms).map_err(|_| Withheld)?;
                    if winner.is_none_or(|(previous, _)| time >= previous) {
                        winner = Some((time, value >= 8000));
                    }
                    ("decoded", Some(value))
                }
            };
            samples.push(json!({
                "ordinal": frame.ordinal, "start": start, "end": end,
                "bus": frame.bus, "slot": frame.slot, "config_ref": frame.config_ref,
                "id": frame.id, "flags": frame.flags, "extended": frame.extended(),
                "fd": frame.flags & 2 != 0, "observed": frame.observed,
                "capture_ms": frame.capture_ms, "offset_ms": frame.offset_ms,
                "clock": body.get(2), "age_s": evidence.age_s,
                "quality": quality, "bench_level_half_units": signal,
            }));
        }
        let diagnostics = (!evidence.io.is_empty()).then(|| {
            Value::Array(
                evidence
                    .io
                    .iter()
                    .map(|entry| {
                        let (quality, value) = match entry.reading {
                            Reading::Value(raw) => ("valid", Some(raw.to_string())),
                            Reading::Unusable => ("unusable", None),
                            Reading::Opaque => ("opaque", None),
                        };
                        json!({"id":entry.id,"raw":entry.raw,"quality":quality,"value":value})
                    })
                    .collect(),
            )
        });
        Ok(BenchPlan {
            diagnostics,
            copy,
            pin: pin.clone(),
            selection: selected,
            samples: Value::Array(samples),
            winner,
        })
    }

    /// Settle a prepared telemetry copy under normal custody arbitration.
    /// # Errors
    /// Stale proposals and failed writes release no new receipt.
    pub async fn settle_bench(
        &self,
        packet: &[Claim<'_>],
        index: usize,
        plan: &BenchPlan<'_>,
    ) -> Result<Disposition, Withheld> {
        self.commit_item(
            packet,
            index,
            true,
            Some(super::BenchEvidence::Samples(plan)),
        )
        .await
    }

    /// Append an explicitly approved synthetic correction. Never issue a receipt.
    /// # Errors
    /// Requires current authority, an exact accepted copy and current predecessor.
    pub async fn correct_bench(
        &self,
        plan: &BenchPlan<'_>,
        predecessor: i32,
    ) -> Result<(), Withheld> {
        if predecessor < 1 {
            return Err(Withheld);
        }
        let owner = self.owner.as_ref().ok_or(Withheld)?;
        let mut tx = owner.guard().await?;
        sqlx::query!("SET LOCAL synchronous_commit = 'on'")
            .execute(&mut *tx)
            .await
            .map_err(|_| Withheld)?;
        let copy = plan.copy;
        super::super::tcp_owner::reset::lock_history(
            &mut tx,
            copy.tenant().as_str(),
            copy.device().as_str(),
        )
        .await?;
        let prior = exact(&mut tx, copy).await?.ok_or(Withheld)?;
        if !owner.matches_scope(copy, &prior.pin) {
            return Err(Withheld);
        }
        plan.append(
            &mut tx,
            copy,
            &prior.pin,
            prior.work_id,
            predecessor.checked_add(1).ok_or(Withheld)?,
        )
        .await?;
        tx.commit().await.map_err(|_| Withheld)
    }
}

impl BenchPlan<'_> {
    pub(super) async fn append(
        &self,
        db: &mut PgConnection,
        copy: RecordCopy<'_>,
        pin: &RoutePin,
        work: i64,
        revision: i32,
    ) -> Result<(), Withheld> {
        if self.copy.tenant() != copy.tenant()
            || self.copy.device() != copy.device()
            || self.copy.body() != copy.body()
            || &self.pin != pin
            || self.selection != selection(db, copy, pin).await?
        {
            return Err(Withheld);
        }
        let tenant = copy.tenant().as_str();
        let device = copy.device().as_str();
        sqlx::query_file!(
            "src/ingestion/tcp_custody/revision.sql",
            tenant,
            device,
            work,
            revision,
            self.selection.assignment.map(|a| a.id),
            self.samples,
            self.winner.map(|w| w.0),
            self.winner.map(|w| w.1)
        )
        .fetch_one(&mut *db)
        .await
        .map_err(|_| Withheld)?;
        if revision == 1
            && let Some(entries) = &self.diagnostics
        {
            sqlx::query_file!(
                "src/ingestion/tcp_custody/diagnostics.sql",
                tenant,
                device,
                work,
                entries
            )
            .execute(&mut *db)
            .await
            .map_err(|_| Withheld)?;
        }
        if self.winner.is_some() || revision > 1 {
            sqlx::query_file!(
                "src/ingestion/tcp_custody/publish.sql",
                tenant,
                device,
                work,
                revision
            )
            .execute(db)
            .await
            .map_err(|_| Withheld)?;
        }
        Ok(())
    }
}

impl std::fmt::Debug for BenchPlan<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BenchPlan").finish_non_exhaustive()
    }
}

impl PostgresRecordCustody {
    /// Project one committed bench revision into the reply-free semantic queue.
    /// Returns false when no active, unlocked work is visible.
    ///
    /// # Errors
    /// Database failure rolls back the complete statement, including progress.
    pub async fn publish_bench_once(&self) -> Result<bool, Withheld> {
        sqlx::query_file!("src/ingestion/tcp_custody/project.sql")
            .execute(&self.pool)
            .await
            .map(|result| result.rows_affected() == 1)
            .map_err(|_| Withheld)
    }
}
