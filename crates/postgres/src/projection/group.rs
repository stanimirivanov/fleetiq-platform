//! One repeatable read across a bounded set of exact resources.
use super::PostgresCurrentStateRepository;
use crate::{
    error::{PostgresRepositoryError, classify_database_error, corrupt},
    history::HistoryRow,
};
use fleetiq_access::{AuthorizedTenant, ReadTelemetry};
use fleetiq_domain::SignalTarget;
use fleetiq_history::StoredPropertyChange;
use std::collections::HashMap;

/// A tenant projection checkpoint and its visible resources in one database view.
#[derive(Debug)]
pub struct TelemetryGroup {
    /// Projection generation, including rebuilds.
    pub generation: i64,
    /// Latest committed tenant position.
    pub revision: i64,
    /// True if committed work awaits projection.
    pub pending: bool,
    /// Missing keys are unavailable in this grant and installation.
    pub resources: HashMap<SignalTarget, TelemetryResource>,
}
/// Exact installed property evidence, newest interpretation first.
#[derive(Debug)]
pub struct TelemetryResource {
    /// Definition value kind.
    pub kind: String,
    /// Canonical unit. No unit conversion is implied.
    pub unit: Option<String>,
    /// Retained history cannot establish full coverage after reclamation.
    pub archived: bool,
    /// At least one earlier interpretation was omitted.
    pub truncated: bool,
    /// Bounded immutable observations.
    pub rows: Vec<StoredPropertyChange>,
}

impl PostgresCurrentStateRepository {
    /// Fetch current or half-open event-time history with a constant query count.
    ///
    /// # Errors
    /// Invalid bounds, storage errors or inconsistent persisted evidence.
    pub async fn telemetry_group(
        &self,
        grant: &AuthorizedTenant<ReadTelemetry>,
        targets: &[SignalTarget],
        window: Option<(i64, i64)>,
    ) -> Result<TelemetryGroup, PostgresRepositoryError> {
        if !(1..=100).contains(&targets.len())
            || window.is_some_and(|(start, end)| {
                !(1..=604_800_000).contains(&(i128::from(end) - i128::from(start)))
            })
        {
            return Err(corrupt("telemetry.group", "invalid bounds"));
        }
        let tenant = grant.tenant_id();
        let mut tx = self.pool.begin().await.map_err(classify_database_error)?;
        sqlx::raw_sql(indoc::indoc! { r"
            SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY;

            SET LOCAL statement_timeout = '2s';

            SET LOCAL idle_in_transaction_session_timeout = '8s';
            " })
        .execute(&mut *tx)
        .await
        .map_err(classify_database_error)?;
        let head = sqlx::query_file!("src/projection/head.sql", tenant.as_str())
            .fetch_one(&mut *tx)
            .await
            .map_err(classify_database_error)?;
        let mut assets = Vec::new();
        let mut properties = Vec::new();
        let mut versions = Vec::new();
        for t in targets {
            assets.push(t.asset_id().as_str().to_owned());
            properties.push(t.property().id().as_str().to_owned());
            versions.push(i64::from(t.property().version().get()));
        }
        let scopes = sqlx::query_file!(
            "src/projection/group/resources.sql",
            tenant.as_str(),
            &assets,
            &properties,
            &versions,
            grant.actor_id().as_str(),
            window.is_some()
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(classify_database_error)?;
        assets.clear();
        properties.clear();
        versions.clear();
        let mut resources = HashMap::new();
        for scope in scopes {
            let i = usize::try_from(scope.position - 1)
                .map_err(|e| corrupt("telemetry.position", e))?;
            let t = targets
                .get(i)
                .ok_or_else(|| corrupt("telemetry.position", "invalid ordinal"))?;
            if !scope.archived {
                assets.push(t.asset_id().as_str().to_owned());
                properties.push(t.property().id().as_str().to_owned());
                versions.push(i64::from(t.property().version().get()));
            }
            resources.insert(
                t.clone(),
                TelemetryResource {
                    kind: scope.value_kind,
                    unit: scope.canonical_unit,
                    archived: scope.archived,
                    truncated: false,
                    rows: Vec::new(),
                },
            );
        }
        let limit = 2048 / targets.len();
        let rows = evidence(
            &mut tx,
            tenant.as_str(),
            &assets,
            &properties,
            &versions,
            window,
            limit,
        )
        .await?;
        tx.commit().await.map_err(classify_database_error)?;
        for row in rows {
            let change = row.into_domain(tenant)?;
            let resource = resources
                .get_mut(change.target())
                .ok_or_else(|| corrupt("telemetry.resource", "mismatched target"))?;
            if resource.rows.len() == limit {
                resource.truncated = true;
            } else {
                resource.rows.push(change);
            }
        }
        Ok(TelemetryGroup {
            revision: head.revision,
            generation: head.generation,
            pending: head.pending,
            resources,
        })
    }
}

async fn evidence(
    connection: &mut sqlx::PgConnection,
    tenant: &str,
    assets: &[String],
    properties: &[String],
    versions: &[i64],
    window: Option<(i64, i64)>,
    limit: usize,
) -> Result<Vec<HistoryRow>, PostgresRepositoryError> {
    let rows = if let Some((start, end)) = window {
        let sentinel = i64::try_from(limit + 1).map_err(|e| corrupt("telemetry.limit", e))?;
        sqlx::query_file_as!(
            HistoryRow,
            "src/projection/group/window.sql",
            tenant,
            assets,
            properties,
            versions,
            start,
            end,
            sentinel
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(classify_database_error)?
    } else {
        sqlx::query_file_as!(
            HistoryRow,
            "src/projection/group/live.sql",
            tenant,
            assets,
            properties,
            versions
        )
        .fetch_all(&mut *connection)
        .await
        .map_err(classify_database_error)?
    };
    Ok(rows)
}
