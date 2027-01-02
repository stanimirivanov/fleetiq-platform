use super::Cursor;

/// GPS evidence with independent time and explicit unavailable fields.
#[derive(Debug, Clone, Copy)]
pub struct Fix {
    /// Unix milliseconds.
    pub time_ms: u64,
    /// Signed ten-millionths of a degree.
    pub longitude: i32,
    /// Signed ten-millionths of a degree.
    pub latitude: i32,
    /// Height in millimetres.
    pub altitude_mm: Option<i32>,
    /// Speed in centimetres per second.
    pub speed_cm_s: Option<u16>,
    /// Course in hundredths of a degree.
    pub course: Option<u16>,
    /// Two or three dimensions.
    pub dimension: u8,
    /// Satellite count.
    pub satellites: Option<u8>,
    /// Horizontal dilution of precision in hundredths.
    pub hdop: Option<u16>,
}

pub(super) fn fix(value: &[u8]) -> Option<Fix> {
    let mut input = Cursor(value);
    let time_ms = u64::from_be_bytes(input.array()?);
    let longitude = i32::from_be_bytes(input.array()?);
    let latitude = i32::from_be_bytes(input.array()?);
    let altitude = i32::from_be_bytes(input.array()?);
    let speed = u16::from_be_bytes(input.array()?);
    let course = u16::from_be_bytes(input.array()?);
    let [dimension, satellites] = input.array()?;
    let hdop = u16::from_be_bytes(input.array()?);
    if !input.0.is_empty()
        || longitude.unsigned_abs() > 1_800_000_000
        || latitude.unsigned_abs() > 900_000_000
        || !matches!(dimension, 2 | 3)
        || (course >= 36000 && course != u16::MAX)
    {
        return None;
    }
    Some(Fix {
        time_ms,
        longitude,
        latitude,
        dimension,
        altitude_mm: (altitude != i32::MIN).then_some(altitude),
        speed_cm_s: (speed != u16::MAX).then_some(speed),
        course: (course != u16::MAX).then_some(course),
        satellites: (satellites != u8::MAX).then_some(satellites),
        hdop: (hdop != u16::MAX).then_some(hdop),
    })
}
