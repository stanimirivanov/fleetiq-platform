//! Workflow fixtures prove semantic weakening cannot hide behind matching text.

use std::{fs, path::Path};

use super::{TEMPLATE, check, check_document, render};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn template() -> String {
    fs::read_to_string(Path::new(ROOT).join(TEMPLATE)).expect("reviewed CI template")
}

fn workflow() -> String {
    fs::read_to_string(Path::new(ROOT).join(super::WORKFLOW)).expect("workflow action tags")
}

fn generated() -> String {
    render(&template(), &workflow()).expect("valid CI placeholders")
}

#[test]
fn checked_in_workflow_matches_authoritative_inventory() {
    check(Path::new(ROOT)).expect("regenerate intentional CI changes with verify --write-ci");
}

#[test]
fn advisory_dispatch_choices_are_separate_from_pull_request_verification() {
    let expected = generated();
    let yaml = yaml_rust2::YamlLoader::load_from_str(&expected).unwrap();
    let workflow = &yaml[0];
    let events = &workflow["on"];
    assert_eq!(events.as_hash().unwrap().len(), 3);
    assert!(!events["pull_request"].is_badvalue());
    let pilot = &events["workflow_dispatch"]["inputs"]["pilot"];
    assert_eq!(pilot["type"].as_str(), Some("choice"));
    assert_eq!(pilot["default"].as_str(), Some("coverage"));
    let choices: Vec<_> = pilot["options"]
        .as_vec()
        .unwrap()
        .iter()
        .filter_map(yaml_rust2::Yaml::as_str)
        .collect();
    assert_eq!(
        choices,
        [
            "coverage",
            "application-shards",
            "isolation-shards",
            "mutation",
            "mutation-identifier",
            "mutation-live-cursor",
            "mutation-frame-processing",
            "mutation-sdk-process-output",
            "mutation-wasm-session-turn",
        ]
    );
    assert!(
        workflow["concurrency"]["group"]
            .as_str()
            .unwrap()
            .contains("inputs.pilot")
    );
    let jobs = &workflow["jobs"];
    assert_eq!(
        jobs["coverage"]["if"].as_str(),
        Some("github.event_name == 'workflow_dispatch' && inputs.pilot == 'coverage'")
    );
    assert_eq!(
        jobs["mutation"]["if"].as_str(),
        Some(
            "github.event_name == 'workflow_dispatch' && (inputs.pilot == 'mutation' || inputs.pilot == 'mutation-identifier' || inputs.pilot == 'mutation-live-cursor' || inputs.pilot == 'mutation-frame-processing' || inputs.pilot == 'mutation-sdk-process-output' || inputs.pilot == 'mutation-wasm-session-turn')"
        )
    );
    assert!(jobs["coverage"]["needs"].is_badvalue());
    assert!(jobs["mutation"]["needs"].is_badvalue());
    assert!(jobs["mutation"]["services"].is_badvalue());
    assert_eq!(jobs["mutation"]["timeout-minutes"].as_i64(), Some(15));
    let mutation_steps = jobs["mutation"]["steps"].as_vec().unwrap();
    for choice in [
        "mutation",
        "mutation-identifier",
        "mutation-live-cursor",
        "mutation-frame-processing",
        "mutation-sdk-process-output",
        "mutation-wasm-session-turn",
    ] {
        let command = format!("cargo xtask verify --group {choice}");
        let condition = format!("inputs.pilot == '{choice}'");
        assert_eq!(
            mutation_steps
                .iter()
                .filter(|step| step["run"].as_str() == Some(command.as_str()))
                .map(|step| step["if"].as_str())
                .collect::<Vec<_>>(),
            [Some(condition.as_str())]
        );
    }
    let artifact = mutation_steps
        .iter()
        .find(|step| step["with"]["name"].as_str() == Some("harness-mutation"))
        .expect("CI must publish the mutation verification evidence");
    assert_eq!(
        artifact["if"].as_str(),
        Some(
            "always() && (steps.relationship.outcome == 'success' \
             || steps.relationship.outcome == 'failure' \
             || steps.identifier.outcome == 'success' || steps.identifier.outcome == 'failure' \
             || steps.live_cursor.outcome == 'success' || steps.live_cursor.outcome == 'failure' \
             || steps.frame_processing.outcome == 'success' || steps.frame_processing.outcome == 'failure' \
             || steps.sdk_process_output.outcome == 'success' || steps.sdk_process_output.outcome == 'failure' \
             || steps.wasm_session_turn.outcome == 'success' || steps.wasm_session_turn.outcome == 'failure')"
        )
    );
    assert_eq!(
        artifact["with"]["path"].as_str(),
        Some("target/verification/mutation-*.json")
    );
    assert_eq!(
        jobs["rust-tests"]["if"].as_str(),
        Some(
            "github.event_name == 'pull_request' || (github.event_name == 'push' && github.ref == 'refs/heads/main') || (github.event_name == 'workflow_dispatch' && (inputs.pilot == 'coverage' || inputs.pilot == 'application-shards'))"
        )
    );
    assert_eq!(jobs["coverage"]["services"], jobs["rust-tests"]["services"]);
    assert_eq!(jobs["coverage"]["runs-on"], jobs["rust-tests"]["runs-on"]);
    assert!(expected.contains("HARNESS_BASE: ${{ github.event.pull_request.base.sha }}"));
    assert!(!expected.contains("github.event.before"));
}

fn rust_cache_index(steps: &[yaml_rust2::Yaml]) -> Option<usize> {
    let mut index = None;
    for (position, step) in steps.iter().enumerate() {
        let uses_cache = step["uses"]
            .as_str()
            .and_then(|action| action.split_once('@'))
            .is_some_and(|(repo, _)| repo.eq_ignore_ascii_case("Swatinem/rust-cache"));
        assert_eq!(
            uses_cache,
            step["id"].as_str() == Some("rust-cache"),
            "{step:?}"
        );
        if uses_cache {
            assert!(index.is_none(), "duplicate Rust cache action");
            index = Some(position);
        }
    }
    index
}

