//! Bounded MQTT report checks. No report can confer hardware support.
mod observations;
mod provenance;
mod v2;
use provenance::{Evidence, Scope, Source};

use observations::{Case, Connect, Installed, ReceiptControl, Recovery, Verdict};
use serde::Deserialize;
use std::{fs, io::Read, path::Path};

const JSON_LIMIT: u64 = 32 * 1024;
const EVIDENCE_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Version {
    contract: ContractVersion,
}

#[derive(Deserialize)]
enum ContractVersion {
    #[serde(rename = "mqtt-hardware-v1")]
    V1,
    #[serde(rename = "mqtt-hardware-v2")]
    V2,
}

#[derive(Deserialize)]
enum Contract {
    #[serde(rename = "mqtt-hardware-v1")]
    V1,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan<T = Target, S = Scenario, C = Contract> {
    #[serde(rename = "contract")]
    _contract: C,
    run_id: String,
    target: T,
    scenario_revision: S,
    frozen_at: u64,
    window_start: u64,
    window_end: u64,
    scope: Scope,
    source: Source,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    role: String,
    model: String,
    hardware: String,
    firmware: String,
    settings_sha256: String,
    codec: String,
    mqtt: String,
    tls: String,
    qos: u8,
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Scenario {
    #[serde(rename = "characterization-1")]
    Characterization1,
    #[serde(rename = "installed-1")]
    Installed1,
}

impl Plan {
    fn check(&self) -> Result<(), String> {
        let target = &self.target;
        if ![
            &self.run_id,
            &target.model,
            &target.hardware,
            &target.firmware,
            &target.codec,
        ]
        .iter()
        .all(|id| valid_id(id))
            || !matches!(target.role.as_str(), "tracker" | "gateway")
            || !matches!(target.mqtt.as_str(), "3.1.1" | "5.0")
            || !matches!(target.tls.as_str(), "1.2" | "1.3")
            || target.qos != 1
            || !valid_digest(&target.settings_sha256)
        {
            return Err("invalid MQTT run or target identity".into());
        }
        self.check_window()
    }
}

impl<T, S, C> Plan<T, S, C> {
    fn check_window(&self) -> Result<(), String> {
        if self.frozen_at >= self.window_start
            || self.window_start >= self.window_end
            || self.window_end - self.window_start > 86_400
        {
            return Err("invalid MQTT freeze or capture window".into());
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    #[serde(rename = "contract")]
    _contract: Contract,
    plan_sha256: String,
    scope: Scope,
    verdict: Verdict,
    evidence: Evidence,
    connect: Case<Connect>,
    disconnect: Case<Recovery>,
    broker_restart: Case<Recovery>,
    device_reboot: Case<Recovery>,
    receipt_probe: Case<ReceiptControl>,
    installed: Case<Installed>,
    cleanup: Verdict,
}

impl Report {
    fn check(&self, plan: &Plan) -> Result<(), String> {
        let mut results = vec![
            self.connect.check("connect")?,
            self.disconnect.check("disconnect")?,
            self.broker_restart.check("broker_restart")?,
            self.device_reboot.check("device_reboot")?,
            self.receipt_probe.check("receipt_probe")?,
            self.cleanup,
        ];
        let installed = self.installed.check("installed")?;
        match plan.scenario_revision {
            Scenario::Installed1 => results.push(installed),
            Scenario::Characterization1 if installed != Verdict::NotRun => {
                return Err("characterization cannot claim installed results".into());
            }
            Scenario::Characterization1 => (),
        }
        let overall = Verdict::combine(&results);
        if overall != self.verdict
            || (overall == Verdict::NotRun) != matches!(self.evidence, Evidence::NotRun)
        {
            return Err(
                "MQTT run verdict or evidence contradicts required cases and cleanup".into(),
            );
        }
        Ok(())
    }
}

fn read(reader: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "cannot read MQTT input")?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err("empty or oversized MQTT input".into());
    }
    Ok(bytes)
}

fn file(root: &Path, name: &str, limit: u64) -> Result<Vec<u8>, String> {
    let path = super::regular_file(root, name)?;
    read(
        fs::File::open(path).map_err(|_| format!("cannot open {name}"))?,
        limit,
    )
}

enum ParseError {
    Json(serde_json::Error),
    Shape,
}

impl ParseError {
    fn diagnostic(&self, name: &'static str) -> String {
        use serde_json::error::Category;
        // Serde's original message can contain private field names or values.
        let reason = match self {
            Self::Shape => "use named objects, strings and numbers only".into(),
            Self::Json(error) => {
                let category = match error.classify() {
                    Category::Io => "read error",
                    Category::Syntax => "syntax error",
                    Category::Data => "contract mismatch",
                    Category::Eof => "truncated input",
                };
                format!(
                    "{category} at line {}, column {}",
                    error.line(),
                    error.column()
                )
            }
        };
        format!("invalid MQTT {name}: {reason}")
    }
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, ParseError> {
    // Serde also accepts positional structs and object-wrapped unit enums.
    // Reparse the original bytes so duplicate keys are still rejected.
    fn named(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(fields) => fields.values().all(named),
            serde_json::Value::String(_) | serde_json::Value::Number(_) => true,
            _ => false,
        }
    }
    let shape: serde_json::Value = serde_json::from_slice(bytes).map_err(ParseError::Json)?;
    if !named(&shape) {
        return Err(ParseError::Shape);
    }
    serde_json::from_slice(bytes).map_err(ParseError::Json)
}

pub(crate) fn run(root: &Path, plan_pin: &str, authorization: Option<&str>) -> Result<(), String> {
    check_bundle(root, plan_pin, authorization)
        .map_err(|error| format!("{error}. See contracts/hardware/mqtt/v1/README.md or contracts/hardware/mqtt/v2/README.md"))
}

fn check_bundle(root: &Path, plan_pin: &str, authorization: Option<&str>) -> Result<(), String> {
    // Strip a trailing slash or dot before lstat, which would otherwise follow a link.
    let directory = root.components().collect::<std::path::PathBuf>();
    let root = directory.as_path();
    if !root
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err("MQTT bundle requires a real directory".into());
    }
    let bytes = file(root, "plan.json", JSON_LIMIT)?;
    if super::download::verify(&bytes, plan_pin).is_err() {
        return Err("MQTT plan differs from reviewed pin".into());
    }
    if serde_json::from_slice::<Version>(&bytes)
        .is_ok_and(|version| matches!(version.contract, ContractVersion::V2))
    {
        return v2::check_bundle(root, plan_pin, authorization, &bytes);
    }
    let plan: Plan = parse(&bytes).map_err(|error| error.diagnostic("plan.json"))?;
    plan.check()?;
    let report: Report = parse(&read(std::io::stdin().lock(), JSON_LIMIT)?)
        .map_err(|error| error.diagnostic("report JSON"))?;
    if report.plan_sha256 != plan_pin || report.scope != plan.scope {
        return Err("MQTT report differs from approved plan or scope".into());
    }
    report.check(&plan)?;
    let class = plan.check_source(root, plan_pin, authorization, &report.evidence)?;
    println!(
        "valid {class} report: {}; no support claim",
        report.verdict.label()
    );
    Ok(())
}
