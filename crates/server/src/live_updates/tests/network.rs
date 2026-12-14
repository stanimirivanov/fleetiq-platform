//! Exercise HTTP/1 SSE bytes over a real listener, not only an in-memory stream.
use super::*;
use fleetiq_projection::ProjectionMaintenance;
use serde_json::{Value, json};
use std::net::SocketAddr;
use tokio::{net::TcpListener, time::timeout};
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn serve(pool: &PgPool) -> (Server, SocketAddr) {
    seed(pool).await;
    let app = crate::application_router(pool.clone(), &config())
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = Server(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    }));
    (server, address)
}
async fn request(address: SocketAddr, path: &str, after: Option<&str>) -> reqwest::Response {
    let client = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .read_timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let mut request = client
        .get(format!("http://{address}{path}"))
        .bearer_auth(TOKEN)
        .header("accept", "text/event-stream");
    if let Some(cursor) = after {
        request = request.header("last-event-id", cursor);
    }
    let response = request.send().await.unwrap();
    assert_eq!(response.headers()["cache-control"], "no-store");
    response
}

struct EventStream {
    response: reqwest::Response,
    pending: Vec<u8>,
}
async fn connect(address: SocketAddr, path: &str, after: Option<&str>) -> EventStream {
    let response = request(address, path, after).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    EventStream {
        response,
        pending: Vec::new(),
    }
}
async fn event(stream: &mut EventStream) -> (String, Option<String>, Value) {
    timeout(Duration::from_secs(15), async {
        loop {
            let frame_end = stream.pending.windows(2).position(|bytes| bytes == b"\n\n");
            if let Some(end) = frame_end {
                assert!(end + 2 < 65536);
                let frame: Vec<_> = stream.pending.drain(..end + 2).collect();
                let mut name = None;
                let mut id = None;
                let mut data = None;
                for line in std::str::from_utf8(&frame).unwrap().lines() {
                    let (field, value) = line.split_once(':').unwrap_or((line, ""));
                    let value = value.strip_prefix(' ').unwrap_or(value);
                    match field {
                        "event" => name = Some(value.to_owned()),
                        "id" => id = Some(value.to_owned()),
                        "data" => data = Some(serde_json::from_str(value).unwrap()),
                        _ => {}
                    }
                }
                return (name.unwrap(), id, data.unwrap());
            }
            assert!(stream.pending.len() < 65536);
            let bytes = stream
                .response
                .chunk()
                .await
                .unwrap()
                .expect("expected SSE frame");
            stream.pending.extend_from_slice(&bytes);
        }
    })
    .await
    .unwrap()
}
#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tcp_reconnect_replaces_committed_state_and_revocation_stops_delivery(pool: PgPool) {
    let (_server, address) = serve(&pool).await;
    let mut first = connect(address, ROOT, None).await;
    let (name, cursor, snapshot) = event(&mut first).await;
    assert_eq!(name, "snapshot");
    let cursor = cursor.expect("snapshot must carry an SSE id");
    assert_eq!(snapshot["generation"], "1");
    assert_eq!(snapshot["revision"], "0");
    assert_eq!(snapshot["items"], json!([]));
    drop(first);
    PostgresCurrentStateRepository::new(pool.clone())
        .tick()
        .await
        .unwrap();
    let mut resumed = connect(address, ROOT, Some(&cursor)).await;
    let (name, next_cursor, update) = event(&mut resumed).await;
    assert_eq!(name, "replace");
    let next_cursor = next_cursor.expect("replacement must carry an SSE id");
    assert_ne!(cursor, next_cursor);
    assert_eq!(update["base_revision"], snapshot["revision"]);
    assert_eq!(update["snapshot"]["generation"], snapshot["generation"]);
    assert_eq!(update["snapshot"]["revision"], "1");
    assert_eq!(
        update["snapshot"]["items"][0]["change"]["value"]["value"],
        "9223372036854775807"
    );
    drop(resumed);
    let mut resumed = connect(address, ROOT, Some(&next_cursor)).await;
    let (name, id, heartbeat) = event(&mut resumed).await;
    assert_eq!(name, "heartbeat");
    assert_eq!(id, None);
    assert_eq!(heartbeat["generation"], update["snapshot"]["generation"]);
    assert_eq!(heartbeat["revision"], update["snapshot"]["revision"]);
    sqlx::query!(
        r"
        DELETE FROM identity.tenant_action_grants
        WHERE tenant_id = 'tenant-a'
            AND actor_id = 'operator-a'
            AND action = 'telemetry.read'
        "
    )
    .execute(&pool)
    .await
    .unwrap();
    // A previously authorized heartbeat may already be in the socket buffer.
    // It cannot be recalled; authority must still terminate the demanded stream.
    let mut ended = false;
    for _ in 0..3 {
        let (name, cursor, control) = event(&mut resumed).await;
        assert_eq!(cursor, None);
        if name == "stream-ended" {
            assert_eq!(control["reason"], "access_denied");
            ended = true;
            break;
        }
        assert_eq!(name, "heartbeat");
    }
    assert!(ended);
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tcp_cursor_from_before_rebuild_requires_a_fresh_snapshot(pool: PgPool) {
    let (_server, address) = serve(&pool).await;
    let repository = PostgresCurrentStateRepository::new(pool);
    repository.tick().await.unwrap();

    let mut first = connect(address, ROOT, None).await;
    let (name, cursor, snapshot) = event(&mut first).await;
    assert_eq!(name, "snapshot");
    assert_eq!(snapshot["generation"], "1");
    assert_eq!(snapshot["revision"], "1");
    assert_eq!(
        snapshot["items"][0]["change"]["value"]["value"],
        "9223372036854775807"
    );
    let cursor = cursor.expect("snapshot must carry an SSE id");
    drop(first);

    repository
        .rebuild(&TenantId::new("tenant-a").unwrap())
        .await
        .unwrap();
    let mut stale = connect(address, ROOT, Some(&cursor)).await;
    let (name, id, control) = event(&mut stale).await;
    assert_eq!(name, "resnapshot-required");
    assert_eq!(id, None);
    assert_eq!(control, json!({"reason": "projection_reset"}));
    assert_eq!(stale.pending, [] as [u8; 0]);
    assert!(stale.response.chunk().await.unwrap().is_none());

    let mut fresh = connect(address, ROOT, None).await;
    let (name, id, rebuilt) = event(&mut fresh).await;
    assert_eq!(name, "snapshot");
    assert_ne!(id.expect("fresh snapshot must carry an SSE id"), cursor);
    assert_eq!(rebuilt["generation"], "2");
    assert_eq!(rebuilt["revision"], "2");
    assert_eq!(rebuilt["items"], snapshot["items"]);
}