#[test]
fn only_main_pushes_can_warm_the_two_regular_rust_jobs() {
    let yaml = yaml_rust2::YamlLoader::load_from_str(&generated()).unwrap();
    let workflow = &yaml[0];
    let push = &workflow["on"]["push"];
    assert_eq!(push.as_hash().unwrap().len(), 2);
    let branches = push["branches"].as_vec().unwrap();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].as_str(), Some("main"));
    let jobs = &workflow["jobs"];
    assert_eq!(
        jobs["rust-static"]["if"].as_str(),
        Some(
            "github.event_name == 'pull_request' || (github.event_name == 'push' && github.ref == 'refs/heads/main')"
        )
    );
    for (name, job) in jobs.as_hash().unwrap() {
        let name = name.as_str().unwrap();
        let producer = matches!(name, "rust-static" | "rust-tests");
        assert_eq!(job["if"].as_str().unwrap().contains("'push'"), producer);
        let steps = job["steps"].as_vec().unwrap();
        let cache = rust_cache_index(steps).map(|index| &steps[index]);
        assert_eq!(cache.is_some(), producer || name == "coverage");
        if let Some(cache) = cache {
            assert_eq!(
                cache["with"]["save-if"].as_str(),
                Some("${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}")
            );
            assert_eq!(cache["with"]["cache-on-failure"].as_bool(), Some(false));
        }
    }
}

#[test]
fn rust_cache_fallback_is_bound_to_all_compatibility_inputs() {
    let yaml = yaml_rust2::YamlLoader::load_from_str(&generated()).unwrap();
    let jobs = &yaml[0]["jobs"];
    for name in ["rust-tests", "rust-static"] {
        let steps = jobs[name]["steps"].as_vec().unwrap();
        let cache = &steps[rust_cache_index(steps).unwrap()];
        let inputs = &cache["with"];
        let key = inputs["key"].as_str().unwrap();
        for required in [
            "runner.os",
            "runner.arch",
            "github.job",
            "rust-toolchain.toml",
            "**/Cargo.toml",
            "**/Cargo.lock",
            "**/.cargo/config.toml",
            ".config/nextest.toml",
            ".github/workflows/ci.yml",
        ] {
            assert!(
                key.contains(required),
                "missing {required} in {name} restore prefix"
            );
        }
        assert!(inputs["shared-key"].is_badvalue());
        assert_eq!(
            inputs["env-vars"].as_str(),
            Some("RUSTFLAGS RUSTDOCFLAGS CARGO_BUILD_TARGET")
        );
    }
}

#[test]
fn rust_warming_tracks_the_key_and_never_skips_verification_on_hits() {
    let yaml = yaml_rust2::YamlLoader::load_from_str(&generated()).unwrap();
    let workflow = &yaml[0];
    let paths = workflow["on"]["push"]["paths"]
        .as_vec()
        .expect("bounded main warming paths");
    let jobs = &workflow["jobs"];
    for name in ["rust-tests", "rust-static"] {
        let steps = jobs[name]["steps"].as_vec().unwrap();
        let cache = rust_cache_index(steps).unwrap();
        let key = steps[cache]["with"]["key"].as_str().unwrap();
        let files = key
            .split_once("hashFiles(")
            .unwrap()
            .1
            .split_once(')')
            .unwrap()
            .0;
        assert_eq!(
            paths
                .iter()
                .map(|path| path.as_str().unwrap())
                .collect::<Vec<_>>(),
            files
                .split(", ")
                .map(|file| file.trim_matches('\''))
                .collect::<Vec<_>>()
        );
        for step in &steps[cache + 1..] {
            if step["with"]["retention-days"].is_badvalue() {
                assert!(step["if"].is_badvalue(), "{name}: {step:?}");
            } else {
                assert_eq!(
                    step["if"].as_str(),
                    Some("always() && steps.verify.outcome != 'skipped'")
                );
            }
        }
    }
}

#[test]
fn fizzbee_checks_run_independently_on_pull_requests() {
    let actual = workflow();
    let yaml = yaml_rust2::YamlLoader::load_from_str(&actual).unwrap();
    let workflow = &yaml[0];
    assert_eq!(workflow["permissions"]["contents"].as_str(), Some("read"));
    let job = &workflow["jobs"]["fizzbee"];
    assert_eq!(
        job["if"].as_str(),
        Some("github.event_name == 'pull_request'")
    );
    assert_eq!(job["runs-on"].as_str(), Some("ubuntu-26.04"));
    assert!(job["needs"].is_badvalue());
    assert!(job["services"].is_badvalue());
    assert!(job["permissions"].is_badvalue());
    let steps = job["steps"].as_vec().unwrap();
    let command = steps
        .iter()
        .find(|step| step["run"].as_str() == Some("cargo xtask verify --group fizzbee"))
        .expect("CI must run the same FizzBee command as developers");
    assert_eq!(command["id"].as_str(), Some("verify"));
    assert!(command["if"].is_badvalue());
    assert!(command["continue-on-error"].is_badvalue());
    let artifact = steps
        .iter()
        .find(|step| step["with"]["name"].as_str() == Some("harness-fizzbee"))
        .expect("CI must publish the FizzBee verification evidence");
    assert_eq!(
        artifact["if"].as_str(),
        Some("always() && steps.verify.outcome != 'skipped'")
    );
    assert_eq!(
        artifact["with"]["path"].as_str(),
        Some("target/verification/*.json")
    );
    assert_eq!(
        artifact["with"]["if-no-files-found"].as_str(),
        Some("error")
    );
}

