use super::super::isolation::Scratch;
use std::fs;

const EXPECTED: &[&str] = &[
    "StaleARejectedBeforeBCommits",
    "StaleARejectedAfterBCommits",
];
const SUCCESS: &str =
    "Valid Nodes: 2 Unique states: 2\nPASSED: Model checker completed successfully\n";
const SHARD: &str = "nodes_000000_of_000000.pb";
const AST: &str = r#"{"invariants":[
    {"name":"StaleCompletionPreservesState","temporalOperators":["always"]},
    {"name":"StaleARejectedAfterBCommits","temporalOperators":["exists"]},
    {"name":"StaleARejectedBeforeBCommits","temporalOperators":["exists"]}
]}"#;
const AFTER: &str = r#"{"name":"yield","witness":[[false,true,false]]}"#;
const BEFORE: &str = r#"{"name":"yield","witness":[[false,false,true]]}"#;

fn success() -> super::CheckerResult<'static> {
    super::CheckerResult {
        code: Some(0),
        stdout: SUCCESS,
        stderr: "",
    }
}

fn fixture(ast: &str, records: &[&str]) -> Scratch {
    let states = Scratch::create("fizzbee-fixture").unwrap();
    fs::write(states.0.join("spec_ast.json"), ast).unwrap();
    if !records.is_empty() {
        let mut bytes = Vec::new();
        for record in records {
            assert!(record.len() < 128);
            bytes.extend([10, u8::try_from(record.len()).unwrap()]);
            bytes.extend(record.as_bytes());
        }
        fs::write(states.0.join(SHARD), bytes).unwrap();
    }
    states
}

#[test]
fn accepts_both_witnesses_across_yields_in_declaration_order() {
    let states = fixture(AST, &[AFTER, BEFORE]);
    super::verify(success(), &states.0, EXPECTED).unwrap();
}

fn rejected(ast: &str, records: &[&str]) -> String {
    let states = fixture(ast, records);
    super::verify(success(), &states.0, EXPECTED)
        .unwrap_err()
        .to_string()
}

#[test]
fn rejects_missing_duplicate_unexpected_and_wrong_declarations() {
    assert!(
        rejected(
            &AST.replace("StaleCompletionPreservesState", EXPECTED[1]),
            &[AFTER, BEFORE]
        )
        .contains("Duplicate")
    );
    let missing = AST.replace(
        ",\n    {\"name\":\"StaleARejectedBeforeBCommits\",\"temporalOperators\":[\"exists\"]}",
        "",
    );
    assert_eq!(
        rejected(&missing, &[]),
        "Missing witness declaration: StaleARejectedBeforeBCommits."
    );
    assert_eq!(
        rejected(&AST.replace(EXPECTED[0], EXPECTED[1]), &[]),
        "Duplicate witness declaration StaleARejectedAfterBCommits."
    );
    assert_eq!(
        rejected(&AST.replace("always", "exists"), &[]),
        "Unexpected witness declaration: StaleCompletionPreservesState."
    );
    assert!(
        rejected(&AST.replace("\"exists\"", "\"always\",\"exists\""), &[])
            .contains("Invalid temporal operators")
    );
}

#[test]
fn rejects_zero_exit_with_failure_or_without_exhaustive_success() {
    let states = fixture(AST, &[AFTER, BEFORE]);
    let check = |code, stdout: &str, stderr: &str| {
        super::verify(
            super::CheckerResult {
                code,
                stdout,
                stderr,
            },
            &states.0,
            EXPECTED,
        )
        .unwrap_err()
        .to_string()
    };
    assert_eq!(
        check(
            Some(0),
            "FAILED: Expected states never reached\n",
            "Invariant 0: StaleARejectedAfterBCommits\n"
        ),
        "Checker exit 0: FAILED: Expected states never reached, Invariant 0: StaleARejectedAfterBCommits."
    );
    assert_eq!(
        check(Some(0), "", ""),
        "Checker exit 0: missing exhaustive checker success."
    );
    for failure in ["FAILED: invariant", "DEADLOCK", "Invariant 12: failure"] {
        assert!(check(Some(0), SUCCESS, failure).contains(failure));
        assert!(check(Some(0), &format!("{SUCCESS}{failure}"), "").contains(failure));
    }
    assert!(check(Some(1), SUCCESS, "").contains("exit 1"));
    assert!(check(None, SUCCESS, "").contains("signal"));
    assert!(check(Some(0), "", SUCCESS).contains("missing exhaustive"));
}

#[test]
fn rejects_absent_files_and_action_only_witnesses() {
    assert_eq!(
        rejected(AST, &[]),
        "Missing reachability evidence for: StaleARejectedBeforeBCommits, StaleARejectedAfterBCommits."
    );
    assert_eq!(
        rejected(AST, &[BEFORE, &AFTER.replace("yield", "action")]),
        "Missing reachability evidence for: StaleARejectedAfterBCommits."
    );
}

