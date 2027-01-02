//! Queue-local numbering declarations. The device owns the durable transmit hold.

/// Validated rc.3 declaration with an implicit zero first sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Declaration {
    queue: u8,
    reason: u8,
    boot: u32,
}

/// Durable decision for one exact request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Decision {
    /// This boundary is current, including an exact repeat.
    Confirmed = 0,
    /// A later period already exists.
    Superseded = 1,
    /// The fields or previously assigned positions disagree.
    Conflict = 2,
}

impl Declaration {
    /// Reject reserved fields before consulting any history.
    #[must_use]
    pub fn parse(body: &[u8]) -> Option<Self> {
        let &[queue @ 0..=1, reason @ 0..=5, a, b, c, d, 0, 0, 0, 0] = body else {
            return None;
        };
        let boot = u32::from_be_bytes([a, b, c, d]);
        (boot != 0).then_some(Self {
            queue,
            reason,
            boot,
        })
    }

    /// EVENT is zero and TELEMETRY is one.
    #[must_use]
    pub const fn queue(self) -> u8 {
        self.queue
    }

    /// Original reason, including OTHER.
    #[must_use]
    pub const fn reason(self) -> u8 {
        self.reason
    }

    /// Creating boot, independent of the current connection.
    #[must_use]
    pub const fn boot(self) -> u32 {
        self.boot
    }

    /// Compare a locked snapshot. Existing period members do not prevent
    /// reconfirmation or the first TCP binding of an accepted MQTT reset.
    #[must_use]
    pub fn decide(self, latest: Option<u32>, reason: Option<u8>, overlap: bool) -> Decision {
        match latest {
            Some(boot) if boot > self.boot => Decision::Superseded,
            Some(boot) if boot == self.boot => {
                if reason.is_some_and(|r| r != self.reason) {
                    Decision::Conflict
                } else {
                    Decision::Confirmed
                }
            }
            _ if overlap || (self.reason == 1 && latest.is_some()) => Decision::Conflict,
            _ => Decision::Confirmed,
        }
    }

    /// Echo every request field followed by exactly one status byte.
    #[must_use]
    pub const fn acknowledgement(self, decision: Decision) -> [u8; 11] {
        let [a, b, c, d] = self.boot.to_be_bytes();
        [
            self.queue,
            self.reason,
            a,
            b,
            c,
            d,
            0,
            0,
            0,
            0,
            decision as u8,
        ]
    }
}