#[test]
fn trigger_and_trusted_base_drift_are_rejected() {
    let fixture = Fixture::new();
    let original = generated();
    let trigger = "on:\n  pull_request:\n";
    for changed in [
        original.replacen(trigger, "on:\n  push:\n    branches: [main]\n", 1),
        original.replacen(
            trigger,
            "on:\n  pull_request:\n  push:\n    branches: [main]\n",
            1,
        ),
        original.replacen("    branches: [main]", "    branches: ['**']", 1),
        original.replacen("  push:\n", "  pull_request_target:\n", 1),
        original.replacen("  workflow_dispatch:\n", "", 1),
        original.replacen(
            trigger,
            "on:\n  pull_request:\n  schedule:\n    - cron: '0 0 * * *'\n",
            1,
        ),
        original.replacen(trigger, "on:\n  pull_request:\n    branches: [main]\n", 1),
        original.replace("github.event.pull_request.base.sha", "github.event.before"),
        original.replace("${{ github.event.pull_request.base.sha }}", "HEAD^"),
    ] {
        assert_ne!(changed, original);
        fs::write(fixture.0.join(super::WORKFLOW), changed).unwrap();
        assert!(
            check(&fixture.0).is_err(),
            "event or trusted-base drift must fail"
        );
    }
}

#[test]
fn generated_document_and_crlf_are_accepted() {
    let expected = generated();
    assert_eq!(check_document(&expected, &expected), Ok(()));
    assert_eq!(
        check_document(&expected.replace('\n', "\r\n"), &expected),
        Ok(())
    );
}

#[test]
fn rust_static_installs_pinned_pgformatter_before_running_its_gate() {
    let workflow: yaml_rust2::Yaml = yaml_rust2::YamlLoader::load_from_str(&generated())
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    let steps = workflow["jobs"]["rust-static"]["steps"].as_vec().unwrap();
    let install = steps
        .iter()
        .position(|step| step["run"].as_str() == Some("bash scripts/install-pgformatter.sh"));
    let verify = steps
        .iter()
        .position(|step| step["run"].as_str() == Some("cargo xtask verify --group rust-static"));
    assert!(
        install
            .zip(verify)
            .is_some_and(|(install, verify)| install < verify)
    );
    assert!(
        crate::verification::Group::RustStatic
            .checks()
            .any(|check| check.id == "sql-style")
    );
}

#[test]
fn changed_runner_command_is_rejected() {
    let expected = generated();
    let changed = expected.replace(
        "cargo xtask verify --group rust-tests",
        "cargo fmt --all --check",
    );
    assert_ne!(changed, expected);
    assert!(check_document(&changed, &expected).is_err());
}

#[test]
fn commented_runner_command_is_rejected() {
    let expected = generated();
    let changed = expected.replace(
        "        run: cargo xtask verify --group rust-tests",
        "        # run: cargo xtask verify --group rust-tests",
    );
    assert_ne!(changed, expected);
    assert!(check_document(&changed, &expected).is_err());
}

#[test]
fn conditional_or_tolerated_failures_are_rejected() {
    let expected = generated();
    for extra in ["        if: false", "        continue-on-error: true"] {
        let changed = expected.replace(
            "      - name: Run authoritative Rust verification",
            &format!("      - name: Run authoritative Rust verification\n{extra}"),
        );
        assert_ne!(changed, expected);
        assert!(check_document(&changed, &expected).is_err());
    }
}

#[test]
fn missing_group_and_modified_database_service_are_rejected() {
    let expected = generated();
    for changed in [
        expected.replace("        run: cargo xtask verify --group rust-tests\n", ""),
        expected.replace("image: postgres:18.6-alpine3.23", "image: postgres:17"),
    ] {
        assert_ne!(changed, expected);
        assert!(check_document(&changed, &expected).is_err());
    }
}

#[test]
fn verification_jobs_are_independent_and_migrations_use_the_pinned_cli() {
    let expected = generated();
    let architecture = expected
        .split_once("\n  architecture:\n")
        .unwrap()
        .1
        .split_once("\n  openapi:\n")
        .unwrap()
        .0;
    let auxiliary_setup = architecture
        .find("Install Node.js for the checksummed scanner")
        .unwrap();
    for command in ["cargo xtask repository", "cargo xtask architecture"] {
        assert!(
            architecture.find(command).unwrap() < auxiliary_setup,
            "{command} must run before the scanner's Node setup"
        );
    }
    let jobs = [
        ("architecture", "openapi"),
        ("openapi", "supply-chain"),
        ("supply-chain", "rust-static"),
        ("rust-static", "rust-tests"),
        ("rust-tests", "shard-build"),
        ("coverage", "rust-isolation"),
        ("rust-isolation", "rust"),
    ];
    for (job, next) in jobs {
        let section = expected
            .split_once(&format!("  {job}:\n"))
            .unwrap_or_else(|| panic!("missing {job} job"))
            .1
            .split_once(&format!("\n  {next}:\n"))
            .unwrap_or_else(|| panic!("missing {next} job"))
            .0;
        assert!(
            !section
                .lines()
                .any(|line| line.trim().starts_with("needs:")),
            "{job} must execute independently of another job's setup"
        );
    }
    let compose = expected.split_once("\n  local-compose:\n").unwrap().1;
    assert!(
        !compose
            .lines()
            .any(|line| line.trim().starts_with("needs:"))
    );
    let rust = expected
        .split_once("\n  rust-static:\n")
        .unwrap()
        .1
        .split_once("\n  local-compose:\n")
        .unwrap()
        .0;
    assert!(rust.contains("run: sqlx migrate run --source migrations"));
    assert!(!rust.contains("psql "));
}

#[test]
fn missing_repeated_and_unknown_placeholders_are_rejected() {
    let original = template();
    for changed in [
        original.replace("@verify:rust-tests@", "cargo fmt --all --check"),
        format!("{original}\n@verify:rust-tests@\n"),
        format!("{original}\n@tool:unknown@\n"),
    ] {
        assert!(render(&changed, &workflow()).is_err());
    }
}

