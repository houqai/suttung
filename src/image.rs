//! Maps a parsed PE into memory: sections, relocations, imports, page protection.
use crate::loader::{Symbol, Tls};
use crate::{pe, pe::Pe, sys};
use std::ffi::{c_char, c_void, CStr, CString};

const PAGE: usize = 0x1000;

pub struct Image {
    pub base: usize,
    pub size: usize,
}

fn page_up(n: usize) -> usize {
    (n + PAGE - 1) & !(PAGE - 1)
}

/// Memory for an image. Windows only puts them at multiples of 64 KB.
fn place(hint: usize, size: usize) -> Option<usize> {
    const STEP: usize = 0x1_0000;
    let writable = sys::PROT_READ | sys::PROT_WRITE;
    let base = sys::map_anon(hint, size, writable)?;
    if base % STEP == 0 {
        return Some(base);
    }
    // Take more than needed, and give back what is around the part with a good start.
    unsafe { sys::munmap(base as *mut c_void, size) };
    let start = sys::map_anon(hint, size + STEP, writable)?;
    let base = start.next_multiple_of(STEP);
    let (before, after) = (base - start, start + STEP - base);
    unsafe {
        if before > 0 {
            sys::munmap(start as *mut c_void, before);
        }
        if after > 0 {
            sys::munmap((base + size) as *mut c_void, after);
        }
    }
    Some(base)
}

impl Image {
    /// Checked RVA to pointer. Values may be unaligned, so callers use read/write_unaligned.
    fn ptr<T>(&self, rva: usize) -> Result<*mut T, String> {
        match rva.checked_add(size_of::<T>()) {
            Some(end) if end <= self.size => Ok((self.base + rva) as *mut T),
            _ => Err(format!("address {rva:#x} is outside the image")),
        }
    }
    pub fn read<T: Copy>(&self, rva: usize) -> Result<T, String> {
        self.ptr::<T>(rva).map(|p| unsafe { p.read_unaligned() })
    }
    pub fn write<T>(&self, rva: usize, v: T) -> Result<(), String> {
        self.ptr::<T>(rva).map(|p| unsafe { p.write_unaligned(v) })
    }
    /// A number as wide as an address of the program.
    fn read_word(&self, rva: usize) -> Result<usize, String> {
        if narrow::is_on() { self.read::<u32>(rva).map(|v| v as usize) } else { self.read(rva) }
    }
    fn write_word(&self, rva: usize, v: usize) -> Result<(), String> {
        if narrow::is_on() { self.write(rva, v as u32) } else { self.write(rva, v) }
    }
    pub fn string(&self, rva: usize) -> Result<String, String> {
        let start = self.ptr::<u8>(rva)?;
        let rest = unsafe { std::slice::from_raw_parts(start, self.size - rva) };
        CStr::from_bytes_until_nul(rest)
            .map(|s| s.to_string_lossy().into_owned())
            .map_err(|_| format!("unterminated string at {rva:#x}"))
    }

    /// Maps and relocates the image. All pages stay writable until `protect` is called.
    pub fn map(file: &[u8], pe: &Pe, use_preferred_base: bool) -> Result<Image, String> {
        let size = page_up(pe.image_size);
        if size == 0 {
            return Err("image size is zero".into());
        }
        let hint = if use_preferred_base { pe.image_base } else { 0 };
        let base = place(hint, size).ok_or("cannot allocate memory for the image")?;
        let img = Image { base, size };

        img.copy(file, 0, 0, pe.headers_size)?;
        for s in &pe.sections {
            // File data is padded to the file alignment; the padding is not part of the section.
            let n = if s.virtual_size == 0 { s.file_size } else { s.file_size.min(s.virtual_size) };
            img.copy(file, s.file_offset, s.rva, n)?;
        }
        img.relocate(pe)?;
        Ok(img)
    }

