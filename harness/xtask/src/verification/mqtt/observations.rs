//! Frozen scenarios. An absent observation cannot stand in for a negative result.

use serde::Deserialize;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Verdict {
    Passed,
    Failed,
    Incomplete,
    NotRun,
}

impl Verdict {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Incomplete => "incomplete",
            Self::NotRun => "not-run",
        }
    }

    pub(super) fn combine(results: &[Self]) -> Self {
        if results.contains(&Self::Failed) {
            Self::Failed
        } else if results.iter().all(|result| *result == Self::NotRun) {
            Self::NotRun
        } else if results.iter().all(|result| *result == Self::Passed) {
            Self::Passed
        } else {
            Self::Incomplete
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Case<T> {
    Passed(T),
    Failed(T),
    Incomplete(T),
    NotRun,
}

impl<T: Observations> Case<T> {
    pub(super) fn check(&self, case: &str) -> Result<Verdict, String> {
        let (claimed, observed) = match self {
            Self::Passed(data) => (Verdict::Passed, data),
            Self::Failed(data) => (Verdict::Failed, data),
            Self::Incomplete(data) => (Verdict::Incomplete, data),
            Self::NotRun => return Ok(Verdict::NotRun),
        };
        if claimed != observed.verdict() {
            return Err(format!("MQTT {case} verdict contradicts observations"));
        }
        Ok(claimed)
    }
}

pub(super) trait Observations {
    fn verdict(&self) -> Verdict;
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Signal {
    Yes,
    No,
    Unsupported,
    Unknown,
}

impl Signal {
    fn require(self, expected: Self) -> Verdict {
        match self {
            Self::Unknown => Verdict::Incomplete,
            actual if actual == expected => Verdict::Passed,
            _ => Verdict::Failed,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Deletion {
    Retained,
    BrokerPuback,
    ProbeReceipt,
    FleetReceipt,
    Other,
    Unsupported,
    Unknown,
}

impl Deletion {
    fn require(self, expected: Self) -> Verdict {
        match self {
            Self::Unknown => Verdict::Incomplete,
            actual if actual == expected => Verdict::Passed,
            _ => Verdict::Failed,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Connect {
    mqtt_matches: Signal,
    tls_verified: Signal,
    credential_rules: Signal,
    topic_restrictions: Signal,
    framing_matches: Signal,
    batching_matches: Signal,
    qos_matches: Signal,
    event_identity: Signal,
}

impl Observations for Connect {
    fn verdict(&self) -> Verdict {
        Verdict::combine(
            &[
                self.mqtt_matches,
                self.tls_verified,
                self.credential_rules,
                self.topic_restrictions,
                self.framing_matches,
                self.batching_matches,
                self.qos_matches,
                self.event_identity,
            ]
            .map(|signal| signal.require(Signal::Yes)),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recovery {
    puback: Signal,
    probe_receipt: Signal,
    fleet_receipt: Signal,
    buffered: Signal,
    deletion: Deletion,
    retried: Signal,
    same_key: Signal,
    same_bytes: Signal,
}

impl Observations for Recovery {
    fn verdict(&self) -> Verdict {
        Verdict::combine(&[
            self.puback.require(Signal::Yes),
            self.probe_receipt.require(Signal::No),
            self.fleet_receipt.require(Signal::No),
            self.buffered.require(Signal::Yes),
            self.deletion.require(Deletion::Retained),
            self.retried.require(Signal::Yes),
            self.same_key.require(Signal::Yes),
            self.same_bytes.require(Signal::Yes),
        ])
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReceiptControl {
    puback: Signal,
    probe_receipt: Signal,
    fleet_receipt: Signal,
    deletion: Deletion,
}

impl Observations for ReceiptControl {
    fn verdict(&self) -> Verdict {
        Verdict::combine(&[
            self.puback.require(Signal::Yes),
            self.probe_receipt.require(Signal::Yes),
            self.fleet_receipt.require(Signal::No),
            self.deletion.require(Deletion::ProbeReceipt),
        ])
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Installed {
    puback: Signal,
    fleet_receipt: Signal,
    durable_storage: Signal,
    downstream_visibility: Signal,
    deletion: Deletion,
}

impl Observations for Installed {
    fn verdict(&self) -> Verdict {
        Verdict::combine(&[
            self.puback.require(Signal::Yes),
            self.fleet_receipt.require(Signal::Yes),
            self.durable_storage.require(Signal::Yes),
            self.downstream_visibility.require(Signal::Yes),
            self.deletion.require(Deletion::FleetReceipt),
        ])
    }
}