#[test]
fn evidence_publication_cannot_be_removed_or_tolerate_missing_reports() {
    let expected = generated();
    for changed in [
        expected.replace(
            "        if: always() && steps.verify.outcome != 'skipped'\n",
            "",
        ),
        expected.replace(
            "          if-no-files-found: error",
            "          if-no-files-found: ignore",
        ),
    ] {
        assert_ne!(changed, expected);
        assert!(check_document(&changed, &expected).is_err());
    }
}

#[test]
fn diagnostics_do_not_echo_workflow_content() {
    let expected = generated();
    let error = check_document("private-content-that-must-not-be-repeated", &expected)
        .expect_err("different workflow rejected");
    assert!(!error.contains("private-content"));
    assert!(error.contains(".github/workflows/ci.yml:1"));
    assert!(error.contains("verify --write-ci"));
}

struct Fixture(std::path::PathBuf);

impl Fixture {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "fleetiq-ci-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).expect("create unique owned fixture directory");
        fs::create_dir(root.join(".github")).unwrap();
        fs::create_dir(root.join(".github/workflows")).unwrap();
        fs::write(root.join(TEMPLATE), template()).unwrap();
        fs::write(root.join(super::WORKFLOW), generated()).unwrap();
        Self(root)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // Cleanup names are confined to the newly created fixture; no recursive
        // removal follows redirects introduced by an adversarial fixture.
        for relative in [super::WORKFLOW, TEMPLATE, ".github/workflows", ".github"] {
            let candidate = self.0.join(relative);
            drop(fs::remove_file(&candidate).or_else(|_| fs::remove_dir(&candidate)));
        }
        drop(fs::remove_dir(&self.0));
    }
}

#[test]
fn missing_non_file_and_invalid_utf8_inputs_fail_closed() {
    let missing = Fixture::new();
    fs::remove_file(missing.0.join(TEMPLATE)).unwrap();
    assert!(check(&missing.0).is_err());

    let non_file = Fixture::new();
    fs::remove_file(non_file.0.join(super::WORKFLOW)).unwrap();
    fs::create_dir(non_file.0.join(super::WORKFLOW)).unwrap();
    assert!(check(&non_file.0).is_err());

    let invalid_utf8 = Fixture::new();
    fs::write(invalid_utf8.0.join(TEMPLATE), [0xff, 0xfe]).unwrap();
    let error = check(&invalid_utf8.0).expect_err("invalid UTF-8 cannot be read as policy");
    assert!(error.contains("UTF-8"));
    assert!(!error.contains(invalid_utf8.0.to_str().unwrap()));
}

#[test]
fn explicit_regeneration_writes_only_the_canonical_workflow() {
    let fixture = Fixture::new();
    let original_template = fs::read(fixture.0.join(TEMPLATE)).unwrap();
    let changed = generated().replace("contents: read", "contents: write");
    fs::write(fixture.0.join(super::WORKFLOW), changed).unwrap();
    assert!(check(&fixture.0).is_err());
    super::write(&fixture.0).unwrap();
    check(&fixture.0).unwrap();
    assert_eq!(
        fs::read(fixture.0.join(TEMPLATE)).unwrap(),
        original_template
    );
    super::write(&fixture.0).unwrap();
    check(&fixture.0).unwrap();
}

#[cfg(unix)]
#[test]
fn policy_file_symlinks_are_rejected_without_reading_or_overwriting_targets() {
    let fixture = Fixture::new();
    let target = fixture.0.join(TEMPLATE);
    let original = fs::read(&target).unwrap();
    fs::remove_file(fixture.0.join(super::WORKFLOW)).unwrap();
    std::os::unix::fs::symlink(&target, fixture.0.join(super::WORKFLOW)).unwrap();
    assert!(check(&fixture.0).is_err());
    assert!(super::write(&fixture.0).is_err());
    assert_eq!(fs::read(target).unwrap(), original);
}

#[test]
fn linux_sensor_coverage_cannot_be_disabled_or_replaced() {
    let expected = generated();
    assert!(!expected.contains("harness-windows"));
    let changed = expected.replace("runs-on: ubuntu-26.04", "runs-on: windows-2025");
    assert_ne!(changed, expected);
    assert!(check_document(&changed, &expected).is_err());
}

#[cfg(unix)]
#[test]
fn redirected_policy_parent_cannot_be_read_or_regenerated() {
    let fixture = Fixture::new();
    let outside = Fixture::new();
    check(&fixture.0).expect("ordinary policy files are accepted");
    let template_before = fs::read(outside.0.join(TEMPLATE)).unwrap();
    let workflow_before = fs::read(outside.0.join(super::WORKFLOW)).unwrap();

    for relative in [super::WORKFLOW, TEMPLATE] {
        fs::remove_file(fixture.0.join(relative)).unwrap();
    }
    fs::remove_dir(fixture.0.join(".github").join("workflows")).unwrap();
    fs::remove_dir(fixture.0.join(".github")).unwrap();
    let link = fixture.0.join(".github");
    let target = outside.0.join(".github");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    // Remove only this owned redirect before either fixture's cleanup runs.
    let _redirect = PolicyParentLink(link);
    let error = check(&fixture.0).expect_err("redirected policy fails closed");
    assert!(error.contains("symlink or junction"));
    assert!(super::write(&fixture.0).is_err());
    assert_eq!(fs::read(outside.0.join(TEMPLATE)).unwrap(), template_before);
    assert_eq!(
        fs::read(outside.0.join(super::WORKFLOW)).unwrap(),
        workflow_before
    );
}

#[cfg(unix)]
struct PolicyParentLink(std::path::PathBuf);

#[cfg(unix)]
impl Drop for PolicyParentLink {
    fn drop(&mut self) {
        #[cfg(unix)]
        fs::remove_file(&self.0).expect("remove only the owned policy symlink");
    }
}

