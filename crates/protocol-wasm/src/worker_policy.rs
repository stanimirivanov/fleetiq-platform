//! Admission and execution settings shared privately with the admission binary.
use std::{num::NonZeroUsize, time::Duration};

pub(super) const ARTIFACT_BYTES: NonZeroUsize = NonZeroUsize::new(8 * 1024 * 1024).unwrap();
pub(super) const EPOCH_TICK: Duration = Duration::from_millis(10);
pub(super) const STACK_BYTES: NonZeroUsize = NonZeroUsize::new(64 * 1024).unwrap();

pub(super) enum WorkerWorld {
    RuntimeV1,
    IdentityV1,
}

impl WorkerWorld {
    pub(super) fn parse(selector: &str) -> Option<Self> {
        match selector {
            "runtime-v1" => Some(Self::RuntimeV1),
            "identity-v1" => Some(Self::IdentityV1),
            _ => None,
        }
    }
}
