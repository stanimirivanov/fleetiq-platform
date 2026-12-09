//! Reads a stored v1 segment and encodes its original tenant-owned evidence.
use fleetiq_archive::{decode, encode};
use fleetiq_domain::TenantId;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let tenant = TenantId::new("tenant-a")?;
    let archived = include_bytes!("../tests/fixtures/property-history-v1-parquet-60.1.parquet");
    let rows = decode(&tenant, archived)?;
    let segment = encode(&tenant, &rows)?;
    let restored = decode(&tenant, &segment)?;
    println!(
        "Restored {} property changes from {} Parquet bytes.",
        restored.len(),
        segment.len()
    );
    Ok(())
}
