use super::*;
use serde_json::{Value, json};

fn at(second: u8) -> String {
    format!("2026-12-18T05:10:{second:02}Z")
}

fn interval(name: &str, start: u8, end: u8) -> Value {
    json!({"name":name, "started_at":at(start), "completed_at":at(end),
           "status":"completed", "conclusion":"success"})
}

fn recording() -> (Value, Value) {
    let run = json!({"id":1, "run_attempt":1, "status":"completed", "conclusion":"success",
        "event":"pull_request", "created_at":at(0), "head_sha":"a".repeat(40),
        "display_title":format!("FleetIQ PR 1 from {} to main at {}", "a".repeat(40),"b".repeat(40))});
    let job = |id, name, start, end| {
        let mut job = interval(name, start, end);
        job["id"] = json!(id);
        job["run_id"] = json!(1);
        job["run_attempt"] = json!(1);
        job["steps"] = json!([
            interval("Check out source", 3, 4),
            interval("Restore reviewed Rust dependency cache", 4, 6),
            interval("Run authoritative Rust verification", 8, 24),
            interval("Post Restore reviewed Rust dependency cache", 26, 28),
        ]);
        job
    };
    (
        run,
        json!({"total_count":4,"jobs":[
        job(1,"Rust application tests",3,29),job(2,"Rust static checks",3,29),
        job(3,"Other",5,30),{"name":"Skipped","id":4,"run_id":1,"run_attempt":1,
        "conclusion":"skipped","status":"completed"}]}),
    )
}

fn recorded(run: &Value, page: &Value, cache: &str) -> Result<Value, String> {
    let log = format!(
        "{} {cache}\n{} Finished `debug` profile [debug] target(s) in 4s\n{} \x1b[32mFinished\x1b[0m `test` profile [debug] target(s) in 2m 3s\n{} Summary [ 4.12s] 12 tests run: 12 passed, 7 skipped\n{} No cache found.",
        at(5),
        at(7),
        at(12),
        at(18),
        at(22)
    );
    report(&[Attempt { id: 1, number: 1 }], |path| match path {
        "runs/1/attempts/1" => Ok(run.to_string()),
        "runs/1/attempts/1/jobs?per_page=100" => Ok(page.to_string()),
        "jobs/1/logs" | "jobs/2/logs" => Ok(log.clone()),
        _ => Err(Reason::Metadata),
    })
    .map_err(|error| error.to_string())
}

#[test]
fn separates_concurrent_runner_cost_from_elapsed_time_and_scopes_logs_to_steps() {
    let (run, page) = recording();
    let report = recorded(&run, &page, "No cache found.").expect("valid attempt");
    let run = &report["runs"][0];
    assert_eq!(run["runnerSeconds"], 77);
    assert_eq!(run["elapsedSeconds"], 30);
    assert_eq!(run["headSha"], "a".repeat(40));
    assert_eq!(run["testedSha"], "b".repeat(40));
    let job = &run["measured"][0];
    assert_eq!(job["queueSeconds"], 3);
    assert_eq!(job["restoreSeconds"], 2);
    assert_eq!(job["verificationSeconds"], 16);
    assert_eq!(job["postSeconds"], 2);
    assert_eq!(job["result"], "miss");
    assert_eq!(
        job["cargoProfiles"],
        json!([{"profile":"test","seconds":123.0}])
    );
    assert_eq!(
        job["nextest"],
        json!({"seconds":4.12,"tests":12,"passed":12,"skipped":7})
    );
}

#[test]
fn agrees_with_publication_on_checkout_evidence() {
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../../../scripts/tests/ci-checkout.json"
    ))
    .expect("shared checkout examples");
    for case in fixtures["cases"].as_array().expect("cases") {
        let (mut run, mut page) = recording();
        run.as_object_mut()
            .expect("run")
            .extend(fixtures["run"].as_object().expect("run fields").clone());
        run["display_title"] = case["title"].clone();
        let jobs = page["jobs"].as_array_mut().expect("jobs");
        let template = jobs.remove(0);
        for changes in case["jobs"].as_array().expect("checkout jobs") {
            let mut job = template.clone();
            for fields in [&fixtures["job"], changes] {
                job.as_object_mut()
                    .expect("job")
                    .extend(fields.as_object().expect("job fields").clone());
            }
            job["steps"].as_array_mut().expect("steps").extend(
                template["steps"]
                    .as_array()
                    .expect("timed steps")
                    .iter()
                    .skip(1)
                    .cloned(),
            );
            jobs.push(job);
        }
        page["total_count"] = json!(jobs.len());
        let result = recorded(&run, &page, "No cache found.");
        if case["testedSha"].is_null() {
            assert_eq!(
                result,
                Err("1/1 (Rust application tests): Missing tested SHA".into()),
                "{}",
                case["label"]
            );
        } else {
            assert_eq!(
                result.expect("valid checkout")["runs"][0]["testedSha"],
                case["testedSha"],
                "{}",
                case["label"]
            );
        }
    }
}