// A synthetic major-version update is used only in owned filesystem fixtures.
fn action_candidate(document: &str) -> String {
    let previous = document
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("uses: actions/setup-node@"))
        .expect("setup-node fixture tag");
    let next_major = previous
        .strip_prefix('v')
        .expect("major-version tag")
        .parse::<u32>()
        .expect("numeric major version")
        + 1;
    document.replace(
        &format!("uses: actions/setup-node@{previous}"),
        &format!("uses: actions/setup-node@v{next_major}"),
    )
}

#[test]
fn major_tag_only_update_passes_without_template_edit_or_regeneration() {
    let fixture = Fixture::new();
    let path = fixture.0.join(super::WORKFLOW);
    let original_template = fs::read(fixture.0.join(TEMPLATE)).unwrap();
    let candidate = action_candidate(&generated());
    fs::write(&path, &candidate).unwrap();

    check(&fixture.0).expect("workflow-only major-version update is supported");
    assert_eq!(
        fs::read(fixture.0.join(TEMPLATE)).unwrap(),
        original_template
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), candidate);
    super::write(&fixture.0).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), candidate);
}

#[test]
fn dependency_update_cannot_hide_changed_permissions_commands_or_setup() {
    let fixture = Fixture::new();
    let candidate = action_candidate(&generated());
    for changed in [
        candidate.replace("contents: read", "contents: write"),
        candidate.replace("persist-credentials: false", "persist-credentials: true"),
        candidate.replace(
            "cache-dependency-path: pnpm-lock.yaml",
            "cache-dependency-path: other.lock",
        ),
        candidate.replace(
            "package-manager-cache: false",
            "package-manager-cache: true",
        ),
        candidate.replace("node-version: '24'", "node-version: '25'"),
        candidate.replace("cargo xtask verify --group rust-tests", "cargo --version"),
        candidate.replace(
            "      - name: Run authoritative Rust verification",
            "      - name: Run authoritative Rust verification\n        continue-on-error: true",
        ),
    ] {
        assert_ne!(changed, candidate);
        fs::write(fixture.0.join(super::WORKFLOW), changed).unwrap();
        assert!(check(&fixture.0).is_err());
    }
}

#[test]
fn malformed_inconsistent_and_substituted_actions_fail_without_repair() {
    let fixture = Fixture::new();
    let original = generated();
    let prefix = "uses: actions/setup-node@";
    let tag = original
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(prefix))
        .unwrap();
    let full_reference = format!("{prefix}{tag}");
    let next_tag = action_candidate(&original)
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(prefix))
        .unwrap()
        .to_owned();
    for invalid in [
        "",
        "7",
        "v",
        "v0",
        "v07",
        "v7.1.0",
        "v7 # release",
        "v7-branch",
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    ] {
        let changed = original.replace(&full_reference, &format!("{prefix}{invalid}"));
        assert_ne!(changed, original);
        let path = fixture.0.join(super::WORKFLOW);
        fs::write(&path, &changed).unwrap();
        assert!(check(&fixture.0).is_err());
        assert!(super::write(&fixture.0).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), changed);
    }
    for changed in [
        original.replacen(&full_reference, &format!("{prefix}{next_tag}"), 1),
        original.replace(
            &full_reference,
            &format!("{full_reference}\n        if: false"),
        ),
        original.replace(&full_reference, &format!("# {full_reference}")),
        original.replace(
            &full_reference,
            &format!("uses: unapproved/setup-node@{tag}"),
        ),
    ] {
        assert_ne!(changed, original);
        let path = fixture.0.join(super::WORKFLOW);
        fs::write(&path, &changed).unwrap();
        assert!(check(&fixture.0).is_err());
        // Structural injection with otherwise valid refs is repairable explicitly;
        // invalid or inconsistent refs must never be silently reset.
        if !changed.contains("        if: false") && !changed.contains("# uses:") {
            assert!(super::write(&fixture.0).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), changed);
        }
    }
}

#[test]
fn action_slots_and_crlf_workflow_use_the_same_policy() {
    let fixture = Fixture::new();
    fs::write(
        fixture.0.join(super::WORKFLOW),
        generated().replace('\n', "\r\n"),
    )
    .unwrap();
    check(&fixture.0).unwrap();
    for changed in [
        template().replace("@action:setup-node@", "@action:unknown@"),
        template().replace("@action:setup-node@", "unowned-pin"),
    ] {
        fs::write(fixture.0.join(TEMPLATE), changed).unwrap();
        assert!(check(&fixture.0).is_err());
    }
}

#[test]
fn rust_and_supply_chain_tools_do_not_require_node_and_database_env_is_local() {
    use crate::verification::catalogue::{CHECKS, Group, Tool};

    for check in CHECKS.iter().filter(|check| {
        matches!(
            check.group,
            Group::RustStatic | Group::RustTests | Group::RustIsolation | Group::SupplyChain
        )
    }) {
        assert!(!check.tools.contains(&Tool::Node));
        assert!(!check.tools.contains(&Tool::Pnpm));
    }
    let workflow = generated();
    assert_eq!(workflow.matches("DATABASE_URL:").count(), 1);
    assert!(
        !workflow
            .split("jobs:")
            .next()
            .unwrap()
            .contains("DATABASE_URL")
    );
    for job in ["rust-static", "supply-chain"] {
        let marker = format!("  {job}:\n");
        let section = workflow.split(&marker).nth(1).unwrap();
        let body = section.split("\n  local-compose:").next().unwrap();
        assert!(!body.contains("uses: actions/setup-node@"));
        assert!(!body.contains("uses: pnpm/action-setup@"));
    }
}

