//! Parsing of headers, both of PE32 (x86) and of PE32+ (x64). Works on the raw file; every read is bounds-checked.

pub const DIR_EXPORT: usize = 0;
pub const DIR_IMPORT: usize = 1;
pub const DIR_RESOURCE: usize = 2;
pub const DIR_EXCEPTION: usize = 3;
pub const DIR_RELOC: usize = 5;
pub const DIR_TLS: usize = 9;

pub const SCN_EXEC: u32 = 0x2000_0000;
pub const SCN_READ: u32 = 0x4000_0000;
pub const SCN_WRITE: u32 = 0x8000_0000;

#[derive(Debug)]
pub struct Section {
    pub rva: usize,
    pub virtual_size: usize,
    pub file_offset: usize,
    pub file_size: usize,
    pub flags: u32,
}

#[derive(Debug)]
pub struct Pe {
    pub is_dll: bool,
    /// It has windows, and is not a program for the command line.
    pub has_windows: bool,
    pub image_base: usize,
    pub entry_rva: usize,
    pub image_size: usize,
    pub headers_size: usize,
    pub stack_size: usize,
    /// (rva, size) pairs, indexed by the DIR_* constants.
    pub dirs: [(usize, usize); 16],
    pub sections: Vec<Section>,
}

fn bytes<const N: usize>(d: &[u8], off: usize) -> Result<[u8; N], String> {
    off.checked_add(N)
        .and_then(|end| d.get(off..end))
        .map(|s| s.try_into().unwrap())
        .ok_or_else(|| format!("truncated file at offset {off:#x}"))
}
fn u16_at(d: &[u8], off: usize) -> Result<u16, String> {
    bytes(d, off).map(u16::from_le_bytes)
}
fn u32_at(d: &[u8], off: usize) -> Result<usize, String> {
    bytes(d, off).map(|b| u32::from_le_bytes(b) as usize)
}

const X86: u16 = 0x14c;
const X64: u16 = 0x8664;
/// Whether the start of a file is that of a program or DLL of 32 bits.
pub fn is_32(d: &[u8]) -> bool {
    let machine = || u16_at(d, u32_at(d, 0x3c)? + 4);
    d.starts_with(b"MZ") && machine() == Ok(X86)
}

/// Only the kind that this process can run is valid.
pub fn parse(d: &[u8]) -> Result<Pe, String> {
    if d.get(..2) != Some(b"MZ") {
        return Err("not a Windows executable (no MZ header)".into());
    }
    let nt = u32_at(d, 0x3c)?;
    if &bytes::<4>(d, nt)? != b"PE\0\0" {
        return Err("no PE signature".into());
    }
    let machine = u16_at(d, nt + 4)?;
    let is_32 = narrow::is_on();
    match machine {
        X86 if is_32 => {}
        X64 if !is_32 => {}
        X86 | X64 => return Err(format!("it has {} bits, and the program does not", if is_32 { 64 } else { 32 })),
        _ => return Err(format!("unsupported machine {machine:#x}, only x86 (0x14c) and x64 (0x8664) work")),
    }
    let is_dll = u16_at(d, nt + 22)? & 0x2000 != 0;
    let opt = nt + 24;
    if u16_at(d, opt)? != if is_32 { 0x10b } else { 0x20b } {
        return Err("the headers do not fit the machine".into());
    }
    // Addresses and sizes of the program are as wide as its registers, which moves what follows them.
    let word = |off: usize| if is_32 { u32_at(d, off) } else { bytes(d, off).map(|b| u64::from_le_bytes(b) as usize) };
    let (base, list) = if is_32 { (28, 92) } else { (24, 108) };

    let mut dirs = [(0, 0); 16];
    let dir_count = u32_at(d, opt + list)?.min(16);
    for (i, dir) in dirs.iter_mut().enumerate().take(dir_count) {
        *dir = (u32_at(d, opt + list + 4 + i * 8)?, u32_at(d, opt + list + 8 + i * 8)?);
    }

    let table = opt + u16_at(d, nt + 20)? as usize;
    let mut sections = Vec::new();
    for i in 0..u16_at(d, nt + 6)? as usize {
        let s = table + i * 40;
        sections.push(Section {
            virtual_size: u32_at(d, s + 8)?,
            rva: u32_at(d, s + 12)?,
            file_size: u32_at(d, s + 16)?,
            file_offset: u32_at(d, s + 20)?,
            flags: u32_at(d, s + 36)? as u32,
        });
    }

    Ok(Pe {
        is_dll,
        has_windows: u16_at(d, opt + 68)? == 2,
        entry_rva: u32_at(d, opt + 16)?,
        image_base: word(opt + base)?,
        image_size: u32_at(d, opt + 56)?,
        headers_size: u32_at(d, opt + 60)?,
        stack_size: word(opt + 72)?,
        dirs,
        sections,
    })
}
