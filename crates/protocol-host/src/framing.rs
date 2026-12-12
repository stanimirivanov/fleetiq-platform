use std::{error::Error, fmt, num::NonZeroUsize};

use fleetiq_protocol_sdk::FrameBoundary;

/// Host-owned unread transport input for one protocol session.
///
/// The buffer has a hard unread-byte limit. Appending is atomic: input that would
/// cross the limit is rejected without changing the bytes already retained. A
/// package only receives a borrowed view when the host asks it to locate the first
/// frame.
///
/// Cloning and equality use the unread bytes and configured limit. Debug
/// formatting reports only the unread length and limit.
pub struct SessionInputBuffer {
    bytes: Vec<u8>,
    unread_start: usize,
    limit: NonZeroUsize,
}

impl SessionInputBuffer {
    /// Creates an empty session buffer with the given hard unread-byte limit.
    pub fn new(limit: NonZeroUsize) -> Self {
        Self {
            bytes: Vec::new(),
            unread_start: 0,
            limit,
        }
    }

    /// Appends bytes received from the transport.
    ///
    /// # Errors
    ///
    /// Returns [`InputBufferError::LimitExceeded`] and leaves the buffer
    /// unchanged when the combined unread input would exceed the configured
    /// limit.
    pub fn push(&mut self, input: &[u8]) -> Result<(), InputBufferError> {
        let unread = self.len();
        if input.len() > self.limit.get() - unread {
            return Err(InputBufferError::LimitExceeded {
                limit: self.limit.get(),
                attempted: unread.saturating_add(input.len()),
            });
        }

        self.bytes.extend_from_slice(input);
        Ok(())
    }

    /// Lets a protocol package inspect unread input and extracts at most one frame.
    ///
    /// A package decision that requests more bytes leaves the buffer unchanged. A
    /// reported frame length is validated against the available bytes before the
    /// host removes that prefix. Package failures and invalid lengths also preserve
    /// the buffer so the caller can apply its session failure policy.
    ///
    /// # Examples
    ///
    /// A fixed-width protocol can wait for a fragment, then extract each frame
    /// from a transport read that completes more than one frame.
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use std::{convert::Infallible, num::NonZeroUsize};
    ///
    /// use fleetiq_protocol_host::{FramePoll, SessionInputBuffer};
    /// use fleetiq_protocol_sdk::FrameBoundary;
    ///
    /// let mut input = SessionInputBuffer::new(NonZeroUsize::new(4).unwrap());
    /// let length = NonZeroUsize::new(2).unwrap();
    /// let locate = |bytes: &[u8]| {
    ///     Ok::<_, Infallible>(if bytes.len() < length.get() {
    ///         FrameBoundary::NeedMoreData
    ///     } else {
    ///         FrameBoundary::Frame { length }
    ///     })
    /// };
    ///
    /// input.push(b"A")?;
    /// assert_eq!(input.poll_frame(locate)?, FramePoll::NeedMoreData);
    ///
    /// input.push(b"BCD")?;
    /// for expected in [b"AB", b"CD"] {
    ///     let FramePoll::Frame(frame) = input.poll_frame(locate)? else {
    ///         panic!("expected a complete frame");
    ///     };
    ///     assert_eq!(frame.as_bytes(), expected);
    /// }
    /// assert!(input.is_empty());
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`FramePollError::Package`] when the package rejects the input, or
    /// [`FramePollError::FrameLengthExceedsBuffer`] when it reports more bytes than
    /// are available. Both failures leave the buffer unchanged.
    pub fn poll_frame<E>(
        &mut self,
        locate: impl FnOnce(&[u8]) -> Result<FrameBoundary, E>,
    ) -> Result<FramePoll, FramePollError<E>> {
        let unread = self.as_bytes();
        let boundary = locate(unread).map_err(FramePollError::Package)?;

        let FrameBoundary::Frame { length } = boundary else {
            return Ok(FramePoll::NeedMoreData);
        };

        let requested = length.get();
        let prefix = unread
            .get(..requested)
            .ok_or(FramePollError::FrameLengthExceedsBuffer {
                requested,
                available: unread.len(),
            })?;
        let frame = WireFrame(prefix.into());
        self.unread_start += requested;

        let remaining = self.len();
        if self.unread_start >= remaining {
            // The unread suffix fits in the space consumed since the last
            // compaction, so each move costs at most those newly consumed bytes.
            // Between compactions the retained prefix is smaller than the
            // unread suffix, keeping stored bytes below twice the unread limit
            // even when reads and appends alternate. Truncate to reuse capacity.
            self.bytes.copy_within(self.unread_start.., 0);
            self.bytes.truncate(remaining);
            self.unread_start = 0;
        }

        Ok(FramePoll::Frame(frame))
    }

    /// Returns the unread bytes currently owned by the host.
    pub fn as_bytes(&self) -> &[u8] {
        self.bytes.split_at(self.unread_start).1
    }

    /// Returns the number of unread bytes.
    pub fn len(&self) -> usize {
        self.bytes.len() - self.unread_start
    }

    /// Returns whether the buffer has no unread bytes.
    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }

    /// Returns the configured hard unread-byte limit.
    pub fn limit(&self) -> NonZeroUsize {
        self.limit
    }
}