#[test]
fn shell_literal_action_text_is_opaque_to_dependency_ref_collection() {
    let fixture = Fixture::new();
    let marker = "      - name: Install Node.js for the checksummed scanner installer";
    // The full template comparison owns this block. Its payload is shell data,
    // not another step, even though it contains YAML-looking action text.
    let block = "      - name: Shell literal fixture\n        run: |\n          cat <<'FIXTURE'\n          uses: unapproved/fixture@not-an-action-ref\n          FIXTURE\n\n";
    let with_block = |document: String| {
        assert!(document.contains(marker));
        document.replace(marker, &format!("{block}{marker}"))
    };
    fs::write(fixture.0.join(TEMPLATE), with_block(template())).unwrap();
    let candidate = action_candidate(&with_block(generated()));
    fs::write(fixture.0.join(super::WORKFLOW), &candidate).unwrap();
    check(&fixture.0).expect("opaque shell text does not supply action dependency refs");
    super::write(&fixture.0).unwrap();
    assert_eq!(
        fs::read_to_string(fixture.0.join(super::WORKFLOW)).unwrap(),
        candidate
    );
}

#[test]
fn performance_actions_remain_workflow_owned_major_dependencies() {
    for repository in [
        "Swatinem/rust-cache",
        "taiki-e/install-action",
        "actions/download-artifact",
    ] {
        let fixture = Fixture::new();
        let original = generated();
        let prefix = format!("uses: {repository}@");
        let tag = original
            .lines()
            .find_map(|line| line.trim_start().strip_prefix(&prefix))
            .unwrap();
        let major = tag.strip_prefix('v').unwrap().parse::<u32>().unwrap() + 1;
        let changed = original.replace(&format!("{prefix}{tag}"), &format!("{prefix}v{major}"));
        fs::write(fixture.0.join(super::WORKFLOW), &changed).unwrap();
        check(&fixture.0).expect("action-only updates preserve reviewed structure");
        super::write(&fixture.0).unwrap();
        assert_eq!(
            fs::read_to_string(fixture.0.join(super::WORKFLOW)).unwrap(),
            changed
        );
    }
}
#[test]
fn caching_and_nextest_cannot_bypass_checks_or_change_reviewed_setup() {
    let fixture = Fixture::new();
    let original = generated();
    for changed in [
        original.replace("checksum: true","checksum: false"),
        original.replace("fallback: none","fallback: cargo-install"),
        original.replace("cargo-nextest@0.9.145","cargo-nextest@0.9.144"),
        original.replace("cache-bin: false","cache-bin: true"),
        original.replace("cache-targets: false","cache-targets: true"),
        original.replace("prefix-key: fleetiq-rust-v2","shared-key: shared"),
        original.replace("target/debug/deps","target/verification"),
        original.replace("cache-workspace-crates: false","cache-workspace-crates: true"),
        original.replace("cache-on-failure: false","cache-on-failure: true"),
        original.replace("github.event_name == 'push' && github.ref == 'refs/heads/main'","true"),
        original.replace("'**/Cargo.lock', '.config/nextest.toml'","'Cargo.toml'"),
        original.replace("'**/Cargo.toml'", "'Cargo.toml'"),
        original.replace("'**/.cargo/config.toml'", "'unknown'"),
        original.replace("save-if: ${{ github.event_name == 'push' && github.ref == 'refs/heads/main' }}","save-if: ${{ github.event_name == 'pull_request' }}"),
        original.replace("env-vars: RUSTFLAGS RUSTDOCFLAGS CARGO_BUILD_TARGET","env-vars: IGNORED"),
        original.replace("        id: verify\n        run: cargo xtask verify --group rust-tests","        id: verify\n        if: steps.rust-cache.outputs.cache-hit != 'true'\n        run: cargo xtask verify --group rust-tests"),
    ] {
        assert_ne!(changed,original);
        fs::write(fixture.0.join(super::WORKFLOW),changed).unwrap();
        assert!(check(&fixture.0).is_err(),"setup weakening must fail");
    }
}

#[test]
fn rust_evidence_retains_measured_ingestion_reports() {
    let fixture = Fixture::new();
    let original = generated();
    for changed in [
        original.replace("            target/ingestion-measurements/*.json\n", ""),
        original.replace(
            "target/ingestion-measurements/*.json",
            "target/missing-measurements/*.json",
        ),
    ] {
        assert_ne!(changed, original);
        fs::write(fixture.0.join(super::WORKFLOW), changed).unwrap();
        assert!(
            check(&fixture.0).is_err(),
            "measurement evidence retention must remain reviewed"
        );
    }
}

#[test]
fn rust_evidence_retains_alert_selection_measurements() {
    let fixture = Fixture::new();
    let original = generated();
    let artifact = "            target/alert-selection-measurements/*.json\n";
    assert!(
        original.contains(artifact),
        "Retain alert selection measurements"
    );
    fs::write(
        fixture.0.join(super::WORKFLOW),
        original.replace(artifact, ""),
    )
    .unwrap();
    assert!(check(&fixture.0).is_err());
}

#[test]
fn release_wasm_worker_checks_are_required_and_independent_of_postgres() {
    use crate::verification::catalogue::{Group, Prerequisite, Tool};

    let workflow = generated();
    let yaml = yaml_rust2::YamlLoader::load_from_str(&workflow).unwrap();
    let jobs = &yaml[0]["jobs"];
    let job = &jobs["wasm-release-workers"];
    assert_eq!(
        job["if"].as_str(),
        Some("github.event_name == 'pull_request'")
    );
    assert_eq!(job["runs-on"].as_str(), Some("ubuntu-26.04"));
    assert!(job["needs"].is_badvalue());
    assert!(job["services"].is_badvalue());
    assert!(job["env"].is_badvalue());
    assert!(job["steps"].as_vec().unwrap().iter().any(|step| {
        step["run"].as_str() == Some("cargo xtask verify --group wasm-release-workers")
    }));

    let mut checks = Group::parse("wasm-release-workers")
        .expect("catalogue group for the release Linux workers")
        .checks();
    let check = checks.next().expect("release Linux worker check");
    assert!(checks.next().is_none());
    assert_eq!(
        check.command,
        "cargo test --release --locked --package fleetiq-protocol-wasm --test process_output"
    );
    assert_eq!(check.prerequisites, &[Prerequisite::LinuxWorkers]);
    assert_eq!(check.tools, &[Tool::Rust]);

    assert!(
        jobs["rust"]["needs"]
            .as_vec()
            .unwrap()
            .iter()
            .any(|shard| { shard.as_str() == Some("wasm-release-workers") })
    );
    assert!(
        jobs["rust"]["steps"][0]["if"]
            .as_str()
            .unwrap()
            .contains("needs.wasm-release-workers.result != 'success'")
    );
}

