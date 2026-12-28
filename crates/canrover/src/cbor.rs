//! Deterministic FMS CBOR. Keep encoded spans so extensions never pass
//! through a lossy value or a second encoder.
pub(super) const MAX_BYTES: usize = 16_384;
const MAX_DEPTH: u8 = 8;

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(bytes)
    }

    fn byte(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }

    fn argument(&mut self, info: u8) -> Option<u64> {
        let (n, min) = match info {
            0..=23 => return Some(u64::from(info)),
            24 => (1, 24),
            25 => (2, 256),
            26 => (4, 65_536),
            27 => (8, 1 << 32),
            _ => return None,
        };
        let value = self
            .take(n)?
            .iter()
            .fold(0_u64, |v, b| (v << 8) | u64::from(*b));
        (value >= min).then_some(value)
    }

    fn head(&mut self, major: u8) -> Option<u64> {
        let first = self.byte()?;
        (first >> 5 == major).then_some(())?;
        self.argument(first & 31)
    }

    fn text(&mut self) -> Option<&'a str> {
        let n = usize::try_from(self.head(3)?).ok()?;
        let text = std::str::from_utf8(self.take(n)?).ok()?;
        (!text.chars().any(char::is_control)).then_some(text)
    }

    fn value(&mut self, depth: u8) -> Option<()> {
        let first = *self.0.first()?;
        let major = first >> 5;
        match major {
            0 | 1 => {
                self.head(major)?;
            }
            2 => {
                let n = usize::try_from(self.head(2)?).ok()?;
                self.take(n)?;
            }
            3 => {
                self.text()?;
            }
            4 if depth < MAX_DEPTH => {
                for _ in 0..self.head(4)? {
                    self.value(depth + 1)?;
                }
            }
            5 if depth < MAX_DEPTH => self.map(depth, |_| {})?,
            7 if matches!(first, 0xf4..=0xf6) => {
                self.byte()?;
            }
            7 if matches!(first, 0xf9..=0xfb) => {
                self.byte()?;
                let preferred = match first {
                    0xf9 => u16::from_be_bytes(self.take(2)?.try_into().ok()?) & 0x7c00 != 0x7c00,
                    0xfa => {
                        let value = f32::from_be_bytes(self.take(4)?.try_into().ok()?);
                        value.is_finite() && !fits_narrower(f64::from(value), 15, 10)
                    }
                    _ => {
                        let value = f64::from_be_bytes(self.take(8)?.try_into().ok()?);
                        value.is_finite() && !fits_narrower(value, 127, 23)
                    }
                };
                preferred.then_some(())?;
            }
            _ => return None,
        }
        Some(())
    }

    fn map(&mut self, depth: u8, mut visit: impl FnMut(Pair<'a>)) -> Option<()> {
        let mut previous = None;
        for _ in 0..self.head(5)? {
            #[cfg(not(target_arch = "wasm32"))]
            let start = self.0;
            let name = self.text()?;
            if !name.is_ascii() || name.is_empty() {
                return None;
            }
            // Preferred text headers increase with length. Strict order
            // also excludes duplicates, including in extension maps.
            let order = (name.len(), name);
            if previous.is_some_and(|last| last >= order) {
                return None;
            }
            previous = Some(order);
            let value = self.0;
            self.value(depth + 1)?;
            visit(Pair {
                name,
                value: value.get(..value.len() - self.0.len())?,
                #[cfg(not(target_arch = "wasm32"))]
                encoded: start.get(..start.len() - self.0.len())?,
            });
        }
        Some(())
    }
}

// For finite IEEE binary values, both the highest and lowest set bits
// must fit. Subnormal results lose one fraction bit per exponent step
// below the minimum normal exponent. Widening f32 to f64 is exact.
fn fits_narrower(value: f64, bias: i32, fraction_bits: i32) -> bool {
    if value == 0.0 {
        return true;
    }
    let magnitude = value.abs().to_bits();
    let [high, low, ..] = magnitude.to_be_bytes();
    let exponent = i32::from(u16::from_be_bytes([high, low]) >> 4) - 1023;
    let lost = (1 - bias - exponent).max(0);
    exponent <= bias
        && lost <= fraction_bits
        && i64::from(magnitude.trailing_zeros()) >= i64::from(52 - fraction_bits + lost)
}

struct Pair<'a> {
    name: &'a str,
    value: &'a [u8],
    #[cfg(not(target_arch = "wasm32"))]
    encoded: &'a [u8],
}

pub(super) struct Map<'a>(Vec<Pair<'a>>);

impl<'a> Map<'a> {
    pub(super) fn publication(bytes: &'a [u8]) -> Option<Self> {
        let map = Self::parse(bytes)?;
        if map.get("tp").is_some() {
            map.unsigned("tp")?;
        }
        matches!(map.get("h"), None | Some([0xf4 | 0xf5])).then_some(map)
    }