impl Clone for SessionInputBuffer {
    fn clone(&self) -> Self {
        Self {
            bytes: self.as_bytes().to_vec(),
            unread_start: 0,
            limit: self.limit,
        }
    }
}

impl PartialEq for SessionInputBuffer {
    fn eq(&self, other: &Self) -> bool {
        self.limit == other.limit && self.as_bytes() == other.as_bytes()
    }
}

impl Eq for SessionInputBuffer {}

impl fmt::Debug for SessionInputBuffer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SessionInputBuffer")
            .field("length", &self.len())
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

/// The result of asking a protocol package to locate one frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FramePoll {
    /// The package needs more transport input.
    NeedMoreData,
    /// The host extracted one complete frame and retained any following bytes.
    Frame(WireFrame),
}

/// One complete protocol frame extracted from host-owned session input.
#[derive(Clone, Eq, PartialEq)]
pub struct WireFrame(Box<[u8]>);

impl WireFrame {
    /// Returns the complete wire bytes, including protocol headers and terminators.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Consumes the frame and returns its owned wire bytes.
    pub fn into_bytes(self) -> Box<[u8]> {
        self.0
    }

    /// Returns the frame length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns whether the frame has no bytes.
    ///
    /// A `WireFrame` produced by [`SessionInputBuffer`] is always nonempty because
    /// [`FrameBoundary`] requires a nonzero length.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for WireFrame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WireFrame")
            .field("length", &self.len())
            .finish()
    }
}

/// Failure to append transport input to a bounded session buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputBufferError {
    /// The append would exceed the configured hard byte limit.
    LimitExceeded {
        /// Maximum unread bytes allowed for the session.
        limit: usize,
        /// Unread bytes that would exist after the rejected append.
        attempted: usize,
    },
}

impl fmt::Display for InputBufferError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LimitExceeded { limit, attempted } => write!(
                formatter,
                "session input would contain {attempted} bytes, exceeding the {limit}-byte limit"
            ),
        }
    }
}

impl Error for InputBufferError {}

/// Failure while a protocol package locates a frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FramePollError<E> {
    /// The package could not classify the current input.
    Package(E),
    /// The package reported a frame longer than the bytes available to it.
    FrameLengthExceedsBuffer {
        /// Length reported by the package.
        requested: usize,
        /// Unread bytes available when the package made the decision.
        available: usize,
    },
}

impl<E: fmt::Display> fmt::Display for FramePollError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Package(error) => write!(formatter, "protocol package framing failed: {error}"),
            Self::FrameLengthExceedsBuffer {
                requested,
                available,
            } => write!(
                formatter,
                "protocol package reported a {requested}-byte frame with only {available} bytes available"
            ),
        }
    }
}

impl<E: Error + 'static> Error for FramePollError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Package(error) => Some(error),
            Self::FrameLengthExceedsBuffer { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests;
