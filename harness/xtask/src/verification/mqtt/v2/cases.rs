use super::{ConflictingTrigger, Observations, Signal, Verdict};
use serde::Deserialize;

fn all_yes<const N: usize>(signals: [Signal; N]) -> Verdict {
    Verdict::combine(&signals.map(|signal| signal.require(Signal::Yes)))
}

macro_rules! required_signals {
    ($name:ident { $($field:ident),+ $(,)? }) => {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub(super) struct $name {
            $($field: Signal),+
        }

        impl Observations for $name {
            fn verdict(&self) -> Result<Verdict, ConflictingTrigger> {
                Ok(all_yes([$(self.$field),+]))
            }
        }
    };
}

required_signals!(Connect {
    mqtt_matches,
    tls_verified,
    credential_rules,
    topic_restrictions,
    framing_matches,
    batching_matches,
    qos_matches,
    event_identity,
    subscription_gate,
    clean_session,
    retention_rules,
});
required_signals!(ChangingFields {
    tp_h_changed,
    same_key,
    same_stable_bytes,
    qos0_live_copy_outside_window,
    qos0_retained_original,
    qos0_no_receipt,
    qos0_not_pending,
    qos0_not_receipt_eligible,
    qos0_no_receipt_timer,
    qos0_no_recovery_progress,
    qos0_cursor_unchanged,
    qos1_retry,
});
#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Release {
    Retained,
    BrokerPuback,
    ProbeAccepted,
    ProbeQuarantined,
    FleetAccepted,
    FleetQuarantined,
    LocalSkip,
    Overflow,
    Other,
    Unsupported,
    Unknown,
}

impl Release {
    fn receipt_event(self, puback: Signal, probe: Signal, fleet: Signal) -> Signal {
        match self {
            Self::BrokerPuback => puback,
            Self::ProbeAccepted | Self::ProbeQuarantined => probe,
            Self::FleetAccepted | Self::FleetQuarantined => fleet,
            _ => Signal::Unknown,
        }
    }

