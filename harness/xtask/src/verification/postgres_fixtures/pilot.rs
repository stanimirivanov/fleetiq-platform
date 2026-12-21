//! Own the private databases outside the test processes, including on panic or interrupt.

use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, process::CommandExt},
    panic::{self, AssertUnwindSafe},
    process::{self, Command, ExitCode, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use signal_hook::{
    consts::{SIGINT, SIGTERM},
    flag,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) fn run(fail_fixture: bool) -> ExitCode {
    let signal = Arc::new(AtomicUsize::new(0));
    let result = supervise(&signal, fail_fixture);
    if let Err(error) = &result {
        eprintln!("template pilot failed: {error}");
    }
    match signal.load(Ordering::SeqCst) {
        130 => ExitCode::from(130),
        143 => ExitCode::from(143),
        _ if result.is_err() => ExitCode::FAILURE,
        _ => ExitCode::SUCCESS,
    }
}

fn supervise(signal: &Arc<AtomicUsize>, fail_fixture: bool) -> Result<()> {
    super::require_local()?;
    flag::register_usize(SIGINT, Arc::clone(signal), 130)?;
    flag::register_usize(SIGTERM, Arc::clone(signal), 143)?;
    writeln!(io::stdout(), "supervisor_pid={}", process::id())?;
    let pilot = Pilot {
        signal,
        binaries: build()?,
        key: random_key()?,
    };
    let start = Instant::now();
    let teardown = pilot.database("template1", |source| {
        pilot.migrate(source)?;
        writeln!(
            io::stdout(),
            "prepare_s={:.3}",
            start.elapsed().as_secs_f64()
        )?;
        let verify = Instant::now();
        pilot.verify(source, fail_fixture)?;
        writeln!(
            io::stdout(),
            "verify_s={:.3}",
            verify.elapsed().as_secs_f64()
        )?;
        for workers in [1, 4] {
            for template in [
                "template1",
                source,
                source,
                "template1",
                "template1",
                source,
            ] {
                pilot.trial(template, workers)?;
            }
        }
        Ok(Instant::now())
    })?;
    writeln!(
        io::stdout(),
        "teardown_s={:.3}",
        teardown.elapsed().as_secs_f64()
    )?;
    pilot.checkpoint()
}

fn random_key() -> Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}

fn child(program: &str, args: &[&str]) -> Result<Vec<u8>> {
    invoke(program, args, None)
}

fn invoke(program: &str, args: &[&str], database: Option<&str>) -> Result<Vec<u8>> {
    let mut command = Command::new(program);
    for (name, _) in env::vars_os() {
        if name.as_bytes().starts_with(b"PG") {
            command.env_remove(name);
        }
    }
    if let Some(name) = database {
        command.env("FLEETIQ_PILOT_DATABASE", name);
    }
    // Isolate terminal interrupts and pin hostaddr independently of the URL and .env.
    let output = command
        .process_group(0)
        .env("PGHOSTADDR", "127.0.0.1")
        .env("PGHOST", "127.0.0.1")
        .env("PGPORT", "55432")
        .env("PGUSER", "fleetiq")
        .env("PGPASSWORD", "fleetiq-local-only")
        .env("SQLX_OFFLINE", "true")
        .args(args)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    if !output.status.success() {
        if database.is_some() {
            io::stderr().write_all(&output.stdout)?;
        }
        return Err(format!("{program} failed: {}", output.status).into());
    }
    Ok(output.stdout)
}

fn build() -> Result<[String; 2]> {
    let output = child(
        "cargo",
        &[
            "test",
            "--locked",
            "--all-features",
            "-p",
            "fleetiq-postgres",
            "-p",
            "fleetiq-server",
            "--test",
            "tenant_catalog",
            "--test",
            "health",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ],
    )?;
    let mut artifacts = std::collections::BTreeMap::new();
    for line in std::str::from_utf8(&output)?.lines() {
        let message: serde_json::Value = serde_json::from_str(line)?;
        if let (Some(name), Some(path)) = (
            message
                .pointer("/target/name")
                .and_then(serde_json::Value::as_str),
            message
                .get("executable")
                .and_then(serde_json::Value::as_str),
        ) && message
            .pointer("/target/kind/0")
            .and_then(serde_json::Value::as_str)
            == Some("test")
            && artifacts.insert(name.to_owned(), path.to_owned()).is_some()
        {
            return Err("duplicate pilot test binary".into());
        }
    }
    Ok([
        artifacts
            .remove("tenant_catalog")
            .ok_or("missing tenant_catalog binary")?,
        artifacts.remove("health").ok_or("missing health binary")?,
    ])
}

