//! Emit only the historical, rollback-only PostgreSQL 18 qualification fixture.
//! The caller owns psql and its private connection settings.

use std::{collections::BTreeMap, fmt::Write as _, io::Write as _, path::Path};

use serde::Deserialize;
use sha2::{Digest, Sha256, Sha384};

use super::read_regular;

const MANIFEST: &str = "contracts/postgresql/runtime-grants.v1.json";
// Freeze the reviewed v1 bytes, including all nine command names, checked flags,
// schema, table, column and function identifiers. This also rejects duplicate
// map keys that a JSON map deserializer would otherwise silently collapse.
const V1_SHA256: &str = "d84aac89be4cc42f185c441355cfb3a504dc77e6eeb43086751161b4e3b21821";
// Never stream an edited probe or a partial chain to an administrator session.
// Requalify the complete transaction on disposable PostgreSQL before repinning.
const TRANSACTION_SHA256: &str = "9b7fd886012b7affcccefa195cb206b3e2d53ea34e141c9e5d3b0d6fc14eb05d";
const RETENTION: &str = "crates/postgres/src/history/retention";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Contract {
    format: String,
    postgres_major: u32,
    migration_head: Head,
    common: Common,
    commands: BTreeMap<String, Grants>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    version: i64,
    sha384: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Common {
    database: Vec<String>,
    select: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grants {
    schemas: Vec<String>,
    select: Vec<String>,
    insert: Vec<String>,
    #[serde(default)]
    update: Vec<String>,
    #[serde(default)]
    delete: Vec<String>,
    #[serde(default)]
    update_columns: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    execute: Vec<String>,
}

pub(crate) fn run(root: &Path) -> Result<(), String> {
    let sql = transaction(root).map_err(|error| {
        format!("{error}. Run from the repository root of the reviewed 0059 checkout with its original manifest and SQL files")
    })?;
    std::io::stdout()
        .lock()
        .write_all(sql.as_bytes())
        .map_err(|error| format!("cannot write grant fixture to psql: {}. Check the receiving process and discard the disposable database", error.kind()))
}

fn transaction(root: &Path) -> Result<String, String> {
    let manifest = read_regular(root, MANIFEST)?;
    let contract: Contract = serde_json::from_str(&manifest).map_err(|error| {
        // Serde's full message can contain untrusted field names or values.
        format!(
            "invalid grant manifest {MANIFEST}: {:?} at line {}, column {}",
            error.classify(),
            error.line(),
            error.column()
        )
    })?;
    if contract.format != "fleetiq-postgresql-runtime-grants.v1"
        || contract.postgres_major != 18
        || contract.common.database != ["CONNECT"]
        || contract.common.select != ["public._sqlx_migrations"]
    {
        return Err(format!(
            "{MANIFEST}: unsupported grant contract or common privileges"
        ));
    }
    if hex(&Sha256::digest(manifest))? != V1_SHA256 {
        return Err(format!(
            "{MANIFEST} differs from the reviewed v1 commands and permissions"
        ));
    }
    let migrations =
        crate::migrations::working_migrations(root).map_err(|error| error.to_string())?;
    if migrations.last_key_value().map(|(version, _)| *version)
        != Some(contract.migration_head.version)
    {
        return Err(format!(
            "grant migration head version mismatch: migrations/ must end at version {} from {MANIFEST}",
            contract.migration_head.version
        ));
    }
    let count = migrations.len();
    let mut rows = Vec::new();
    for (version, path) in migrations {
        let bytes = std::fs::read(root.join(&path))
            .map_err(|error| format!("cannot read migration {path}: {}", error.kind()))?;
        let checksum = hex(&Sha384::digest(bytes))?;
        if version == contract.migration_head.version && checksum != contract.migration_head.sha384
        {
            return Err(format!(
                "grant migration head checksum mismatch for {path} against {MANIFEST}"
            ));
        }
        rows.push(format!("({version}, '{checksum}')"));
    }
    let ledger = rows.join(",\n          ");
    let mut sql = format!(
        include_str!("postgres_grants/begin.sql"),
        count = count,
        ledger = ledger
    );
    for (command, grants) in contract.commands {
        let role = format!(
            "grant_test_{}",
            command
                .trim_end_matches(" --check-schema")
                .replace('-', "_")
        );
        sql.push_str(&grants.for_role(&role)?);
        write!(
            sql,
            include_str!("postgres_grants/denials.sql"),
            role = role,
            count = count
        )
        .map_err(|_| "cannot format grant denials")?;
    }
    sql.push_str(&read_regular(
        root,
        "contracts/postgresql/runtime-grants-check.sql",
    )?);
    sql.push('\n');
    let context = read_regular(root, &format!("{RETENTION}/context.sql"))?;
    let candidates = read_regular(root, &format!("{RETENTION}/candidates.sql"))?;
    write!(
        sql,
        include_str!("postgres_grants/retention.sql"),
        context = context,
        candidates = candidates
    )
    .map_err(|_| "cannot format retention preview")?;
    if hex(&Sha256::digest(&sql))? != TRANSACTION_SHA256 {
        return Err(
            "grant transaction differs from the qualified migration chain or SQL probes (runtime-grants-check.sql, retention/context.sql, retention/candidates.sql)".to_owned(),
        );
    }
    Ok(sql)
}

fn hex(bytes: &[u8]) -> Result<String, String> {
    let mut digest = String::new();
    for byte in bytes {
        write!(digest, "{byte:02x}").map_err(|_| "cannot format checksum")?;
    }
    Ok(digest)
}

impl Grants {
    fn for_role(&self, role: &str) -> Result<String, String> {
        let mut sql = format!(
            "CREATE ROLE {role} NOLOGIN NOINHERIT NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS;\n\
             GRANT CONNECT ON DATABASE fleetiq_grant_contract_test TO {role};\n\
             GRANT USAGE ON SCHEMA {} TO {role};\n\
             GRANT SELECT ON TABLE public._sqlx_migrations TO {role};\n",
            self.schemas.join(", ")
        );
        for (action, tables) in [
            ("SELECT", &self.select),
            ("INSERT", &self.insert),
            ("UPDATE", &self.update),
            ("DELETE", &self.delete),
        ] {
            if !tables.is_empty() {
                writeln!(
                    sql,
                    "GRANT {action} ON TABLE {} TO {role};",
                    tables.join(", ")
                )
                .map_err(|_| "cannot format table grants")?;
            }
        }
        for (table, columns) in &self.update_columns {
            writeln!(
                sql,
                "GRANT UPDATE ({}) ON TABLE {table} TO {role};",
                columns.join(", ")
            )
            .map_err(|_| "cannot format column grants")?;
        }
        if !self.execute.is_empty() {
            writeln!(
                sql,
                "GRANT EXECUTE ON FUNCTION {} TO {role};",
                self.execute.join(", ")
            )
            .map_err(|_| "cannot format routine grants")?;
        }
        Ok(sql)
    }
}
