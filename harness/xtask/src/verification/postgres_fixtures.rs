//! Opt-in local timings, independent of the verification catalogue.

#[cfg(unix)]
pub(crate) mod pilot;

const LOCAL: &str = "postgres://fleetiq:fleetiq-local-only@127.0.0.1:55432/fleetiq";

fn require_local() -> Result<(), String> {
    if std::env::var("DATABASE_URL").as_deref() != Ok(LOCAL) {
        return Err("use the disposable local Compose database on port 55432".into());
    }
    Ok(())
}

pub(crate) fn run() -> Result<(), String> {
    require_local()?;
    println!("sample,target,create_us,migrate_us,setup_us,body_us,cleanup_us");
    for pass in 1..=5 {
        let output = std::process::Command::new("cargo")
            .args([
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
                "--",
                "--ignored",
                "--exact",
                "measure_fixture_phases",
                "--nocapture",
                "--quiet",
            ])
            .env("SQLX_OFFLINE", "true")
            // SQLx honors PGHOSTADDR even with a numeric URL host.
            .env("PGHOSTADDR", "127.0.0.1")
            .stderr(std::process::Stdio::inherit())
            .output()
            .map_err(|error| format!("cannot start fixture pass {pass}: {error}"))?;
        if !output.status.success() {
            return Err(format!("fixture pass {pass} failed: {}", output.status));
        }
        // A missing exact test filter also exits successfully.
        let stdout = std::str::from_utf8(&output.stdout).map_err(|_| "invalid fixture output")?;
        let rows: Vec<_> = stdout
            .lines()
            .filter(|line| line.starts_with("fixture,"))
            .collect();
        if rows.len() != 2 || !valid_pair(&rows) {
            return Err(format!(
                "expected five timings from each fixture in pass {pass}"
            ));
        }
        for row in rows {
            println!("{row}");
        }
    }
    Ok(())
}

fn valid_pair(rows: &[&str]) -> bool {
    ["probe_tenant_catalog", "probe_health"]
        .iter()
        .all(|target| {
            rows.iter().any(|row| {
                let mut fields = row.split(',').skip(1);
                fields.next() == Some(*target)
                    && (0..5).all(|_| {
                        fields
                            .next()
                            .is_some_and(|field| field.parse::<u128>().is_ok())
                    })
                    && fields.next().is_none()
            })
        })
}