#[test]
fn rust_rollup_waits_for_each_shard_and_rejects_non_success() {
    let candidate = generated();
    let yaml = yaml_rust2::YamlLoader::load_from_str(&candidate).unwrap();
    let jobs = &yaml[0]["jobs"];
    let shards = ["rust-static", "rust-tests", "rust-isolation"];
    let rollup = &jobs["rust"];
    let dependencies: Vec<_> = rollup["needs"]
        .as_vec()
        .unwrap()
        .iter()
        .map(|name| name.as_str().unwrap())
        .collect();
    assert_eq!(
        dependencies,
        [shards[0], shards[1], shards[2], "wasm-release-workers"]
    );
    assert_eq!(rollup["name"].as_str(), Some("Rust quality gate"));
    assert_eq!(
        rollup["if"].as_str(),
        Some("${{ always() && github.event_name == 'pull_request' }}")
    );
    let reject = &rollup["steps"][0];
    assert_eq!(reject["run"].as_str(), Some("exit 1"));
    for shard in shards {
        let job = &jobs[shard];
        assert!(job["needs"].is_badvalue());
        assert_eq!(
            job["services"]["postgres"]["image"].as_str(),
            Some("postgres:18.6-alpine3.23")
        );
        let steps = job["steps"].as_vec().unwrap();
        let verification = format!("cargo xtask verify --group {shard}");
        assert!(
            steps
                .iter()
                .any(|step| step["run"].as_str() == Some(verification.as_str()))
        );
        assert!(
            steps
                .iter()
                .any(|step| step["run"].as_str() == Some("sqlx migrate run --source migrations"))
        );
        assert!(
            reject["if"]
                .as_str()
                .unwrap()
                .contains(&format!("needs.{shard}.result != 'success'"))
        );
        let altered = candidate.replace(&format!("needs.{shard}.result != 'success'"), "false");
        assert_ne!(altered, candidate);
        assert!(check_document(&altered, &candidate).is_err());
    }
}

#[test]
fn readable_run_titles_are_separate_from_tested_checkout_identity() {
    let expected = generated();
    let yaml = yaml_rust2::YamlLoader::load_from_str(&expected).unwrap();
    let workflow = &yaml[0];
    let title = workflow["run-name"].as_str().unwrap();
    for expression in [
        "format('PR #{0} · {1}', github.event.pull_request.number, github.event.pull_request.title)",
        "format('Warm main Rust cache · run #{0}', github.run_number)",
        "format('Manual pilot · {0}', inputs.pilot)",
    ] {
        assert!(title.contains(expression), "{title}");
    }
    assert!(!title.contains("sha"));
    assert!(!expected.contains("github.event.head_commit.message"));
    for field in ["github.event.pull_request.title", "github.run_number"] {
        assert_eq!(expected.matches(field).count(), 1);
    }
    let checkout = &workflow["jobs"]["rust-tests"]["steps"][0];
    assert!(
        checkout["uses"]
            .as_str()
            .unwrap()
            .starts_with("actions/checkout@")
    );
    assert!(checkout["with"]["ref"].is_badvalue());
    assert_eq!(
        checkout["name"].as_str().unwrap(),
        "${{ github.event_name == 'pull_request' && format('FleetIQ PR {0} from {1} to {2} at {3}', github.event.pull_request.number, github.event.pull_request.head.sha, github.event.pull_request.base.ref, github.sha) || 'Check out source' }}"
    );
}

#[test]
fn reduced_debug_info_is_scoped_to_application_verification() {
    let workflow = generated();
    let yaml = yaml_rust2::YamlLoader::load_from_str(&workflow).unwrap();
    let jobs = &yaml[0]["jobs"];
    for name in ["rust-tests", "rust-isolation"] {
        let steps = jobs[name]["steps"].as_vec().unwrap();
        let verify = steps
            .iter()
            .find(|step| step["id"].as_str() == Some("verify"))
            .unwrap();
        let env = &verify["env"];
        assert_eq!(
            env["CARGO_PROFILE_TEST_DEBUG"].as_str(),
            Some("line-tables-only"),
            "{name}"
        );
        if name == "rust-isolation" {
            assert_eq!(
                env["CARGO_PROFILE_DEV_DEBUG"].as_str(),
                Some("line-tables-only")
            );
        }
    }
    // No overrides for assertions, overflow checks, installers or other jobs.
    let (before, pilot) = workflow.split_once("\n  isolation-shard-build:").unwrap();
    let (pilot, after) = pilot.split_once("\n  coverage:").unwrap();
    assert_eq!(
        format!("{before}{after}").matches("CARGO_PROFILE_").count(),
        5
    );
    assert_eq!(pilot.matches("CARGO_PROFILE_").count(), 6);
    for name in [
        "isolation-shard-build",
        "isolation-shard-1",
        "isolation-shard-2",
        "isolation-shard-baseline",
        "isolation-shard-verify",
    ] {
        let steps = jobs[name]["steps"].as_vec().unwrap();
        let scoped: Vec<_> = steps
            .iter()
            .filter(|step| !step["env"]["CARGO_PROFILE_TEST_DEBUG"].is_badvalue())
            .collect();
        assert_eq!(scoped.len(), 1);
        assert!(
            scoped[0]["run"]
                .as_str()
                .unwrap()
                .contains("cargo xtask app-isolation shards ")
        );
        for key in ["CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"] {
            assert_eq!(scoped[0]["env"][key].as_str(), Some("line-tables-only"));
        }
    }
    for name in [
        "shard-build",
        "shard-1",
        "shard-2",
        "shard-baseline",
        "shard-verify",
    ] {
        let steps = jobs[name]["steps"].as_vec().unwrap();
        let scoped: Vec<_> = steps
            .iter()
            .filter(|step| !step["env"]["CARGO_PROFILE_TEST_DEBUG"].is_badvalue())
            .collect();
        assert_eq!(scoped.len(), 1);
        assert!(
            scoped[0]["run"]
                .as_str()
                .unwrap()
                .contains("python3 scripts/application-shards.py ")
        );
        assert_eq!(
            scoped[0]["env"]["CARGO_PROFILE_TEST_DEBUG"].as_str(),
            Some("line-tables-only")
        );
    }
}

