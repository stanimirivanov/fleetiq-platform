use super::{BTreeSet, Cursor};

pub(super) fn validate(caps: u32, buses: [u8; 2], fields: &[(u8, &[u8])]) -> Option<()> {
    let mut profiles = BTreeSet::new();
    let mut covered = [false; 2];
    for &(tag, v) in fields {
        if tag != 0x83 {
            continue;
        }
        let [bus, flags, high, low, rest @ ..] = v else {
            return None;
        };
        let format = u16::from_be_bytes([*high, *low]);
        let parent = *buses.get(usize::from(*bus))?;
        if parent == 0 || format == 0 || v.len() != 26 || !profiles.insert((*bus, format)) {
            return None;
        }
        *covered.get_mut(usize::from(*bus))? = true;
        if matches!(format, 1 | 2) {
            profile(caps, parent, format, *flags, Cursor(rest))?;
        }
    }
    if caps & 0x80000 == 0 {
        return profiles.is_empty().then_some(());
    }
    (!profiles.is_empty() && covered == buses.map(|formats| formats != 0)).then_some(())
}

fn profile(caps: u32, parent: u8, format: u16, flags: u8, mut input: Cursor<'_>) -> Option<()> {
    let [
        1..=3,
        1..=7,
        actions @ 1..=31,
        modes @ 0..=7,
        rules @ 1..=255,
        mixed,
    ] = input.array()?
    else {
        return None;
    };
    let size = u16::from_be_bytes(input.array()?);
    let slots = u16::from_be_bytes(input.array()?);
    let native = format == 1;
    let change = actions & 0x0c != 0;
    let timed = actions & 0x0e != 0;
    if flags > 7
        || mixed > rules
        || (mixed != 0) != change
        || (actions & 8 != 0 && parent & 2 == 0)
        || (modes & 1 != 0 && actions & 2 == 0)
        || timed != (slots != 0)
        || timed != (modes & 6 != 0)
        || (!timed && flags & 2 != 0)
    {
        return None;
    }
    if native {
        if rules > 80
            || mixed > 60
            || !(40..=1000).contains(&size)
            || actions & 0x18 != 0
            || modes & 2 != 0
        {
            return None;
        }
    } else if flags & 4 != 0 || rules > 124 || !(14..=1005).contains(&size) {
        return None;
    }
    if flags & 1 != 0 {
        let required = if native { 0x4d0 } else { 0x0001_80d0 };
        if caps & required != required
            || (actions & 16 != 0 && caps & 0x0002_0000 == 0)
            || (modes & 2 != 0 && caps & 0x0004_0000 == 0)
        {
            return None;
        }
    }
    grid(&mut input, false)?;
    if change {
        grid(&mut input, native)
    } else {
        (input.0 == [0; 6]).then_some(())
    }
}

fn grid(input: &mut Cursor<'_>, native_keepalive: bool) -> Option<()> {
    let low = u16::from_be_bytes(input.array()?);
    let high = u16::from_be_bytes(input.array()?);
    let step = u16::from_be_bytes(input.array()?);
    (low > 0
        && high >= low
        && step > 0
        && (high - low).is_multiple_of(step)
        && (high != low || step == 1)
        && (!native_keepalive || (low >= 10 && high <= 3600)))
        .then_some(())
}
