//! Exercise the real committed tree with Cargo. The architecture gate needs no Nextest install.

use super::{Scratch, application_source, cargo, check_source, doctests, git};
use crate::verification::measurements::Measurements;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn commit(root: &Path) {
    for args in [
        vec!["add", "-u"],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "fixture",
        ],
    ] {
        assert!(git(root).args(args).status().unwrap().success());
    }
}

fn fixture() -> Scratch {
    let dir = Scratch::create("full-suite").unwrap();
    let root = &dir.0;
    fs::create_dir(root.join(".config")).unwrap();
    fs::write(
        root.join(".config/nextest.toml"),
        include_str!("../../../../../.config/nextest.toml"),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver='3'\nmembers=['fleetiq-*']\n",
    )
    .unwrap();
    for package in ["fleetiq-server", "fleetiq-postgres"] {
        let path = root.join(package);
        fs::create_dir_all(path.join("src")).unwrap();
        fs::write(
            path.join("Cargo.toml"),
            format!("[package]\nname='{package}'\nversion='1.0.0'\nedition='2024'\n"),
        )
        .unwrap();
        fs::write(path.join("src/lib.rs"), "").unwrap();
    }
    fs::write(root.join("ingestion.json"), ingestion().to_string()).unwrap();
    fs::write(root.join("alert-selection.json"), selection().to_string()).unwrap();
    fs::create_dir(root.join("harness")).unwrap();
    fs::write(root.join("harness/marker"), "").unwrap();
    fs::write(root.join("fixture"), "").unwrap();
    fs::write(root.join("fleetiq-server/src/lib.rs"), SERVER).unwrap();
    fs::create_dir(root.join("fleetiq-postgres/tests")).unwrap();
    fs::write(
        root.join("fleetiq-postgres/tests/alert_lifecycle.rs"),
        POSTGRES,
    )
    .unwrap();
    assert!(
        Command::new("cargo")
            .current_dir(root)
            .arg("generate-lockfile")
            .status()
            .unwrap()
            .success()
    );
    assert!(git(root).args(["init", "-q"]).status().unwrap().success());
    assert!(root.join(".git").is_dir());
    assert!(git(root).args(["add", "."]).status().unwrap().success());
    assert!(root.join(".git/index").is_file());
    commit(root);
    fs::write(root.join("untracked"), "").unwrap();
    dir
}

fn ingestion() -> Value {
    json!({
        "schema":"fleetiq.ingestion-measurement.v1","binary":"BINARY","test":"TEST",
        "frames":4,"telemetry_frames":2,"payload_bytes":8,"connections":2,
        "workload":{"sampling_window_ms":10000,"maximum_frames":512},
        "rejected_excess_connections":1,"pending_after":0,
        "elapsed_ms":1,"completed_frames_per_second":4000.0,
        "ack_latency_us":{"p50":0,"p95":1,"p99":1},
        "resource_observations":{"process_rss_before_kib":null,"process_rss_after_kib":null,
            "process_high_water_kib":null,"database_pool_size_after":1}
    })
}

fn selection() -> Value {
    let probe = |rows: u64| {
        json!({
            "samples":5,"selected_rows":rows,"latency_us":{"min":0,"p50":1,"max":2},
            "plan":{"execution_ms":0.1,"planning_ms":0.2,"shared_hit_blocks":3,
                "shared_read_blocks":0,"temp_read_blocks":0,"temp_written_blocks":0,
                "nodes":[{"type":"Limit","rows":0.0,"loops":1}]}
        })
    };
    let observations = [0, 256, 4096, 32768].map(|count| {
        json!({
            "bulk_receipted_history":count,"unconsumed_other_scope":count,"receipts_before":count,
            "worker_idle_turn_us":1,"worker_pending_turn_us":2,
            "fully_receipted":probe(0),"pending":probe(1)
        })
    });
    json!({"schema":"fleetiq.alert-selection-measurement.v1","binary":"BINARY","test":"TEST",
        "observations":observations})
}