#[test]
fn distinguishes_cache_hits_fallback_and_absent_evidence_without_echoing_keys() {
    let (run, page) = recording();
    for (line, result) in [
        (r#"Restored from cache key "x" full match: true."#, "exact"),
        (
            r#"Restored from cache key "x" full match: false."#,
            "fallback",
        ),
        ("", "unknown"),
        (r#"Found cache key "x" full match: true."#, "unknown"),
        (
            r#"Restored from cache key "private-marker" full match: true."#,
            "exact",
        ),
    ] {
        let report = recorded(&run, &page, line).expect("valid attempt");
        assert_eq!(report["runs"][0]["measured"][0]["result"], result);
        assert!(!report.to_string().contains("private-marker"));
    }
}

#[test]
fn rejects_skipped_verification_on_pr_and_producer_hits() {
    for event in ["pull_request", "push"] {
        for line in [
            r#"Restored from cache key "x" full match: true."#,
            r#"Found cache key "x" full match: true."#,
        ] {
            for index in [0, 1] {
                let (mut run, mut page) = recording();
                run["event"] = json!(event);
                page["jobs"][index]["steps"][2]["conclusion"] = json!("skipped");
                let name = if index == 0 {
                    "Rust application tests"
                } else {
                    "Rust static checks"
                };
                assert_eq!(
                    recorded(&run, &page, line),
                    Err(format!("1/1 ({name}): Missing verification"))
                );
            }
        }
    }
}

#[test]
fn uses_push_head_without_reading_checkout_title() {
    let (mut run, page) = recording();
    run["event"] = json!("push");
    let report = recorded(&run, &page, "No cache found.").expect("push");
    let push = &report["runs"][0];
    assert_eq!(push["testedSha"], push["headSha"]);
    assert_eq!(push["testedSha"], "a".repeat(40));
}

#[test]
fn reruns_start_at_attempt_time_and_cannot_reuse_older_jobs() {
    let (mut run, mut page) = recording();
    run["run_attempt"] = json!(2);
    run["run_started_at"] = json!(at(1));
    for job in page["jobs"].as_array_mut().expect("jobs") {
        job["run_attempt"] = json!(2);
    }
    let pairs = [Attempt { id: 1, number: 2 }, Attempt { id: 1, number: 2 }];
    let replay = |run: &Value| {
        report(&pairs, |path| match path {
            "runs/1/attempts/2" => Ok(run.to_string()),
            "runs/1/attempts/2/jobs?per_page=100" => Ok(page.to_string()),
            "jobs/1/logs" | "jobs/2/logs" => Ok(
                "2026-12-18T05:10:24.9876543Z Finished `dev` profile [debug] target(s) in 3.25s"
                    .into(),
            ),
            _ => Err(Reason::Metadata),
        })
    };
    let report = replay(&run).expect("full rerun");
    assert_eq!(report["runnerMinutes"], json!(154.0 / 60.0));
    assert_eq!(report["runs"][0]["elapsedSeconds"], 29);
    assert_eq!(report["runs"][1]["measured"][0]["queueSeconds"], 2);
    assert_eq!(
        report["runs"][0]["measured"][0]["cargoProfiles"],
        json!([{"profile":"dev","seconds":3.25}])
    );
    run["run_started_at"] = json!(at(4));
    assert_eq!(
        replay(&run)
            .expect_err("job starts before attempt")
            .to_string(),
        "1/2 (Rust application tests): Inconsistent run or attempt metadata"
    );
}

#[test]
fn rejects_partial_metadata_and_inconsistent_attempts() {
    let (run, page) = recording();
    let incomplete = "1/1: Require a successful attempt with complete job metadata";
    let inconsistent = "1/1: Inconsistent run or attempt metadata";
    let static_mismatch = "1/1 (Rust static checks): Inconsistent run or attempt metadata";
    for (path, value, expected) in [
        ("/run_attempt", json!(2), inconsistent),
        ("/id", json!(9), inconsistent),
        ("/status", json!("queued"), incomplete),
        ("/head_sha", json!("private-marker"), incomplete),
        (
            "/event",
            json!("private-marker"),
            "1/1: Unsupported workflow event",
        ),
    ] {
        let mut bad = run.clone();
        *bad.pointer_mut(path).expect("run field") = value;
        assert_eq!(recorded(&bad, &page, ""), Err(expected.into()), "{path}");
    }
    for (path, value, expected) in [
        ("/total_count", json!(5), incomplete),
        ("/jobs/1/run_attempt", json!(2), static_mismatch),
        ("/jobs/2/run_id", json!(3), inconsistent),
        ("/jobs/2/completed_at", Value::Null, incomplete),
        ("/jobs/1/id", json!(1), static_mismatch),
        ("/jobs/1/steps/2/started_at", json!(at(25)), static_mismatch),
        (
            "/jobs/0/steps/1/completed_at",
            json!(at(31)),
            "1/1 (Rust application tests): Inconsistent run or attempt metadata",
        ),
        (
            "/jobs/0/steps/1/status",
            json!("in_progress"),
            "1/1 (Rust application tests): Missing cache step",
        ),
    ] {
        let mut bad = page.clone();
        *bad.pointer_mut(path).expect("job field") = value;
        assert_eq!(recorded(&run, &bad, ""), Err(expected.into()), "{path}");
    }
}
