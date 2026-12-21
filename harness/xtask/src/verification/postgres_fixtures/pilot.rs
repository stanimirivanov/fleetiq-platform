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
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Pid, Signal, kill_process_group};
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
        binaries: build(signal)?,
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

const DATABASE_TIMEOUT: Duration = Duration::from_mins(2);
const BUILD_TIMEOUT: Duration = Duration::from_mins(30);

fn invoke(
    program: &str,
    args: &[&str],
    database: Option<&str>,
    cancel: Option<&AtomicUsize>,
    timeout: Duration,
) -> Result<Vec<u8>> {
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
    let mut child = command
        .process_group(0)
        .env("PGHOSTADDR", "127.0.0.1")
        .env("PGHOST", "127.0.0.1")
        .env("PGPORT", "55432")
        .env("PGUSER", "fleetiq")
        .env("PGPASSWORD", "fleetiq-local-only")
        .env("SQLX_OFFLINE", "true")
        .args(args)
        .stderr(Stdio::inherit())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    let (status, stdout) =
        capture(&mut child, cancel, timeout).map_err(|error| format!("{program}: {error}"))?;
    if !status.success() {
        if database.is_some() {
            io::stderr().write_all(&stdout)?;
        }
        return Err(format!("{program} failed: {status}").into());
    }
    Ok(stdout)
}

// Drain concurrently so a large dump cannot block the child. Keep the leader
// unreaped until EOF so a descendant holding the pipe cannot outlive the deadline.
fn capture(
    child: &mut process::Child,
    cancel: Option<&AtomicUsize>,
    timeout: Duration,
) -> Result<(process::ExitStatus, Vec<u8>)> {
    let deadline = Instant::now() + timeout;
    let (send, recv) = std::sync::mpsc::channel();
    let result = (|| {
        let mut reader = child.stdout.take().ok_or("missing child stdout")?;
        thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            let result = reader.read_to_end(&mut bytes).map(|_| bytes);
            drop(send.send(result));
        })?;
        let mut stdout = None;
        loop {
            if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst) != 0) {
                return Err("cancelled".into());
            }
            if Instant::now() >= deadline {
                return Err(format!("timed out after {}s", timeout.as_secs()).into());
            }
            if let Some(bytes) = stdout.take() {
                if let Some(status) = child.try_wait()? {
                    return Ok((status, bytes));
                }
                stdout = Some(bytes);
                thread::sleep(Duration::from_millis(1));
            } else {
                match recv.recv_timeout(Duration::from_millis(25)) {
                    Ok(bytes) => stdout = Some(bytes?),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (),
                    Err(error) => return Err(error.into()),
                }
            }
        }
    })();
    if result.is_err() {
        if kill_process_group(Pid::from_child(child), Signal::KILL).is_err() {
            child.kill()?;
        }
        child.wait()?;
    }
    result
}

fn build(signal: &AtomicUsize) -> Result<[String; 2]> {
    let output = invoke(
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
        None,
        Some(signal),
        BUILD_TIMEOUT,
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

fn sql(cancel: Option<&AtomicUsize>, name: &str, statement: &str) -> Result<String> {
    Ok(String::from_utf8(invoke(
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
        None,
        cancel,
        DATABASE_TIMEOUT,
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
            None,
            "fleetiq",
            &format!("CREATE DATABASE {name} TEMPLATE {source}"),
        )?;
        // Defer cancellation through CREATE. Only an acknowledged CREATE grants ownership.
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
    sql(None, "fleetiq", &format!("DROP DATABASE {name}"))?;
    if !sql(
        None,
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
        let output = invoke(
            binary,
            &["--ignored", "--exact", test],
            Some(name),
            Some(self.signal),
            DATABASE_TIMEOUT,
        )?;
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
        let dump = invoke(
            "pg_dump",
            &[
                &format!("--restrict-key={}", self.key),
                "--exclude-table-data=public._sqlx_migrations",
                "-d",
                name,
            ],
            None,
            Some(self.signal),
            DATABASE_TIMEOUT,
        )?;
        let catalog = sql(
            Some(self.signal),
            name,
            indoc::indoc! {r"
                SELECT version,
                    description,
                    success,
                    encode(checksum, 'hex')
                FROM public._sqlx_migrations
                ORDER BY version;

                SELECT pg_get_userbyid(datdba),
                    datacl,
                    ENCODING,
                    datcollate,
                    datctype,
                    datconnlimit
                FROM pg_database
                WHERE datname = current_database();

                SELECT setrole::regrole,
                    setconfig
                FROM pg_db_role_setting
                WHERE setdatabase = (
                        SELECT oid
                        FROM pg_database
                        WHERE datname = current_database())
                ORDER BY setrole;

                SELECT extname,
                    extversion,
                    extnamespace::regnamespace,
                    extowner::regrole
                FROM pg_extension
                ORDER BY extname;
            "},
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
                sql(Some(self.signal), pages, "INSERT INTO metadata.tenants ( tenant_id, is_active) VALUES ( 'tenant-z', TRUE)")?;
            }
            let [pagination, readiness] = &self.binaries;
            self.worker(pagination, pages, "pilot_fixture")?;
            if fail_fixture {
                return Err("expected duplicate tenant to fail the fixture".into());
            }
            self.worker(readiness, health, "pilot_fixture")?;
            let state = indoc::indoc! {r"
                SELECT (
                        SELECT count(*)
                        FROM metadata.tenants),
                    (
                        SELECT count(*)
                        FROM identity.actors),
                    (
                        SELECT checksum = decode('00', 'hex')
                        FROM public._sqlx_migrations
                        WHERE version = 1)
            "};
            if sql(Some(self.signal), pages, state)?.trim() != "3|1|f" || sql(Some(self.signal), health, state)?.trim() != "0|0|t" {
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

struct Sample {
    index: usize,
    provision: Duration,
    execute: Duration,
    cleanup: Duration,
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
                        samples.push(Sample {
                            index,
                            provision: ready - begin,
                            execute: finished - ready,
                            cleanup: finished.elapsed(),
                        });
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
        samples.sort_by_key(|sample| sample.index);
        let seconds = |field: fn(&Sample) -> Duration| {
            samples
                .iter()
                .map(|sample| format!("{:.3}", field(sample).as_secs_f64()))
                .collect::<Vec<_>>()
                .join(",")
        };
        let mode = if fresh { "fresh" } else { "clone" };
        writeln!(
            io::stdout(),
            "{mode} workers={workers} elapsed={elapsed:.3} provision_s={} execute_s={} cleanup_s={}",
            seconds(|sample| sample.provision),
            seconds(|sample| sample.execute),
            seconds(|sample| sample.cleanup),
        )?;
        Ok(())
    }
}