    fn copy(&self, file: &[u8], from: usize, rva: usize, n: usize) -> Result<(), String> {
        let src = from
            .checked_add(n)
            .and_then(|end| file.get(from..end))
            .ok_or("section data is outside the file")?;
        if rva.checked_add(n).is_none_or(|end| end > self.size) {
            return Err("section is outside the image".into());
        }
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), (self.base + rva) as *mut u8, n) };
        Ok(())
    }

    fn relocate(&self, pe: &Pe) -> Result<(), String> {
        let delta = self.base.wrapping_sub(pe.image_base);
        if delta == 0 {
            return Ok(());
        }
        let (start, len) = pe.dirs[pe::DIR_RELOC];
        if len == 0 {
            return Err(format!("cannot map at {:#x} and the image has no relocations", pe.image_base));
        }
        let mut block = start;
        while block + 8 <= start + len {
            let page = self.read::<u32>(block)? as usize;
            let block_len = self.read::<u32>(block + 4)? as usize;
            if block_len < 8 {
                break;
            }
            for entry in (block + 8..block + block_len).step_by(2) {
                let e = self.read::<u16>(entry)? as usize;
                let target = page + (e & 0xfff);
                match e >> 12 {
                    0 => {} // padding
                    3 if narrow::is_on() => self.write(target, self.read::<u32>(target)?.wrapping_add(delta as u32))?,
                    10 => self.write(target, self.read::<usize>(target)?.wrapping_add(delta))?,
                    kind => return Err(format!("unsupported relocation type {kind}")),
                }
            }
            block += block_len;
        }
        Ok(())
    }

    pub fn bind_imports(&self, pe: &Pe, resolve: fn(&str, Symbol) -> Option<usize>) -> Result<(), String> {
        let (mut desc, len) = pe.dirs[pe::DIR_IMPORT];
        if len == 0 {
            return Ok(());
        }
        let mut missing: Vec<(usize, String)> = Vec::new();
        let word = narrow::types::size::<usize>();
        loop {
            let lookup = self.read::<u32>(desc)? as usize;
            let name = self.read::<u32>(desc + 12)? as usize;
            let iat = self.read::<u32>(desc + 16)? as usize;
            if name == 0 || iat == 0 {
                break;
            }
            let dll = self.string(name)?;
            let lookup = if lookup == 0 { iat } else { lookup };
            for i in 0.. {
                let entry = self.read_word(lookup + i * word)?;
                if entry == 0 {
                    break;
                }
                let slot = iat + i * word;
                let by_ordinal = entry >> (word * 8 - 1) == 1;
                let text = if by_ordinal {
                    format!("#{}", entry as u16)
                } else {
                    // The name follows a 2-byte hint.
                    self.string((entry as u32 & 0x7fff_ffff) as usize + 2)?
                };
                let symbol = if by_ordinal { Symbol::Ordinal(entry as u16) } else { Symbol::Name(&text) };
                match resolve(&dll, symbol) {
                    Some(f) => self.write_word(slot, f)?,
                    None => missing.push((slot, format!("{dll}!{text}"))),
                }
            }
            desc += 20;
        }
        self.bind_missing(&missing)
    }

    /// Programs often import functions they never call. So a missing import is
    /// not an error until it is called: it gets a stub that reports its name.
    fn bind_missing(&self, missing: &[(usize, String)]) -> Result<(), String> {
        const STUB: usize = 32;
        if missing.is_empty() {
            return Ok(());
        }
        if std::env::var_os("SUTTUNG_MISSING").is_some() {
            missing.iter().for_each(|(_, name)| eprintln!("suttung: missing {name}"));
        }
        if narrow::is_on() {
            return missing.iter().try_for_each(|(slot, name)| self.write_word(*slot, missing_slot(name)));
        }
        let size = page_up(missing.len() * STUB);
        let code = sys::map_anon(0, size, sys::PROT_READ | sys::PROT_WRITE).ok_or("cannot allocate stubs")?;
        for (i, (slot, name)) in missing.iter().enumerate() {
            let stub = missing_stub(name);
            let at = code + i * STUB;
            unsafe { std::ptr::copy_nonoverlapping(stub.as_ptr(), at as *mut u8, stub.len()) };
            self.write(*slot, at)?;
        }
        set_protection(code, size, sys::PROT_READ | sys::PROT_EXEC)
    }

    pub fn protect(&self, pe: &Pe) -> Result<(), String> {
        for s in &pe.sections {
            // As in `map`. Godot puts a whole game into a section that is only a few bytes long in memory.
            let len = page_up(if s.virtual_size == 0 { s.file_size } else { s.virtual_size });
            if len == 0 {
                continue;
            }
            if s.rva % PAGE != 0 || s.rva + len > self.size {
                return Err("badly aligned section".into());
            }
            let mut prot = sys::PROT_NONE;
            for (flag, p) in [
                (pe::SCN_READ, sys::PROT_READ),
                (pe::SCN_WRITE, sys::PROT_WRITE),
                (pe::SCN_EXEC, sys::PROT_EXEC),
            ] {
                if s.flags & flag != 0 {
                    prot |= p;
                }
            }
            // The DLLs of a big game have 300 MB of code, and much of it never runs.
            const WORTH_IT: usize = 0x4_0000;
            if prot & sys::PROT_WRITE == 0 && len >= WORTH_IT && !narrow::is_on() {
                sys::move_to_file(self.base + s.rva, len);
            }
            set_protection(self.base + s.rva, len, prot)?;
        }
        Ok(())
    }

    /// Reads the TLS directory.
    pub fn tls(&self, pe: &Pe) -> Result<Option<Tls>, String> {
        let (dir, size) = pe.dirs[pe::DIR_TLS];
        if size == 0 {
            return Ok(None);
        }
        // The directory holds absolute addresses, already relocated.
        let rva = |va: usize| va.wrapping_sub(self.base);
        let word = narrow::types::size::<usize>();
        let start = self.read_word(dir)?;
        let end = self.read_word(dir + word)?;
        let index = self.read_word(dir + 2 * word)?;
        let callbacks = self.read_word(dir + 3 * word)?;
        let zero_fill = self.read::<u32>(dir + 4 * word)? as usize;

        let len = end.checked_sub(start).ok_or("bad TLS directory")?;
        if len > 0 && rva(start).checked_add(len).is_none_or(|end| end > self.size) {
            return Err("TLS data is outside the image".into());
        }
        self.ptr::<u32>(rva(index))?;
        let mut list = Vec::new();
        while callbacks != 0 {
            match self.read_word(rva(callbacks) + list.len() * word)? {
                0 => break,
                f => list.push(f),
            }
        }
        Ok(Some(Tls { start, len, zero_fill, callbacks: list, index_at: index }))
    }
}

