//! Descriptors as texts, such as `O:BAD:(A;;GA;;;WD)`: an owner, a group, and two lists of rights. Each entry of a
//! list has its kind, its flags, the rights, two parts for directories of accounts, and an account.
use super::*;

const RELATIVE_HEADER: usize = 20;

/// The accounts that have names of two letters, except for those of a domain.
fn account(name: &str) -> Option<(u8, &'static [u32])> {
    Some(match name {
        "WD" => (1, &[0]),
        "CO" => (3, &[0]),
        "CG" => (3, &[1]),
        "OW" => (3, &[4]),
        "NU" => (5, &[2]),
        "IU" => (5, &[4]),
        "SU" => (5, &[6]),
        "AN" => (5, &[7]),
        "AU" => (5, &[11]),
        "RC" => (5, &[12]),
        "SY" => (5, &[18]),
        "LS" => (5, &[19]),
        "NS" => (5, &[20]),
        "BA" => (5, &[32, 544]),
        "BU" => (5, &[32, 545]),
        "BG" => (5, &[32, 546]),
        "PU" => (5, &[32, 547]),
        "AC" => (15, &[2, 1]),
        "LW" => (16, &[0x1000]),
        "ME" => (16, &[0x2000]),
        "HI" => (16, &[0x3000]),
        "SI" => (16, &[0x4000]),
        _ => return None,
    })
}
fn number(text: &str) -> Option<u32> {
    match text.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}
pub fn sid(text: &str) -> Option<Vec<u8>> {
    let (authority, numbers) = match text.strip_prefix("S-1-") {
        Some(rest) => {
            let mut parts = rest.split('-');
            let authority = u64::from(number(parts.next()?)?).to_be_bytes();
            (authority[2..].try_into().unwrap(), parts.map(number).collect::<Option<Vec<u32>>>()?)
        }
        None => {
            let (authority, numbers) = account(text)?;
            ([0, 0, 0, 0, 0, authority], numbers.to_vec())
        }
    };
    if numbers.is_empty() || numbers.len() > MOST_NUMBERS.into() {
        return None;
    }
    let mut out = vec![0; sid_len(numbers.len() as u8)];
    unsafe { write_sid(out.as_mut_ptr(), authority, &numbers) };
    Some(out)
}
/// Adds up names of two letters.
fn names(text: &str, known: &[(&str, u32)]) -> Option<u32> {
    if !text.is_ascii() || text.len() % 2 != 0 {
        return None;
    }
    let value = |i: usize| known.iter().find(|(name, _)| *name == &text[i..i + 2]).map(|(_, value)| *value);
    (0..text.len()).step_by(2).try_fold(0, |all, i| Some(all | value(i)?))
}
fn rights(text: &str) -> Option<u32> {
    const RIGHTS: [(&str, u32); 27] = [
        ("GA", 0x1000_0000), ("GX", 0x2000_0000), ("GW", 0x4000_0000), ("GR", 0x8000_0000),
        ("SD", 0x1_0000), ("RC", 0x2_0000), ("WD", 0x4_0000), ("WO", 0x8_0000),
        ("CC", 0x1), ("DC", 0x2), ("LC", 0x4), ("SW", 0x8), ("RP", 0x10), ("WP", 0x20), ("DT", 0x40), ("LO", 0x80), ("CR", 0x100),
        ("FA", 0x1f_01ff), ("FR", 0x12_0089), ("FW", 0x12_0116), ("FX", 0x12_00a0),
        ("KA", 0xf_003f), ("KR", 0x2_0019), ("KW", 0x2_0006),
        // What programs with a lower level may not do
        ("NW", 0x1), ("NR", 0x2), ("NX", 0x4),
    ];
    if text.starts_with(|c: char| c.is_ascii_digit()) { number(text) } else { names(text, &RIGHTS) }
}
fn entry(text: &str) -> Option<Vec<u8>> {
    const FLAGS: [(&str, u32); 7] =
        [("OI", 0x1), ("CI", 0x2), ("NP", 0x4), ("IO", 0x8), ("ID", 0x10), ("SA", 0x40), ("FA", 0x80)];
    let parts: Vec<&str> = text.split(';').map(str::trim).collect();
    let [kind, flags, allowed, "", "", who] = parts[..] else { return None };
    let kind = match kind {
        "A" => 0,
        "D" => 1,
        "AU" => 2,
        "AL" => 3,
        "ML" => 0x11, // the level that a program needs
        _ => return None,
    };
    let who = sid(who)?;
    Some(ace(kind, names(flags, &FLAGS)? as u8, rights(allowed)?, &who))
}
/// One entry of a list.
pub fn ace(kind: u8, flags: u8, rights: u32, who: &[u8]) -> Vec<u8> {
    let mut out = vec![kind, flags];
    out.extend(((8 + who.len()) as u16).to_le_bytes());
    out.extend(rights.to_le_bytes());
    out.extend(who);
    out
}
/// A list with these entries, unless it is too long.
pub fn acl(count: u16, entries: Vec<u8>) -> Option<Vec<u8>> {
    let size = u16::try_from(size_of::<Acl>() + entries.len()).ok()?;
    let mut out = vec![2, 0];
    [size, count, 0].iter().for_each(|n| out.extend(n.to_le_bytes()));
    out.extend(entries);
    Some(out)
}
/// A descriptor with offsets of the owner, the group, the list of who is watched and the list of who may do what.
pub fn descriptor(control: u16, parts: &[Option<Vec<u8>>; 4]) -> Vec<u8> {
    let mut out = vec![REVISION, 0];
    out.extend(control.to_le_bytes());
    out.resize(RELATIVE_HEADER, 0);
    for (i, part) in parts.iter().enumerate() {
        let Some(part) = part else { continue };
        let offset = out.len() as u32;
        out[4 + i * 4..8 + i * 4].copy_from_slice(&offset.to_le_bytes());
        out.extend(part);
    }
    out
}
/// Reads a list, and the flags before it that go into the descriptor. Those of the second list are one bit higher.
fn list(text: &str, shift: u32) -> Option<(Vec<u8>, u16)> {
    let start = text.find('(').unwrap_or(text.len());
    let (mut flags, mut rest) = (text[..start].trim(), text[start..].trim());
    let mut control = 0;
    while !flags.is_empty() {
        let (name, flag) = [("AR", 0x100), ("AI", 0x400), ("P", 0x1000)].into_iter().find(|(n, _)| flags.starts_with(n))?;
        control |= flag << shift;
        flags = flags[name.len()..].trim_start();
    }
    let (mut entries, mut count) = (Vec::new(), 0u16);
    while !rest.is_empty() {
        let end = rest.find(')')?;
        entries.extend(entry(rest[..end].strip_prefix('(')?)?);
        count += 1;
        rest = rest[end + 1..].trim_start();
    }
    Some((acl(count, entries)?, control))
}