#[test]
fn malformed_evidence_after_all_witnesses_still_fails() {
    for record in [
        r#"{"name":"yield"}"#,
        r#"{"name":"yield","witness":[[true]]}"#,
        r#"{"name":"yield","witness":[[1,true,true]]}"#,
        r#"{"name":"yield","witness":[[false,true,true],[]]}"#,
    ] {
        assert!(rejected(AST, &[BEFORE, AFTER, record]).contains("Invalid witness matrix"));
    }
    for (tail, reason) in [
        (&[18][..], "Unexpected field"),
        (&[10, 128], "record length"),
        (&[10, 128, 128, 128, 128, 16], "record length"),
        (&[10, 0], "Truncated"),
        (&[10, 2, 123], "Truncated"),
        (&[10, 1, 123], "node JSON"),
    ] {
        let states = fixture(AST, &[AFTER, BEFORE]);
        let file = states.0.join(SHARD);
        let mut bytes = fs::read(&file).unwrap();
        bytes.extend_from_slice(tail);
        fs::write(file, bytes).unwrap();
        assert!(
            super::verify(success(), &states.0, EXPECTED)
                .unwrap_err()
                .to_string()
                .contains(reason)
        );
    }
    assert!(
        rejected(
            AST,
            &[
                BEFORE,
                AFTER,
                &BEFORE.replace("\"name\"", "\"unknown\":0,\"name\"")
            ]
        )
        .contains("Unexpected field")
    );
}

#[test]
fn incomplete_shards_and_record_boundary_truncation_fail() {
    let states = fixture(AST, &[AFTER, BEFORE]);
    let check = |stdout: &str| {
        super::verify(
            super::CheckerResult {
                stdout,
                ..success()
            },
            &states.0,
            EXPECTED,
        )
        .unwrap_err()
        .to_string()
    };
    for invalid in [
        SUCCESS.replace("Valid Nodes: 2 Unique states: 2\n", ""),
        SUCCESS.replace("Nodes: 2", "Nodes: 3"),
        SUCCESS.replace("Nodes: 2", "Nodes: xxx"),
        SUCCESS.replace("states: 2", "states: 1"),
        format!("{SUCCESS}Valid Nodes: 2 Unique states: 2\n"),
    ] {
        assert!(check(&invalid).contains("Incomplete"));
    }
    fs::rename(
        states.0.join(SHARD),
        states.0.join("nodes_000000_of_000001.pb"),
    )
    .unwrap();
    assert!(check(SUCCESS).contains("incomplete"));
}

#[cfg(unix)]
#[test]
fn shard_symlinks_are_rejected() {
    let states = fixture(AST, &[AFTER, BEFORE]);
    let file = states.0.join(SHARD);
    fs::rename(&file, states.0.join("other")).unwrap();
    std::os::unix::fs::symlink("other", &file).unwrap();
    assert!(
        super::verify(success(), &states.0, EXPECTED)
            .unwrap_err()
            .to_string()
            .contains("symlink")
    );
}

#[test]
fn rejects_bad_local_archive_before_extraction() {
    let scratch = Scratch::create("fizzbee-archive").unwrap();
    let bad = scratch.0.join("bad.tar.gz");
    fs::write(&bad, b"not the release").unwrap();
    let error = super::install(&scratch.0, Some(&bad))
        .unwrap_err()
        .to_string();
    assert!(error.contains("Archive SHA-256 mismatch"));
}

#[test]
fn rejects_unexpected_fields_in_ast_and_declarations() {
    for ast in [
        AST.replace("\"invariants\"", "\"extra\":false,\"invariants\""),
        AST.replace("\"name\"", "\"extra\":false,\"name\""),
    ] {
        assert!(rejected(&ast, &[AFTER, BEFORE]).contains("Unexpected field"));
    }
}

#[test]
fn rejects_duplicate_fields_before_the_last_value_can_hide_conflicts() {
    for record in [
        r#"{"state":{"x":1,"\u0078":2},"name":"yield","witness":[[false,true,false]]}"#,
        r#"{"name":"action","name":"yield","witness":[[false,true,false]]}"#,
        r#"{"witness":[[false,false,false]],"name":"yield","witness":[[false,true,false]]}"#,
        r#"{"failedInvariants":[0],"failedInvariants":null,"name":"yield","witness":[[false,true,false]]}"#,
    ] {
        assert!(rejected(AST, &[record, BEFORE]).contains("duplicate field"));
    }
    for ast in [
        AST.replace("\"invariants\"", "\"invariants\":[],\"invariants\""),
        AST.replace("\"name\"", "\"name\":\"Other\",\"name\""),
    ] {
        assert!(rejected(&ast, &[AFTER, BEFORE]).contains("duplicate field"));
    }
}