const SERVER: &str = r#"
//! ```
//! assert_eq!(2 + 2, 4);
//! ```
#[test] #[ignore] fn ignored() { panic!("ignored test ran") }
#[test] fn committed_fixture() {
    assert!(std::path::Path::new("../fixture").exists(), "missing committed fixture");
}
mod tcp_ingestion { mod tests { mod measured {
    #[test] fn measured_bounded_tcp_envelope() {
        std::fs::create_dir_all("../target/ingestion-measurements").unwrap();
        std::fs::write(format!("../target/ingestion-measurements/tcp-{}.json", std::env::var("FLEETIQ_MEASUREMENT_RUN").unwrap()),
            std::fs::read_to_string("../ingestion.json").unwrap()
                .replace("BINARY", env!("CARGO_PKG_NAME"))
                .replace("TEST", std::thread::current().name().unwrap())).unwrap();
    }
} } }
"#;

const POSTGRES: &str = r#"
#[test] #[ignore] fn ignored() { panic!("ignored test ran") }
mod measured {
    #[test] fn measured_retained_history_selection() {
        std::fs::create_dir_all("../target/alert-selection-measurements").unwrap();
        std::fs::write(format!("../target/alert-selection-measurements/selection-{}.json", std::env::var("FLEETIQ_MEASUREMENT_RUN").unwrap()),
            std::fs::read_to_string("../alert-selection.json").unwrap()
                .replace("BINARY", concat!(env!("CARGO_PKG_NAME"), "::", env!("CARGO_CRATE_NAME")))
                .replace("TEST", std::thread::current().name().unwrap())).unwrap();
    }
}
"#;

