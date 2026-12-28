use crate::{AcceptedMessageId, ProtocolPackageId, ProtocolPackageVersion};

/// Identifies one decoder output deterministically within an accepted message.
///
/// Ordinary decodes use the zero-based emission position within the message
/// and immutable package release. For `CANRover` v1 the normaliser reserves
/// 2,048 positions per revision so a corrected interpretation retains the
/// original accepted identity without overwriting an earlier output.
/// The ID is scoped to the tenant. Pair it with the tenant ID for replay
/// lookups and deduplication.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DecodedObservationId {
    message_id: AcceptedMessageId,
    decoded_by: ProtocolPackageRef,
    output_index: u32,
}

impl DecodedObservationId {
    /// Constructs a stable decoded-observation identity.
    pub const fn new(
        message_id: AcceptedMessageId,
        decoded_by: ProtocolPackageRef,
        output_index: u32,
    ) -> Self {
        Self {
            message_id,
            decoded_by,
            output_index,
        }
    }

    /// Returns the durably accepted raw message that produced this output.
    pub const fn message_id(&self) -> &AcceptedMessageId {
        &self.message_id
    }

    /// Returns the exact package release that produced this interpretation.
    pub const fn decoded_by(&self) -> &ProtocolPackageRef {
        &self.decoded_by
    }

    /// Returns the stable output position. For `CANRover` v1, divide by 2,048
    /// and add one for the decode revision. The remainder is the zero-based
    /// emission position within that revision.
    pub const fn output_index(&self) -> u32 {
        self.output_index
    }
}

/// Pins decoder provenance to one immutable protocol package release.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ProtocolPackageRef {
    id: ProtocolPackageId,
    version: ProtocolPackageVersion,
}

impl ProtocolPackageRef {
    /// Constructs an exact protocol package reference.
    pub const fn new(id: ProtocolPackageId, version: ProtocolPackageVersion) -> Self {
        Self { id, version }
    }

    /// Returns the stable protocol package identity.
    pub const fn id(&self) -> &ProtocolPackageId {
        &self.id
    }

    /// Returns the immutable protocol package release.
    pub const fn version(&self) -> &ProtocolPackageVersion {
        &self.version
    }
}