fn sql(name: &str, statement: &str) -> Result<String> {
    Ok(String::from_utf8(child(
        "psql",
        &[
            "-XAtq",
            "-v",
            "ON_ERROR_STOP=1",
            "-d",
            name,
            "-c",
            statement,
        ],
    )?)?)
}

struct Pilot<'a> {
    signal: &'a AtomicUsize,
    binaries: [String; 2],
    key: String,
}

impl Pilot<'_> {
    fn checkpoint(&self) -> Result<()> {
        if self.signal.load(Ordering::SeqCst) != 0 {
            return Err("cancelled".into());
        }
        Ok(())
    }

    fn database<T>(&self, source: &str, work: impl FnOnce(&str) -> Result<T>) -> Result<T> {
        self.checkpoint()?;
        let name = format!("pilot_{}", random_key()?);
        writeln!(io::stdout(), "create {name} from {source}")?;
        sql(
            "fleetiq",
            &format!("CREATE DATABASE {name} TEMPLATE {source}"),
        )?;
        // Never interrupt an in-flight CREATE or drop a name whose CREATE failed.
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            self.checkpoint()?;
            work(&name)
        }));
        let cleanup = remove(&name);
        if let Err(error) = &cleanup {
            eprintln!("cleanup failed for {name}: {error}");
        }
        let value = result.unwrap_or_else(|payload| panic::resume_unwind(payload))?;
        cleanup?;
        self.checkpoint()?;
        Ok(value)
    }
}

fn remove(name: &str) -> Result<()> {
    sql("fleetiq", &format!("DROP DATABASE {name}"))?;
    if !sql(
        "fleetiq",
        &format!("SELECT datname FROM pg_database WHERE datname = '{name}'"),
    )?
    .is_empty()
    {
        return Err(format!("database leaked: {name}").into());
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    dump: Vec<u8>,
    catalog: String,
}

impl Pilot<'_> {
    fn worker(&self, binary: &str, name: &str, test: &str) -> Result<()> {
        self.checkpoint()?;
        let output = invoke(binary, &["--ignored", "--exact", test], Some(name))?;
        // A missing exact filter also exits successfully.
        if !std::str::from_utf8(&output)?
            .lines()
            .any(|line| line == format!("test {test} ... ok"))
        {
            return Err(format!("missing pilot test: {test}").into());
        }
        Ok(())
    }

    fn migrate(&self, name: &str) -> Result<()> {
        let [_, health] = &self.binaries;
        self.worker(health, name, "pilot_migrate")
    }

    fn snapshot(&self, name: &str) -> Result<Snapshot> {
        self.checkpoint()?;
        // Compare opaque dump bytes with a single per-run key. Never restore the dumps.
        let dump = child(
            "pg_dump",
            &[
                &format!("--restrict-key={}", self.key),
                "--exclude-table-data=public._sqlx_migrations",
                "-d",
                name,
            ],
        )?;
        let catalog = sql(
            name,
            "
            SELECT version, description, success, encode(checksum, 'hex')
            FROM public._sqlx_migrations ORDER BY version;
            SELECT pg_get_userbyid(datdba), datacl, encoding, datcollate, datctype, datconnlimit
            FROM pg_database WHERE datname = current_database();
            SELECT setrole::regrole, setconfig FROM pg_db_role_setting
            WHERE setdatabase = (SELECT oid FROM pg_database WHERE datname = current_database())
            ORDER BY setrole;
            SELECT extname, extversion, extnamespace::regnamespace, extowner::regrole
            FROM pg_extension ORDER BY extname;
        ",
        )?;
        if dump.is_empty() || catalog.is_empty() {
            return Err("empty database snapshot".into());
        }
        Ok(Snapshot { dump, catalog })
    }

    fn verify(&self, source: &str, fail_fixture: bool) -> Result<()> {
        let expected = self.database("template1", |fresh| {
            self.migrate(fresh)?;
            self.snapshot(fresh)
        })?;
        if self.snapshot(source)? != expected {
            return Err("template differs from fresh migration".into());
        }
        self.database(source, |pages| self.database(source, |health| {
            if self.snapshot(pages)? != expected || self.snapshot(health)? != expected {
                return Err("clone differs from fresh migration".into());
            }
            if fail_fixture {
                sql(pages, "INSERT INTO metadata.tenants (tenant_id, is_active) VALUES ('tenant-z', true)")?;
            }
            let [pagination, readiness] = &self.binaries;
            self.worker(pagination, pages, "pilot_fixture")?;
            if fail_fixture {
                return Err("expected duplicate tenant to fail the fixture".into());
            }
            self.worker(readiness, health, "pilot_fixture")?;
            let state = "
                SELECT (SELECT count(*) FROM metadata.tenants),
                       (SELECT count(*) FROM identity.actors),
                       (SELECT checksum = decode('00', 'hex')
                        FROM public._sqlx_migrations WHERE version = 1)";
            if sql(pages, state)?.trim() != "3|1|f" || sql(health, state)?.trim() != "0|0|t" {
                return Err("fixture writes crossed database boundaries".into());
            }
            if self.snapshot(pages)?.dump == expected.dump || self.snapshot(health)?.catalog == expected.catalog {
                return Err("snapshot missed seed or checksum drift".into());
            }
            Ok(())
        }))?;
        if self.database(source, |later| self.snapshot(later))? != expected {
            return Err("fixture writes survived recloning".into());
        }
        writeln!(io::stdout(), "parity and isolation passed")?;
        Ok(())
    }
}

