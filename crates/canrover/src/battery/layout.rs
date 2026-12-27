//! Bounded comparison view for a chosen decoded revision header.
//! A device never submits a decoded revision to the raw telemetry route.
use super::{LIMIT, Sample, Signal};
use crate::{BatteryEvidence, Rejection, Rejection::Format};
use std::collections::BTreeMap;

/// Dense rows and exact-time sparse samples for the same source batch.
#[derive(Debug)]
pub struct Layout<'a> {
    /// Rows in source time order. Only rows with dense samples are present.
    pub rows: Vec<DenseRow<'a>>,
    /// Samples whose indexes are outside the header, in acquisition order.
    pub sparse: Vec<&'a Sample>,
}

/// A row's column numbers refer to the supplied header, never catalogue order.
#[derive(Debug)]
pub struct DenseRow<'a> {
    /// First frame's offset, even when subsequent frames arrived later.
    pub offset_ms: u32,
    /// None means no sample. An explicit source null retains its quality
    /// in a present sample at this precise row and column.
    pub cells: Vec<Option<&'a Sample>>,
}

impl BatteryEvidence<'_> {
    /// Compare against a dense header of catalogue indexes. Pass an empty
    /// header to retain every sample in sparse form.
    /// # Errors
    /// Rejects unknown or duplicate indexes, dense on-change samples,
    /// conflicting cells and layouts above 1,200 total cells and sparse samples.
    pub fn layout(&self, header: &[u16]) -> Result<Layout<'_>, Rejection> {
        let mut columns = BTreeMap::new();
        for (column, &index) in header.iter().enumerate() {
            if Signal::lookup(index).is_none() || columns.insert(index, column).is_some() {
                return Err(Format);
            }
        }
        let mut rows = Vec::new();
        let mut sparse = Vec::new();
        let mut current = None;
        let mut remaining = LIMIT;
        for sample in self.samples() {
            let Some(&column) = columns.get(&sample.signal.index) else {
                remaining = remaining.checked_sub(1).ok_or(Format)?;
                sparse.push(sample);
                continue;
            };
            let frame = self.frames().get(sample.frame).ok_or(Format)?;
            if frame.flags.unwrap_or_default() & 4 != 0 {
                return Err(Format);
            }
            if current != Some(sample.row) {
                remaining = remaining.checked_sub(header.len()).ok_or(Format)?;
                rows.push(DenseRow {
                    offset_ms: sample.row_offset_ms,
                    cells: vec![None; header.len()],
                });
                current = Some(sample.row);
            }
            let cell = rows
                .last_mut()
                .and_then(|row| row.cells.get_mut(column))
                .ok_or(Format)?;
            if cell.replace(sample).is_some() {
                return Err(Format);
            }
        }
        Ok(Layout { rows, sparse })
    }
}