fn set_protection(at: usize, len: usize, prot: i32) -> Result<(), String> {
    match unsafe { sys::mprotect(at as *mut c_void, len, prot) } {
        0 => Ok(()),
        _ => Err(format!("mprotect failed: {}", std::io::Error::last_os_error())),
    }
}

/// The same for programs of 32 bits.
pub fn missing_slot(name: &str) -> usize {
    unsafe extern "sysv64" fn report(name: usize, _: *const u32) -> u64 {
        missing_import(name as *const c_char)
    }
    let name = CString::new(name).unwrap().into_raw(); // lives as long as the process
    narrow::Slot { adapter: report, target: name as usize, pop: 0, is_float: 0 }.publish()
}
/// Code that reports a function when it is called.
pub fn missing_stub(name: &str) -> Vec<u8> {
    let name = CString::new(name).unwrap().into_raw(); // lives as long as the process
    let mut stub = Vec::new();
    stub.extend([0x48, 0xb9]); // mov rcx, name
    stub.extend((name as usize).to_le_bytes());
    stub.extend([0x48, 0xb8]); // mov rax, missing_import
    stub.extend((missing_import as *const () as usize).to_le_bytes());
    stub.extend([0xff, 0xe0]); // jmp rax
    stub
}
/// Ends the program. With `SUTTUNG_MISSING=survive` it goes on with the result 0, which shows in one run what else is missing.
pub unsafe extern "win64" fn missing_import(name: *const c_char) -> u64 {
    eprintln!("suttung: called unimplemented function {}", CStr::from_ptr(name).to_string_lossy());
    if std::env::var_os("SUTTUNG_MISSING").is_some_and(|v| v == "survive") {
        return 0;
    }
    std::process::exit(crate::EXIT_LOADER_ERROR);
}
