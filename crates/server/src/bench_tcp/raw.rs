//! Isolated fixtures start with known original queue continuity. Only the opt-in fixture
//! can interpret a signal. The original body is the sample ledger.
use crate::protocol_process::{Cancellation, supervise};
use fleetiq_domain::{AssetId, TenantId, UnixTimeMillis};
use fleetiq_ingestion::{
    ProtocolArtifact,
    tcp_catalogue::{BenchAnchor, Observations},
    tcp_custody::{Claim, Disposition, Proposal, RecordCopy, RecordCustody, RoutePin},
};
use fleetiq_postgres::PostgresTcpOwner;
use fleetiq_protocol_host::record::{Phase, Preflight, expected_packet, preflight};
use fleetiq_protocol_sdk::{
    record_wire::{PacketProposal, RecordRequest},
    replay_wire::REPLAY_REQUEST_LIMIT,
};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{OnceCell, Semaphore, oneshot};

pub(super) struct Raw {
    pub catalogue: bool,
    pub owner: PostgresTcpOwner,
    pub tenant: TenantId,
    pub device: AssetId,
    pub pin: RoutePin,
    pub artifact: ProtocolArtifact,
}

impl Raw {
    pub(super) async fn snapshot(&self, packet: &[u8]) -> Option<()> {
        let proposal = self.inspect(packet).await?;
        let Preflight::Ready(checked) = preflight(packet, Phase::Authorized) else {
            return None;
        };
        let candidate = checked.snapshot(&proposal)?;
        self.owner.snapshot(&candidate).await.ok()?;
        Some(())
    }

    async fn inspect(&self, packet: &[u8]) -> Option<PacketProposal> {
        static SLOT: Semaphore = Semaphore::const_new(1);
        let permit = SLOT.try_acquire().ok()?;
        let worker = std::env::current_exe()
            .ok()?
            .with_file_name("fleetiq-protocol-record");
        if !worker.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let bytes = serde_json::to_vec(&RecordRequest {
            pins: self.pin.reader.clone(),
            artifact: self.artifact.bytes().to_vec(),
            packet: packet.to_vec(),
        })
        .ok()?;
        if bytes.len() as u64 > REPLAY_REQUEST_LIMIT {
            return None;
        }
        let (cancel, cancelled) = oneshot::channel();
        let _cancel = Cancellation(Some(cancel));
        tokio::spawn(async move {
            let result = supervise(worker, bytes, cancelled).await;
            drop(permit);
            result
        })
        .await
        .ok()?
        .ok()
    }
}

pub(super) struct Batch {
    bytes: Vec<u8>,
    spans: PacketProposal,
    received_at: UnixTimeMillis,
    prepared: OnceCell<Option<(PacketProposal, Vec<Proposal>)>>,
}

impl Batch {
    pub(super) fn new(packet: &[u8]) -> Option<Self> {
        let spans = expected_packet(packet)?;
        if !matches!(spans.kind, 0x10 | 0x11) {
            return None;
        }
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis();
        Some(Self {
            bytes: packet.to_vec(),
            spans,
            received_at: UnixTimeMillis::new(millis.try_into().ok()?),
            prepared: OnceCell::new(),
        })
    }

    async fn prepare(&self, raw: &Raw) -> Option<(PacketProposal, Vec<Proposal>)> {
        let guest = raw.inspect(&self.bytes).await?;
        let boots = self
            .spans
            .items
            .iter()
            .map(|s| Some(i64::from(s.key?.boot)))
            .collect::<Option<Vec<_>>>()?;
        let periods = raw
            .owner
            .bench_periods(self.spans.items.first()?.key?.queue, &boots)
            .await
            .ok()?;
        let proposals = periods
            .into_iter()
            .map(|period| Proposal {
                period: Some(period),
                received_at: self.received_at,
                pin: raw.pin.clone(),
            })
            .collect();
        Some((guest, proposals))
    }

    pub(super) async fn settle<'a>(
        &'a self,
        raw: &'a Raw,
        index: usize,
    ) -> Option<(RecordCopy<'a>, Disposition)> {
        let custody = raw.owner.custody();
        let span = self.spans.items.get(index)?;
        let start = usize::from(span.offset);
        let body = self.bytes.get(start..start + usize::from(span.size))?;
        let copy = RecordCopy::new(&raw.tenant, &raw.device, body)?;
        if let Some(prior) = custody.outcome(copy).await.ok()? {
            return Some((copy, prior));
        }
        // One isolated call per packet, only on the first unproven copy.
        // Failure still permits later exact repeats to prove their own custody.
        let (guest, proposals) = self
            .prepared
            .get_or_init(|| self.prepare(raw))
            .await
            .as_ref()?;
        let Preflight::Ready(checked) = preflight(&self.bytes, Phase::Authorized) else {
            return None;
        };
        let items = checked.persistent(guest)?;
        if items.len() != proposals.len() {
            return None;
        }
        let mut observations = None;
        let mut anchor = None;
        let claims = items
            .into_iter()
            .zip(proposals)
            .enumerate()
            .map(|(i, (item, proposal))| {
                let member = RecordCopy::new(&raw.tenant, &raw.device, item.body())?;
                // Siblings supply position claims only. Their own turn determines validity.
                let valid = i == index
                    && match self.spans.kind {
                        0x10 => {
                            observations = Observations::decode(item).ok();
                            observations.is_some()
                        }
                        0x11 => match BenchAnchor::decode(item, proposal.period?) {
                            Ok(pair) => {
                                anchor = pair;
                                true
                            }
                            Err(_) => false,
                        },
                        _ => return None,
                    };
                Some(if valid {
                    Claim::valid(member, proposal)
                } else {
                    Claim::invalid(member, proposal)
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let result = if let Some(batch) = observations.filter(|_| raw.catalogue) {
            let plan = custody.prepare_bench(copy, &raw.pin, batch).await.ok()?;
            custody.settle_bench(&claims, index, &plan).await
        } else if let Some(pair) = anchor.filter(|_| raw.catalogue) {
            custody.settle_anchor(&claims, index, &pair).await
        } else {
            custody.settle(&claims, index).await
        };
        Some((copy, result.ok()?))
    }
}