    pub(super) fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() > MAX_BYTES {
            return None;
        }
        let mut input = Cursor(bytes);
        let mut pairs = Vec::new();
        input.map(0, |pair| pairs.push(pair))?;
        input.0.is_empty().then_some(Self(pairs))
    }

    // A non-map cannot name another record. For a truncated map, inspect
    // complete pairs only when they account for every byte after the head.
    // A key-order error, duplicate or unread suffix can hide a contradiction.
    // This evidence may veto quarantine but can never establish acceptance.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn readable_prefix(bytes: &'a [u8]) -> Option<Self> {
        if *bytes.first()? >> 5 != 5 {
            return Some(Self(Vec::new()));
        }
        let mut body = Cursor(bytes);
        body.head(5)?;
        let mut pairs = Vec::new();
        let _complete = Cursor(bytes).map(0, |pair| pairs.push(pair));
        let read: usize = pairs.iter().map(|pair| pair.encoded.len()).sum();
        (read == body.0.len()).then_some(Self(pairs))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn retain(&mut self, names: &[&str]) {
        self.0.retain(|pair| names.contains(&pair.name));
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn stable_pairs(&self) -> impl Iterator<Item = &'a [u8]> {
        self.0
            .iter()
            .filter(|pair| !matches!(pair.name, "tp" | "h"))
            .map(|pair| pair.encoded)
    }

    pub(super) fn get(&self, name: &str) -> Option<&'a [u8]> {
        self.0.iter().find(|p| p.name == name).map(|p| p.value)
    }

    pub(super) fn text(&self, name: &str) -> Option<&'a str> {
        Cursor(self.get(name)?).text()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn binary(&self, name: &str) -> Option<&'a [u8]> {
        binary(self.get(name)?)
    }

    pub(super) fn number(&self, name: &str) -> Option<u32> {
        u32::try_from(Cursor(self.get(name)?).head(0)?).ok()
    }

    pub(super) fn unsigned(&self, name: &str) -> Option<u64> {
        Cursor(self.get(name)?).head(0)
    }

    pub(super) fn version(&self) -> Option<()> {
        let [0x82, 1, minor @ ..] = self.get("pv")? else {
            return None;
        };
        Cursor(minor).head(0)?;
        Some(())
    }
}

// Check the v1 queue boundary, never project a stored body as a record.
// Even a non-map (the independent example is an empty array) is valid.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn single_body(bytes: &[u8]) -> bool {
    let mut input = Cursor(bytes);
    input.value(0).is_some() && input.0.is_empty()
}

// These are subspans of an already checked, deterministic publication.
// Never reserve capacity from a wire count.
pub(super) fn array(bytes: &[u8]) -> Option<Vec<&[u8]>> {
    bounded_array(bytes, bytes.len())
}

pub(super) fn bounded_array(bytes: &[u8], limit: usize) -> Option<Vec<&[u8]>> {
    let mut input = Cursor(bytes);
    let count = usize::try_from(input.head(4)?).ok()?;
    if count > limit || count > input.0.len() {
        return None;
    }
    let mut items = Vec::new();
    for _ in 0..count {
        let start = input.0;
        input.value(0)?;
        items.push(start.get(..start.len() - input.0.len())?);
    }
    input.0.is_empty().then_some(items)
}

pub(super) fn text(bytes: &[u8]) -> Option<&str> {
    Cursor(bytes).text()
}

pub(super) fn number(bytes: &[u8]) -> Option<u32> {
    u32::try_from(Cursor(bytes).head(0)?).ok()
}

#[cfg(any(not(target_arch = "wasm32"), feature = "battery-catalogue"))]
pub(super) fn binary(bytes: &[u8]) -> Option<&[u8]> {
    let mut input = Cursor(bytes);
    let len = usize::try_from(input.head(2)?).ok()?;
    input.take(len)
}

// Compare bounded position fields only. The checked CBOR span remains
// authoritative, including its original precision and integer/float kind.
#[cfg(any(not(target_arch = "wasm32"), feature = "battery-catalogue"))]
pub(super) fn coordinate(bytes: &[u8]) -> Option<f64> {
    let (&tag, digits) = bytes.split_first()?;
    match tag {
        0x00..=0x1b => Some(f64::from(number(bytes)?)),
        0x20..=0x3b => Some(-1.0 - f64::from(u32::try_from(Cursor(bytes).head(1)?).ok()?)),
        0xf9 => {
            // The publication check already excluded infinities and NaNs.
            let bits = u16::from_be_bytes(digits.try_into().ok()?);
            let exponent = (bits >> 10) & 31;
            let fraction = bits & 1023;
            let magnitude = if exponent == 0 {
                f64::from(fraction) / 16_777_216.0
            } else {
                let power = f64::from_bits((u64::from(exponent) + 1023 - 15) << 52);
                power * (1.0 + f64::from(fraction) / 1024.0)
            };
            Some(if bits & 0x8000 == 0 {
                magnitude
            } else {
                -magnitude
            })
        }
        0xfa => Some(f64::from(f32::from_be_bytes(digits.try_into().ok()?))),
        0xfb => Some(f64::from_be_bytes(digits.try_into().ok()?)),
        _ => None,
    }
}