fn run_tests(root: &Path) -> Result<(), String> {
    let mut command = cargo(root, &root.join("target"));
    command.args(["test", "--workspace", "--locked", "--tests"]);
    let measurements = Measurements::prepare(root, &mut command)?;
    let output = command.output().unwrap();
    if !output.status.success() {
        return Err(format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    measurements.verify()
}

#[test]
fn full_suite_rejects_missing_or_ignored_measurements_even_with_stale_reports() {
    let dir = fixture();
    let root = &dir.0;
    run_tests(root).unwrap();
    for (path, source, name) in [
        ("fleetiq-server/src/lib.rs", SERVER, "ingestion"),
        (
            "fleetiq-postgres/tests/alert_lifecycle.rs",
            POSTGRES,
            "alert-selection",
        ),
    ] {
        for renamed in [
            source.replace("fn measured_", "fn renamed_"),
            source.replace("CARGO_PKG_NAME", "CARGO_PKG_VERSION"),
        ] {
            fs::write(root.join(path), renamed).unwrap();
            let error = run_tests(root).unwrap_err();
            assert!(
                error.contains(&format!("wrong {name} measurement identity")),
                "{error}"
            );
        }
        for attr in ["#[cfg(any())]", "#[test] #[ignore]"] {
            fs::write(
                root.join(path),
                source.replace("#[test] fn measured", &format!("{attr} fn measured")),
            )
            .unwrap();
            let error = run_tests(root).unwrap_err();
            assert!(
                error.contains(&format!("fresh {name} measurement")),
                "{error}"
            );
        }
        fs::write(root.join(path), source).unwrap();
    }
    run_tests(root).unwrap();
}

#[test]
fn full_suite_requires_typed_workloads_and_observations() {
    let dir = fixture();
    let root = &dir.0;
    for (name, report, workload, observation) in [
        ("ingestion", ingestion(), "/workload", "/ack_latency_us/p95"),
        (
            "alert-selection",
            selection(),
            "/observations",
            "/observations/3/pending/plan/nodes/0/rows",
        ),
    ] {
        let path = root.join(format!("{name}.json"));
        for (field, value, reason) in [
            (
                "/schema",
                json!("measurement.v2"),
                format!("wrong {name} measurement schema"),
            ),
            (
                workload,
                json!([]),
                format!("invalid {name} measurement evidence"),
            ),
            (
                observation,
                json!("unknown"),
                format!("invalid {name} measurement evidence"),
            ),
        ] {
            let mut damaged = report.clone();
            *damaged.pointer_mut(field).unwrap() = value;
            fs::write(&path, damaged.to_string()).unwrap();
            let error = run_tests(root).unwrap_err();
            assert!(error.contains(&reason), "{error}");
            assert!(
                error.contains(&format!("target/{name}-measurements/")),
                "{error}"
            );
            assert!(
                error.contains(&format!("fleetiq.{name}-measurement.v1")),
                "{error}"
            );
            assert!(
                error.contains("docs/development/verification.md#"),
                "{error}"
            );
            assert!(error.contains("restore"), "{error}");
        }
        let empty = json!({"schema":report["schema"], "binary":"BINARY","test":"TEST"});
        fs::write(&path, empty.to_string()).unwrap();
        assert!(
            run_tests(root)
                .unwrap_err()
                .contains(&format!("invalid {name} measurement evidence"))
        );
        fs::write(path, report.to_string()).unwrap();
    }
    run_tests(root).unwrap();
}

#[test]
fn only_committed_fixtures_can_satisfy_isolated_tests_and_doctests() {
    let dir = fixture();
    let root = &dir.0;
    let server = root.join("fleetiq-server/src/lib.rs");
    fs::write(&server, SERVER.replace("2 + 2, 4", "2 + 2, 5")).unwrap();
    assert!(
        check_source(root)
            .unwrap_err()
            .contains("commit tracked changes")
    );
    fs::remove_file(root.join("fixture")).unwrap();
    commit(root);
    fs::write(root.join("fixture"), "").unwrap();
    let scratch = Scratch::create("broken").unwrap();
    let isolated = application_source(root, &scratch).unwrap();
    assert!(!isolated.join("harness").exists());
    assert!(!isolated.join("untracked").exists());
    assert!(
        run_tests(&isolated)
            .unwrap_err()
            .contains("missing committed fixture")
    );
    assert!(
        doctests(&isolated)
            .unwrap_err()
            .contains("run application doctests")
    );
    assert!(
        git(root)
            .args(["add", "fixture"])
            .status()
            .unwrap()
            .success()
    );
    fs::write(server, SERVER).unwrap();
    commit(root);
    check_source(root).unwrap();
    let scratch = Scratch::create("restored").unwrap();
    let isolated = application_source(root, &scratch).unwrap();
    run_tests(&isolated).unwrap();
    doctests(&isolated).unwrap();
}

#[cfg(unix)]
#[test]
fn measurements_never_follow_redirected_directories() {
    let dir = Scratch::create("measurement-links").unwrap();
    let root = &dir.0;
    fs::create_dir(root.join("target")).unwrap();
    let mut command = Command::new("cargo");
    let run = Measurements::prepare(root, &mut command).unwrap();
    std::os::unix::fs::symlink(root, root.join("target/ingestion-measurements")).unwrap();
    assert!(run.verify().unwrap_err().contains("symlink"));
    assert!(Measurements::prepare(root, &mut command).is_err());
}

#[test]
fn one_run_cannot_reuse_another_runs_measurements() {
    let dir = fixture();
    let mut pending = Command::new("cargo");
    pending.env("FLEETIQ_MEASUREMENT_RUN", "invalid");
    let run = Measurements::prepare(&dir.0, &mut pending).unwrap();
    let (_, Some(id)) = pending
        .get_envs()
        .find(|(key, _)| *key == "FLEETIQ_MEASUREMENT_RUN")
        .unwrap()
    else {
        panic!("missing measurement id")
    };
    assert!(id.to_str().unwrap().parse::<u128>().is_ok());
    run_tests(&dir.0).unwrap();
    assert!(
        run.verify()
            .unwrap_err()
            .contains("fresh ingestion measurement")
    );
}
