use super::{
    JSON_LIMIT, Plan,
    observations::{Case, ConflictingTrigger, Observations, Signal, Verdict},
    parse,
    provenance::{Evidence, Scope},
    read, valid_digest, valid_id,
};
use serde::Deserialize;
use std::path::Path;

mod cases;
use cases::{
    ChangingFields, Connect, DropAccounting, DropCause, NormalRecovery, Retry, StoredRecovery,
    StuckQueue, Transfer, TransferKind,
};

#[derive(Deserialize)]
enum Contract {
    #[serde(rename = "mqtt-hardware-v2")]
    V2,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Role {
    CanroverDevice,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    #[serde(rename = "role")]
    _role: Role,
    model: String,
    hardware: String,
    firmware: String,
    settings_sha256: String,
    package_sha256: String,
    route_sha256: String,
    broker_sha256: String,
    mqtt: String,
    tls: String,
    qos: u8,
}

#[derive(Deserialize)]
enum Scenario {
    #[serde(rename = "characterization-2")]
    Characterization,
    #[serde(rename = "installed-2")]
    Installed,
}

type CanroverPlan = Plan<Target, Scenario, Contract>;

impl CanroverPlan {
    fn check(&self) -> Result<(), String> {
        let target = &self.target;
        if ![
            &self.run_id,
            &target.model,
            &target.hardware,
            &target.firmware,
        ]
        .iter()
        .all(|id| valid_id(id))
            || ![
                &target.settings_sha256,
                &target.package_sha256,
                &target.route_sha256,
                &target.broker_sha256,
            ]
            .iter()
            .all(|digest| valid_digest(digest))
            || !matches!(target.mqtt.as_str(), "3.1.1" | "5.0")
            || !matches!(target.tls.as_str(), "1.2" | "1.3")
            || target.qos != 1
        {
            return Err("invalid MQTT CANRover run or target identity".into());
        }
        self.check_window()
    }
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
    disconnect: Case<Retry>,
    broker_restart: Case<Retry>,
    device_reboot: Case<Retry>,
    changing_fields: Case<ChangingFields>,
    probe_acceptance: Case<Transfer>,
    probe_quarantine: Case<Transfer>,
    normal_recovery: Case<NormalRecovery>,
    stored_recovery: Case<StoredRecovery>,
    stuck_queue: Case<StuckQueue>,
    skip: Case<DropAccounting>,
    overflow: Case<DropAccounting>,
    installed_acceptance: Case<Transfer>,
    installed_quarantine: Case<Transfer>,
    cleanup: Verdict,
}

impl Report {
    fn check(&self, plan: &CanroverPlan) -> Result<(), String> {
        let transfer =
            |case: &Case<Transfer>, name, kind| case.check_with(name, |data| data.verdict(kind));
        let mut results = vec![
            self.connect.check("connect")?,
            self.disconnect.check("disconnect")?,
            self.broker_restart.check("broker_restart")?,
            self.device_reboot.check("device_reboot")?,
            self.changing_fields.check("changing_fields")?,
            transfer(
                &self.probe_acceptance,
                "probe_acceptance",
                TransferKind::ProbeAccepted,
            )?,
            transfer(
                &self.probe_quarantine,
                "probe_quarantine",
                TransferKind::ProbeQuarantined,
            )?,
            self.normal_recovery.check("normal_recovery")?,
            self.stored_recovery.check("stored_recovery")?,
            self.stuck_queue.check("stuck_queue")?,
            self.skip
                .check_with("skip", |data| data.verdict(DropCause::Skip))?,
            self.overflow
                .check_with("overflow", |data| data.verdict(DropCause::Overflow))?,
            self.cleanup,
        ];
        let installed = [
            transfer(
                &self.installed_acceptance,
                "installed_acceptance",
                TransferKind::FleetAccepted,
            )?,
            transfer(
                &self.installed_quarantine,
                "installed_quarantine",
                TransferKind::FleetQuarantined,
            )?,
        ];
        match plan.scenario_revision {
            Scenario::Installed => results.extend(installed),
            Scenario::Characterization if installed != [Verdict::NotRun; 2] => {
                return Err("characterization cannot claim installed results".into());
            }
            Scenario::Characterization => (),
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

pub(super) fn check_bundle(
    root: &Path,
    plan_pin: &str,
    authorization: Option<&str>,
    bytes: &[u8],
) -> Result<(), String> {
    let plan: CanroverPlan = parse(bytes).map_err(|error| error.diagnostic("plan.json"))?;
    plan.check()?;
    let report: Report = parse(&read(std::io::stdin().lock(), JSON_LIMIT)?)
        .map_err(|error| error.diagnostic("report JSON"))?;
    if report.plan_sha256 != plan_pin || report.scope != plan.scope {
        return Err("MQTT report differs from approved plan or scope".into());
    }
    report.check(&plan)?;
    let class = plan.check_source(root, plan_pin, authorization, &report.evidence)?;
    if class == "original"
        && matches!(&report.evidence, Evidence::Captured { sha256, .. } if matches!(
            sha256.as_str(),
            "d26de6a89c58864d58f2f328cc61f2c64918a89b6b4b793c2b24b3cbdafc8f6f" |
            "6420068308737e96b68c013d6ad1658cad89fddedde728f0be182a56df12795a"
        ))
    {
        return Err("MQTT published synthetic evidence cannot establish original custody".into());
    }
    println!(
        "valid {class} report: {}; no support claim",
        report.verdict.label()
    );
    Ok(())
}