    fn check(self, expected: Self, event: Signal) -> Result<Verdict, ConflictingTrigger> {
        if !matches!(
            self,
            Self::Retained | Self::Other | Self::Unsupported | Self::Unknown
        ) && event != Signal::Yes
        {
            return Err(ConflictingTrigger::Release);
        }
        Ok(Verdict::compare(self, expected, Self::Unknown))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Retry {
    puback: Signal,
    probe_receipt: Signal,
    fleet_receipt: Signal,
    buffered: Signal,
    release: Release,
    retried: Signal,
    same_key: Signal,
    same_stable_bytes: Signal,
}

impl Observations for Retry {
    fn verdict(&self) -> Result<Verdict, ConflictingTrigger> {
        let event = self
            .release
            .receipt_event(self.puback, self.probe_receipt, self.fleet_receipt);
        Ok(Verdict::combine(&[
            all_yes([
                self.puback,
                self.buffered,
                self.retried,
                self.same_key,
                self.same_stable_bytes,
            ]),
            self.probe_receipt.require(Signal::No),
            self.fleet_receipt.require(Signal::No),
            self.release.check(Release::Retained, event)?,
        ]))
    }
}

#[derive(Clone, Copy)]
pub(super) enum TransferKind {
    ProbeAccepted,
    ProbeQuarantined,
    FleetAccepted,
    FleetQuarantined,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Transfer {
    puback: Signal,
    probe_accepted: Signal,
    probe_quarantined: Signal,
    fleet_accepted: Signal,
    fleet_quarantined: Signal,
    durable_acceptance: Signal,
    durable_quarantine: Signal,
    downstream_visibility: Signal,
    release: Release,
}

impl Transfer {
    pub(super) fn verdict(&self, kind: TransferKind) -> Result<Verdict, ConflictingTrigger> {
        use Signal::{No, Yes};
        if self.durable_acceptance == Yes && self.durable_quarantine == Yes {
            return Err(ConflictingTrigger::DurableDispositions);
        }
        let release = match kind {
            TransferKind::ProbeAccepted => Release::ProbeAccepted,
            TransferKind::ProbeQuarantined => Release::ProbeQuarantined,
            TransferKind::FleetAccepted => Release::FleetAccepted,
            TransferKind::FleetQuarantined => Release::FleetQuarantined,
        };
        let expected = |matches| if matches { Yes } else { No };
        let event = match self.release {
            Release::BrokerPuback => self.puback,
            Release::ProbeAccepted => self.probe_accepted,
            Release::ProbeQuarantined => self.probe_quarantined,
            Release::FleetAccepted => self.fleet_accepted,
            Release::FleetQuarantined => self.fleet_quarantined,
            _ => Signal::Unknown,
        };
        Ok(Verdict::combine(&[
            self.puback.require(Yes),
            self.probe_accepted
                .require(expected(release == Release::ProbeAccepted)),
            self.probe_quarantined
                .require(expected(release == Release::ProbeQuarantined)),
            self.fleet_accepted
                .require(expected(release == Release::FleetAccepted)),
            self.fleet_quarantined
                .require(expected(release == Release::FleetQuarantined)),
            self.durable_acceptance
                .require(expected(release == Release::FleetAccepted)),
            self.durable_quarantine
                .require(expected(release == Release::FleetQuarantined)),
            self.downstream_visibility
                .require(expected(release == Release::FleetAccepted)),
            self.release.check(release, event)?,
        ]))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NormalRecovery {
    five_progress_connections: Signal,
    envelope_matches: Signal,
    original_stable_bytes: Signal,
    wrong_receipt_ignored: Signal,
    transfer: Transfer,
}

impl Observations for NormalRecovery {
    fn verdict(&self) -> Result<Verdict, ConflictingTrigger> {
        Ok(Verdict::combine(&[
            all_yes([
                self.five_progress_connections,
                self.envelope_matches,
                self.original_stable_bytes,
                self.wrong_receipt_ignored,
            ]),
            self.transfer.verdict(TransferKind::ProbeAccepted)?,
        ]))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StoredRecovery {
    permanent_encoding_failure: Signal,
    envelope_matches: Signal,
    stored_bytes_match: Signal,
    accepted_receipt_ignored: Signal,
    transfer: Transfer,
}

impl Observations for StoredRecovery {
    fn verdict(&self) -> Result<Verdict, ConflictingTrigger> {
        Ok(Verdict::combine(&[
            all_yes([
                self.permanent_encoding_failure,
                self.envelope_matches,
                self.stored_bytes_match,
                self.accepted_receipt_ignored,
            ]),
            self.transfer.verdict(TransferKind::ProbeQuarantined)?,
        ]))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StuckQueue {
    status_alert: Signal,
    hourly_retry: Signal,
    other_traffic_progress: Signal,
    window_anchored: Signal,
    recovery_budget: Signal,
    puback: Signal,
    probe_receipt: Signal,
    fleet_receipt: Signal,
    release: Release,
}

impl Observations for StuckQueue {
    fn verdict(&self) -> Result<Verdict, ConflictingTrigger> {
        let event = self
            .release
            .receipt_event(self.puback, self.probe_receipt, self.fleet_receipt);
        Ok(Verdict::combine(&[
            all_yes([
                self.status_alert,
                self.hourly_retry,
                self.other_traffic_progress,
                self.window_anchored,
                self.recovery_budget,
                self.puback,
            ]),
            self.probe_receipt.require(Signal::No),
            self.fleet_receipt.require(Signal::No),
            self.release.check(Release::Retained, event)?,
        ]))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DropAccounting {
    puback: Signal,
    probe_receipt: Signal,
    fleet_receipt: Signal,
    actual_skip: Signal,
    actual_overwrite: Signal,
    release: Release,
    drop_count_once: Signal,
    open_range_reported: Signal,
    late_receipt_ignored: Signal,
    accepted_drop_report_closes: Signal,
    quarantined_drop_report_retried: Signal,
    failed_write_gap_counted: Signal,
}

impl DropAccounting {
    pub(super) fn verdict(&self, cause: DropCause) -> Result<Verdict, ConflictingTrigger> {
        let (skip, overwrite, release) = match cause {
            DropCause::Skip => (Signal::Yes, Signal::No, Release::LocalSkip),
            DropCause::Overflow => (Signal::No, Signal::Yes, Release::Overflow),
        };
        if (self.actual_skip == Signal::Yes && self.release != Release::LocalSkip)
            || (self.actual_overwrite == Signal::Yes && self.release != Release::Overflow)
        {
            return Err(ConflictingTrigger::Release);
        }
        let event = match self.release {
            Release::LocalSkip => self.actual_skip,
            Release::Overflow => self.actual_overwrite,
            _ => self
                .release
                .receipt_event(self.puback, self.probe_receipt, self.fleet_receipt),
        };
        Ok(Verdict::combine(&[
            all_yes([
                self.drop_count_once,
                self.open_range_reported,
                self.late_receipt_ignored,
                self.accepted_drop_report_closes,
                self.quarantined_drop_report_retried,
                self.failed_write_gap_counted,
                self.puback,
            ]),
            self.probe_receipt.require(Signal::No),
            self.fleet_receipt.require(Signal::No),
            self.actual_skip.require(skip),
            self.actual_overwrite.require(overwrite),
            self.release.check(release, event)?,
        ]))
    }
}

#[derive(Clone, Copy)]
pub(super) enum DropCause {
    Skip,
    Overflow,
}