impl Pilot<'_> {
    fn trial(&self, source: &str, workers: usize) -> Result<()> {
        let start = Instant::now();
        let queue = AtomicUsize::new(0);
        let fresh = source == "template1";
        let [pages, health] = &self.binaries;
        let mut samples = std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..workers {
                handles.push(scope.spawn(|| -> Result<_> {
                    let mut samples = Vec::new();
                    loop {
                        let index = queue.fetch_add(1, Ordering::Relaxed);
                        if index >= 8 {
                            return Ok(samples);
                        }
                        let binary = if index.is_multiple_of(2) {
                            pages
                        } else {
                            health
                        };
                        let begin = Instant::now();
                        let (ready, finished) = self.database(source, |name| {
                            if fresh {
                                self.migrate(name)?;
                            }
                            let ready = Instant::now();
                            self.worker(binary, name, "pilot_fixture")?;
                            Ok((ready, Instant::now()))
                        })?;
                        samples.push((index, ready - begin, finished - ready, finished.elapsed()));
                    }
                }));
            }
            let mut all = Vec::new();
            for handle in handles {
                all.extend(handle.join().map_err(|_| "pilot thread panicked")??);
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(all)
        })?;
        self.checkpoint()?;
        let elapsed = start.elapsed().as_secs_f64();
        samples.sort_by_key(|sample| sample.0);
        let seconds = |value: std::time::Duration| format!("{:.3}", value.as_secs_f64());
        let mode = if fresh { "fresh" } else { "clone" };
        writeln!(
            io::stdout(),
            "{mode} workers={workers} elapsed={elapsed:.3} provision_s={} execute_s={} cleanup_s={}",
            samples
                .iter()
                .map(|sample| seconds(sample.1))
                .collect::<Vec<_>>()
                .join(","),
            samples
                .iter()
                .map(|sample| seconds(sample.2))
                .collect::<Vec<_>>()
                .join(","),
            samples
                .iter()
                .map(|sample| seconds(sample.3))
                .collect::<Vec<_>>()
                .join(",")
        )?;
        Ok(())
    }
}
