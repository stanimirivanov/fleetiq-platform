use fleetiq_domain::{
    AssetId, DefinitionVersion, PropertyDefinitionId, PropertyDefinitionRef, SignalTarget,
};
use fleetiq_postgres::PostgresCurrentStateRepository;
use fleetiq_projection::{ProjectionMaintenance, ProjectionTick};
use sqlx::{
    PgPool,
    postgres::{PgPoolOptions, PgSslMode},
};
use std::{error::Error, io, net::Ipv4Addr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};
pub(super) const INSERT: &str = indoc::indoc! { r"
    INSERT INTO history.asset_property_changes (
        tenant_id,
        message_id,
        protocol_package_id,
        protocol_package_version,
        output_index,
        binding_id,
        binding_revision,
        event_time_basis,
        event_at_ms,
        resolution_effective_at_ms,
        resolution_known_at_ms)
    VALUES (
        'tenant-a',
        'message-1',
        'vendor.protocol',
        '1',
        $1,
        'binding-1',
        1,
        $2,
        $3,
        1000,
        150)
    ON CONFLICT
        DO NOTHING
    " };
pub(super) async fn setup(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(include_str!("../property_history/topology.sql"))
        .execute(pool)
        .await?;
    Ok(())
}
pub(super) async fn append(
    pool: &PgPool,
    output: i64,
    basis: &str,
    event: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(INSERT)
        .bind(output)
        .bind(basis)
        .bind(event)
        .execute(pool)
        .await?;
    Ok(())
}
pub(super) fn target(property: &str, version: u32) -> Result<SignalTarget, Box<dyn Error>> {
    Ok(SignalTarget::new(
        AssetId::new("asset-a")?,
        PropertyDefinitionRef::new(
            PropertyDefinitionId::new(property)?,
            DefinitionVersion::new(version)?,
        ),
    ))
}
pub(super) async fn drain(
    repository: &PostgresCurrentStateRepository,
) -> Result<(), Box<dyn Error>> {
    for _ in 0..5 {
        if repository.tick().await? == ProjectionTick::Idle {
            return Ok(());
        }
    }
    Err("projection did not drain within fixture bound".into())
}

// Open a separate pool so observation cannot reuse the maintenance session.
pub(super) async fn fresh_repository(
    using: &PgPool,
) -> Result<PostgresCurrentStateRepository, sqlx::Error> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*using.connect_options()).clone())
        .await?;
    Ok(PostgresCurrentStateRepository::new(pool))
}

// Relay one fixture connection and close it after PostgreSQL sends COMMIT's
// CommandComplete, without delivering that acknowledgement to the client.
pub(super) async fn hide_commit_acknowledgement(
    using: &PgPool,
) -> Result<(PostgresCurrentStateRepository, JoinHandle<io::Result<()>>), Box<dyn Error>> {
    let options = using.connect_options();
    let upstream = (options.get_host().to_owned(), options.get_port());
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let relay = tokio::spawn(async move {
        let (client, _) = listener.accept().await?;
        let server = TcpStream::connect(upstream).await?;
        let (mut client_rx, mut client_tx) = client.into_split();
        let (mut server_rx, mut server_tx) = server.into_split();
        tokio::select! {
            result = relay_until_committed(&mut server_rx, &mut client_tx) => result,
            result = tokio::io::copy(&mut client_rx, &mut server_tx) => {
                result?;
                Err(io::Error::other("client disconnected before PostgreSQL acknowledged COMMIT"))
            }
        }
    });
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(
            (*options)
                .clone()
                .host("127.0.0.1")
                .port(port)
                .ssl_mode(PgSslMode::Disable),
        )
        .await?;
    Ok((PostgresCurrentStateRepository::new(pool), relay))
}

async fn relay_until_committed(
    server: &mut (impl AsyncReadExt + Unpin),
    client: &mut (impl AsyncWriteExt + Unpin),
) -> io::Result<()> {
    loop {
        let tag = server.read_u8().await?;
        let size = server.read_u32().await?;
        let payload_size = size
            .checked_sub(4)
            .ok_or_else(|| io::Error::other("invalid PostgreSQL message length"))?;
        let mut payload = vec![0; usize::try_from(payload_size).map_err(io::Error::other)?];
        server.read_exact(&mut payload).await?;
        if tag == b'C' && payload == b"COMMIT\0" {
            return Ok(());
        }
        client.write_u8(tag).await?;
        client.write_u32(size).await?;
        client.write_all(&payload).await?;
    }
}
