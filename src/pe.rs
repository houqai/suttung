//! PE32+ header parsing. Works on the raw file; every read is bounds-checked.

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

pub fn parse(d: &[u8]) -> Result<Pe, String> {
    if d.get(..2) != Some(b"MZ") {
        return Err("not a Windows executable (no MZ header)".into());
    }
    let nt = u32_at(d, 0x3c)?;
    if &bytes::<4>(d, nt)? != b"PE\0\0" {
        return Err("no PE signature".into());
    }
    let machine = u16_at(d, nt + 4)?;
    if machine != 0x8664 {
        return Err(format!("unsupported machine {machine:#x}, only x64 (0x8664) works"));
    }
    let is_dll = u16_at(d, nt + 22)? & 0x2000 != 0;
    let opt = nt + 24;
    if u16_at(d, opt)? != 0x20b {
        return Err("not a PE32+ image".into());
    }

    let mut dirs = [(0, 0); 16];
    let dir_count = u32_at(d, opt + 108)?.min(16);
    for (i, dir) in dirs.iter_mut().enumerate().take(dir_count) {
        *dir = (u32_at(d, opt + 112 + i * 8)?, u32_at(d, opt + 116 + i * 8)?);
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
        image_base: u64::from_le_bytes(bytes(d, opt + 24)?) as usize,
        image_size: u32_at(d, opt + 56)?,
        headers_size: u32_at(d, opt + 60)?,
        stack_size: u64::from_le_bytes(bytes(d, opt + 72)?) as usize,
        dirs,
        sections,
    })
}