async fn assert_problem(
    address: SocketAddr,
    path: &str,
    cursor: &str,
    status: u16,
    kind: &str,
    title: &str,
) {
    let response = request(address, path, Some(cursor)).await;
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    let body: Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"status": status, "type": kind, "title": title})
    );
}

#[sqlx::test(migrator = "fleetiq_postgres::MIGRATOR")]
async fn tcp_cursor_cannot_cross_tenants_with_the_same_property_scope(pool: PgPool) {
    let (_server, address) = serve(&pool).await;
    let repository = PostgresCurrentStateRepository::new(pool.clone());
    repository.tick().await.unwrap();
    let mut first = connect(address, ROOT, None).await;
    let (name, cursor, snapshot) = event(&mut first).await;
    assert_eq!(name, "snapshot");
    assert_eq!(
        snapshot["items"][0]["change"]["value"]["value"],
        "9223372036854775807"
    );
    let cursor = cursor.expect("tenant A snapshot must carry an SSE id");
    drop(first);

    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO metadata.property_definitions
            (tenant_id, property_id, version, display_name, value_kind, canonical_unit)
        VALUES ('tenant-b', 'electrical.voltage', 1, 'Voltage', 'integer', 'volt');

        INSERT INTO metadata.asset_type_definitions
            (tenant_id, type_id, version, display_name, property_count)
        VALUES ('tenant-b', 'equipment', 1, 'Equipment', 1);

        INSERT INTO metadata.asset_type_properties
            (tenant_id, type_id, type_version, property_id, property_version, property_ordinal)
        VALUES ('tenant-b', 'equipment', 1, 'electrical.voltage', 1, 1);

        INSERT INTO metadata.assets (tenant_id, asset_id, type_id, type_version, display_name)
        VALUES ('tenant-b', 'asset-a', 'equipment', 1, 'Asset A');
    " })
    .execute(&pool)
    .await
    .unwrap();
    let other_path = ROOT.replace("tenant-a", "tenant-b");
    assert_problem(
        address,
        &other_path,
        &cursor,
        403,
        "urn:fleetiq:problem:forbidden",
        "Access denied",
    )
    .await;
    sqlx::raw_sql(indoc::indoc! { r"
        INSERT INTO identity.tenant_action_grants (tenant_id, actor_id, action)
        VALUES ('tenant-b', 'operator-a', 'telemetry.read');
    " })
    .execute(&pool)
    .await
    .unwrap();
    assert_problem(
        address,
        &other_path,
        &cursor,
        400,
        "urn:fleetiq:problem:invalid-request",
        "Invalid request",
    )
    .await;

    let mut second = connect(address, &other_path, None).await;
    let (name, id, other_snapshot) = event(&mut second).await;
    assert_eq!(name, "snapshot");
    assert_ne!(id.expect("tenant B snapshot must carry an SSE id"), cursor);
    assert_eq!(other_snapshot["generation"], "0");
    assert_eq!(other_snapshot["revision"], "0");
    assert_eq!(other_snapshot["items"], json!([]));
}
