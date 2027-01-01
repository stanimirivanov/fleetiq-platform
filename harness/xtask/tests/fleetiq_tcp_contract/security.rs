use serde::Deserialize;
use std::collections::BTreeSet;

const MODEL: &str = include_str!("../../../../docs/architecture/telemetry-security.md");
const REPORT: &str = include_str!("../../../../contracts/fleetiq-tcp/v2/security-acceptance.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    model: String,
    wire: String,
    platform_commit: String,
    profile: String,
    peer: String,
    physical_trust: bool,
    exporters: bool,
    commands: bool,
    verdict: String,
    controls: Vec<Control>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    id: String,
    review: String,
    test: Option<String>,
}

fn validate(model: &str, report: &Report) -> Result<(), &'static str> {
    if report.model != "1.0.0"
        || !model.starts_with("# FleetIQ TCP telemetry threat model 1.0.0\n")
        || report.wire != "2.0.0-rc.3"
        || report.platform_commit.len() != 40
        || !report
            .platform_commit
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    {
        return Err("unversioned review");
    }
    if report.profile != "telemetry-only-single-admin"
        || report.peer != "simulated"
        || report.physical_trust
        || report.commands
        || report.exporters
        || report.verdict != "unqualified"
    {
        return Err("outside synthetic review scope");
    }

    // Pin the baseline independently so deleting a row from both files fails.
    let mut required = BTreeSet::from([
        "D1", "D2", "G1", "G2", "S1", "S2", "P1", "P2", "C1", "C2", "A1", "A2", "A3", "A4",
    ]);
    let mut reviewed = BTreeSet::new();
    let mut stride = BTreeSet::from(["S", "T", "R", "I", "D", "E"]);
    let table = model
        .split_once("## Mandatory controls")
        .ok_or("missing control table")?
        .1;
    for row in table
        .lines()
        .take_while(|line| !line.starts_with("## "))
        .filter(|line| line.starts_with("| "))
    {
        if row.starts_with("| ID |") {
            continue;
        }
        let cells: Vec<_> = row.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() != 7 || cells.iter().any(|cell| cell.is_empty()) {
            return Err("missing control, boundary, STRIDE, test, owner, cost or residual");
        }
        if !required.remove(cells[0]) {
            return Err("unknown or repeated control");
        }
        let boundary = match cells[0].as_bytes()[0] {
            b'D' => "Device",
            b'G' => "Package",
            b'S' => "Socket",
            b'P' => "PostgreSQL",
            b'C' => "Commissioning",
            b'A' => "Operator",
            _ => return Err("unknown boundary"),
        };
        if cells[1] != boundary {
            return Err("wrong trust boundary");
        }
        for code in cells[2].split_whitespace() {
            if !matches!(code, "S" | "T" | "R" | "I" | "D" | "E") {
                return Err("unknown STRIDE category");
            }
            stride.remove(code);
        }
        reviewed.insert(cells[0]);
    }
    for control in &report.controls {
        if !reviewed.remove(control.id.as_str())
            || control.review.trim().is_empty()
            || control
                .test
                .as_ref()
                .is_some_and(|test| test.trim().is_empty())
        {
            return Err("invalid control review");
        }
    }
    if !required.is_empty() || !reviewed.is_empty() {
        return Err("missing mandatory control");
    }
    if !stride.is_empty() {
        return Err("missing STRIDE category");
    }
    Ok(())
}

#[test]
fn synthetic_review_covers_the_baseline() {
    validate(MODEL, &serde_json::from_str(REPORT).unwrap()).unwrap();
}

#[test]
fn incomplete_or_overstated_reviews_fail_closed() {
    let mut report: Report = serde_json::from_str(REPORT).unwrap();
    report.physical_trust = true;
    assert_eq!(
        validate(MODEL, &report),
        Err("outside synthetic review scope")
    );
    report.physical_trust = false;
    assert!(validate(&MODEL.replace("| Site admin |", "| |"), &report).is_err());
    assert_eq!(
        validate(&MODEL.replace("| Socket |", "| Device |"), &report),
        Err("wrong trust boundary")
    );
    assert_eq!(
        validate(&MODEL.replace("| S E |", "| X |"), &report),
        Err("unknown STRIDE category")
    );
    let last = report.controls.pop().unwrap();
    assert_eq!(validate(MODEL, &report), Err("missing mandatory control"));
    let incomplete = MODEL
        .lines()
        .filter(|line| !line.starts_with("| A4 |"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        validate(&incomplete, &report),
        Err("missing mandatory control")
    );
    report.controls.push(last);
    report.controls[0].id = "A4".into();
    assert_eq!(validate(MODEL, &report), Err("invalid control review"));
}