/// Returns a descriptor with offsets instead of pointers. None if anything in the text is unknown, because a
/// descriptor without it would allow something else.
pub fn parse(text: &str) -> Option<Vec<u8>> {
    // The parts start with a letter and a colon, which appear nowhere else.
    let colons: Vec<usize> = text.match_indices(':').map(|(at, _)| at).collect();
    let before = colons.first().map_or(text, |at| &text[..at.saturating_sub(1)]);
    if !before.trim().is_empty() {
        return None;
    }
    let mut parts: [Option<Vec<u8>>; 4] = Default::default();
    let mut control = SELF_RELATIVE;
    for (i, at) in colons.iter().enumerate() {
        let end = colons.get(i + 1).map_or(text.len(), |next| next - 1);
        let (name, value) = (text.get(at.checked_sub(1)?..*at)?, text.get(at + 1..end)?.trim());
        let (place, part) = match name {
            "O" => (0, sid(value)?),
            "G" => (1, sid(value)?),
            "S" | "D" => {
                let is_sacl = name == "S";
                let (list, flags) = list(value, is_sacl as u32)?;
                control |= flags | if is_sacl { SACL_PRESENT } else { DACL_PRESENT };
                (if is_sacl { 2 } else { 3 }, list)
            }
            _ => return None,
        };
        if parts[place].replace(part).is_some() {
            return None;
        }
    }
    Some(descriptor(control, &parts))
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn descriptors_from_texts() {
        // The lowest level, as crash reporters use it for their pipes
        let low = parse("S:(ML;;;;;S-1-16-0)").unwrap();
        assert_eq!(low[..20], [1, 0, 0x10, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(low[20..28], [2, 0, 28, 0, 1, 0, 0, 0]);
        assert_eq!(low[28..], [0x11, 0, 20, 0, 0, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 16, 0, 0, 0, 0]);
        let all = parse("O:BAG:SY D:PAI(A;OICI;GA;;;WD)(D;;0x3;;;S-1-5-32-546)S:AR(AU;SAFA;FA;;;AU)").unwrap();
        assert_eq!(all[2..4], (0x8000u16 | 0x10 | 4 | 0x1400 | 0x200).to_le_bytes());
        assert!(all[4..20].chunks(4).all(|offset| offset[0] >= 20));
        assert_eq!(parse("").unwrap().len(), 20);
        for wrong in ["invalid", "D:(A;;GA;;;??)", "D:(A;;GA;;;WD", "D:(Q;;GA;;;WD)", "D:(A;;GX1;;;WD)", "D:D:", "X:", "abO:BA", "O:", ":"] {
            assert!(parse(wrong).is_none(), "{wrong}");
        }
    }
}
