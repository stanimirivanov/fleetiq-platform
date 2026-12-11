//! Shared completion and validation for metadata keyset pages.

use std::{collections::HashMap, error::Error, fmt};

/// Ordered lookahead rows did not satisfy the authorized page request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidMetadataPage {
    /// The adapter returned more than the page limit plus one row.
    TooManyRows {
        /// Maximum permitted row count, including lookahead.
        maximum: usize,
        /// Number of rows supplied by the adapter.
        actual: usize,
    },
    /// A row key was at or before the exclusive cursor or the preceding key.
    NonAdvancingKey,
    /// Storage evidence names a predecessor other than the actual prior key.
    PredecessorMismatch,
    /// A definition key was outside the requested namespace or identity.
    OutsideDefinitionScope,
}

impl fmt::Display for InvalidMetadataPage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyRows { maximum, actual } => write!(
                formatter,
                "metadata adapter returned {actual} rows, exceeding the lookahead bound of {maximum}"
            ),
            Self::NonAdvancingKey => formatter.write_str("metadata page key did not advance"),
            Self::PredecessorMismatch => {
                formatter.write_str("metadata page predecessor did not match the previous key")
            }
            Self::OutsideDefinitionScope => {
                formatter.write_str("definition page key is outside the requested scope")
            }
        }
    }
}

impl Error for InvalidMetadataPage {}

/// Bounded lookahead rows supplied by a metadata read adapter.
///
/// Metadata validates these rows against the actual query before making a page.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LookaheadRows<Entry, Key>(RowOrder<Entry, Key>);

#[derive(Clone, Debug, Eq, PartialEq)]
enum RowOrder<Entry, Key> {
    ByteOrder(Vec<Entry>),
    StorageOrder(Vec<LookaheadRow<Entry, Key>>),
}

impl<Entry, Key> LookaheadRows<Entry, Key> {
    /// Supplies rows whose text keys use UTF-8 byte order.
    ///
    /// Metadata compares their keys directly, including against the exclusive
    /// request cursor.
    pub fn in_byte_order(entries: Vec<Entry>) -> Self {
        Self(RowOrder::ByteOrder(entries))
    }

    /// Supplies rows with predecessor evidence in the adapter's storage order.
    ///
    /// Use this when text comparison follows the storage engine's collation.
    /// Each row's predecessor and advancement must come from the same bounded
    /// read and ordering as the returned rows.
    pub fn in_storage_order(rows: Vec<LookaheadRow<Entry, Key>>) -> Self {
        Self(RowOrder::StorageOrder(rows))
    }
}

/// One lookahead entry with its predecessor in storage order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LookaheadRow<Entry, Key> {
    entry: Entry,
    predecessor: Option<Key>,
    advances: bool,
}

impl<Entry, Key> LookaheadRow<Entry, Key> {
    /// Supplies the preceding key and a strict comparison under storage order.
    ///
    /// The first row uses the request cursor as its predecessor when present.
    /// A row without a predecessor advances by definition.
    pub const fn new(entry: Entry, predecessor: Option<Key>, advances: bool) -> Self {
        Self {
            entry,
            predecessor,
            advances,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct KeysetPage<Entry, Key> {
    entries: Vec<Entry>,
    next: Option<Key>,
}

impl<Entry, Key: Clone + Eq> KeysetPage<Entry, Key> {
    pub(crate) fn complete<Ordinal: Copy + Ord>(
        limit: u8,
        after: Option<&Key>,
        rows: LookaheadRows<Entry, Key>,
        key_for: impl Fn(&Entry) -> Result<&Key, InvalidMetadataPage>,
        sort_key: impl Fn(&Key) -> (&str, Ordinal),
    ) -> Result<Self, InvalidMetadataPage> {
        let limit = usize::from(limit);
        let maximum = limit + 1;
        let actual = match &rows.0 {
            RowOrder::ByteOrder(entries) => entries.len(),
            RowOrder::StorageOrder(rows) => rows.len(),
        };
        if actual > maximum {
            return Err(InvalidMetadataPage::TooManyRows { maximum, actual });
        }

        let mut previous = after;
        let mut entries = match rows.0 {
            RowOrder::ByteOrder(entries) => {
                for entry in &entries {
                    let key = key_for(entry)?;
                    if previous.is_some_and(|previous| sort_key(previous) >= sort_key(key)) {
                        return Err(InvalidMetadataPage::NonAdvancingKey);
                    }
                    previous = Some(key);
                }
                entries
            }
            RowOrder::StorageOrder(rows) => {
                // SQL compares collation order. Within each ID, ordinals must
                // advance even if the storage witness claims they already do.
                let mut last_ordinal_by_id: HashMap<_, _> =
                    after.into_iter().map(&sort_key).collect();
                for row in &rows {
                    let key = key_for(&row.entry)?;
                    if row.predecessor.as_ref() != previous {
                        return Err(InvalidMetadataPage::PredecessorMismatch);
                    }
                    let (id, ordinal) = sort_key(key);
                    if !row.advances
                        || last_ordinal_by_id
                            .insert(id, ordinal)
                            .is_some_and(|previous| previous >= ordinal)
                    {
                        return Err(InvalidMetadataPage::NonAdvancingKey);
                    }
                    previous = Some(key);
                }
                rows.into_iter().map(|row| row.entry).collect()
            }
        };

        let next = if entries.len() > limit {
            entries.truncate(limit);
            entries.last().map(key_for).transpose()?.cloned()
        } else {
            None
        };
        Ok(Self { entries, next })
    }

    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) const fn next(&self) -> Option<&Key> {
        self.next.as_ref()
    }
}
