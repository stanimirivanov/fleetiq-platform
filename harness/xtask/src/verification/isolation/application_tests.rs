//! Exercise the real committed tree with Cargo. The architecture gate needs no Nextest install.

use super::{Scratch, application_source, cargo, check_source, doctests, git};
use crate::verification::measurements::Measurements;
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

const SERVER: &str = r##"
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
            r#"{"schema":"fleetiq.ingestion-measurement.v1"}"#).unwrap();
    }
} } }
"##;

const POSTGRES: &str = r##"
#[test] #[ignore] fn ignored() { panic!("ignored test ran") }
mod measured {
    #[test] fn measured_retained_history_selection() {
        std::fs::create_dir_all("../target/alert-selection-measurements").unwrap();
        std::fs::write(format!("../target/alert-selection-measurements/selection-{}.json", std::env::var("FLEETIQ_MEASUREMENT_RUN").unwrap()),
            r#"{"schema":"fleetiq.alert-selection-measurement.v1"}"#).unwrap();
    }
}
"##;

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
        fs::write(
            root.join(path),
            source.replace("measurement.v1", "measurement.v2"),
        )
        .unwrap();
        assert!(
            run_tests(root)
                .unwrap_err()
                .contains(&format!("wrong {name} measurement schema"))
        );
        fs::write(root.join(path), source).unwrap();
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