#[test]
fn application_shards_only_qualify_against_the_complete_manual_run() {
    let yaml = yaml_rust2::YamlLoader::load_from_str(&generated()).unwrap();
    let jobs = &yaml[0]["jobs"];
    let manual = "github.event_name == 'workflow_dispatch' && inputs.pilot == 'application-shards'";
    let dependencies = [
        "rust-tests",
        "shard-build",
        "shard-1",
        "shard-2",
        "shard-baseline",
    ];
    for name in &dependencies[1..] {
        let job = &jobs[*name];
        assert_eq!(job["if"].as_str(), Some(manual));
        assert_eq!(job["services"], jobs["rust-tests"]["services"]);
        assert_eq!(job["runs-on"], jobs["rust-tests"]["runs-on"]);
        let steps = job["steps"].as_vec().unwrap();
        assert!(
            steps
                .iter()
                .any(|step| step["run"].as_str() == Some("sqlx migrate run --source migrations"))
        );
        assert!(
            steps
                .iter()
                .all(|step| step["if"].is_badvalue() && step["continue-on-error"].is_badvalue())
        );
        if *name == "shard-build" {
            assert!(job["needs"].is_badvalue());
        } else {
            assert_eq!(job["needs"].as_str(), Some("shard-build"));
            assert_eq!(
                job["outputs"]["result_sha256"].as_str(),
                Some("${{ steps.run.outputs.result_sha256 }}")
            );
        }
    }
    let verify = &jobs["shard-verify"];
    assert_eq!(
        verify["if"].as_str(),
        Some(format!("always() && {manual}").as_str())
    );
    assert_eq!(
        verify["needs"]
            .as_vec()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap())
            .collect::<Vec<_>>(),
        dependencies
    );
    let step = verify["steps"].as_vec().unwrap().last().unwrap();
    assert_eq!(
        step["env"]["NEEDS_JSON"].as_str(),
        Some("${{ toJSON(needs) }}")
    );
    for id in ["1", "2", "baseline"] {
        let key = format!("RESULT_{}_SHA256", id.to_uppercase());
        let output = format!("${{{{ needs.shard-{id}.outputs.result_sha256 }}}}");
        assert_eq!(step["env"][key.as_str()].as_str(), Some(output.as_str()));
    }
}

#[test]
fn isolated_shards_require_the_clean_control_and_independent_migrated_workers() {
    let yaml = yaml_rust2::YamlLoader::load_from_str(&generated()).unwrap();
    let jobs = &yaml[0]["jobs"];
    let manual = "github.event_name == 'workflow_dispatch' && inputs.pilot == 'isolation-shards'";
    let control = &jobs["rust-isolation"];
    assert_eq!(
        control["if"].as_str(),
        Some(format!("github.event_name == 'pull_request' || ({manual})").as_str())
    );
    let dependencies = [
        "rust-isolation",
        "isolation-shard-build",
        "isolation-shard-1",
        "isolation-shard-2",
        "isolation-shard-baseline",
    ];
    for name in &dependencies[1..] {
        let job = &jobs[*name];
        assert_eq!(job["if"].as_str(), Some(manual));
        assert_eq!(job["services"], control["services"]);
        assert_eq!(job["runs-on"], control["runs-on"]);
        let steps = job["steps"].as_vec().unwrap();
        assert!(
            steps
                .iter()
                .all(|s| s["if"].is_badvalue() && s["continue-on-error"].is_badvalue())
        );
        let migration = steps
            .iter()
            .position(|s| s["run"].as_str() == Some("sqlx migrate run --source migrations"))
            .unwrap();
        let action = if *name == "isolation-shard-build" {
            assert!(job["needs"].is_badvalue());
            "build pilot"
        } else {
            assert_eq!(job["needs"].as_str(), Some("isolation-shard-build"));
            assert_eq!(
                job["outputs"]["result_sha256"].as_str(),
                Some("${{ steps.run.outputs.result_sha256 }}")
            );
            r#"run pilot "${GITHUB_JOB#isolation-shard-}" evidence"#
        };
        let command = format!("cargo xtask app-isolation shards {action}");
        assert!(
            steps[migration + 1..]
                .iter()
                .any(|s| s["run"].as_str() == Some(command.as_str()))
        );
    }
    let verify = &jobs["isolation-shard-verify"];
    assert_eq!(
        verify["if"].as_str(),
        Some(format!("always() && {manual}").as_str())
    );
    assert_eq!(
        verify["needs"]
            .as_vec()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect::<Vec<_>>(),
        dependencies
    );
    let step = verify["steps"].as_vec().unwrap().last().unwrap();
    assert!(
        step["run"]
            .as_str()
            .unwrap()
            .contains("cargo xtask app-isolation shards verify pilot")
    );
    assert_eq!(
        step["env"]["NEEDS_JSON"].as_str(),
        Some("${{ toJSON(needs) }}")
    );
    for id in ["1", "2", "baseline"] {
        let key = format!("RESULT_{}_SHA256", id.to_uppercase());
        let output = format!("${{{{ needs.isolation-shard-{id}.outputs.result_sha256 }}}}");
        assert_eq!(step["env"][key.as_str()].as_str(), Some(output.as_str()));
    }
}
