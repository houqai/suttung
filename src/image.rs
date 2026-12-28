//! Maps a parsed PE into memory: sections, relocations, imports, page protection.
use crate::{modules::Module, pe, pe::Pe, sys};
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::OnceLock;

const PAGE: usize = 0x1000;

/// Thread-local variables of the program: initial data and functions to call.
pub struct Tls {
    pub module: usize,
    pub start: usize,
    pub len: usize,
    pub zero_fill: usize,
    pub callbacks: Vec<usize>,
}

pub struct Image {
    pub base: usize,
    pub size: usize,
}

/// What exception handling needs to know about the loaded program.
pub struct ModuleInfo {
    pub base: usize,
    pub size: usize,
    /// The table of functions in the .pdata section, as an RVA.
    pub functions: usize,
    pub function_count: usize,
}
pub static MODULE: OnceLock<ModuleInfo> = OnceLock::new();

fn page_up(n: usize) -> usize {
    (n + PAGE - 1) & !(PAGE - 1)
}

impl Image {
    /// Checked RVA to pointer. Values may be unaligned, so callers use read/write_unaligned.
    fn ptr<T>(&self, rva: usize) -> Result<*mut T, String> {
        match rva.checked_add(size_of::<T>()) {
            Some(end) if end <= self.size => Ok((self.base + rva) as *mut T),
            _ => Err(format!("address {rva:#x} is outside the image")),
        }
    }
    fn read<T: Copy>(&self, rva: usize) -> Result<T, String> {
        self.ptr::<T>(rva).map(|p| unsafe { p.read_unaligned() })
    }
    fn write<T>(&self, rva: usize, v: T) -> Result<(), String> {
        self.ptr::<T>(rva).map(|p| unsafe { p.write_unaligned(v) })
    }
    fn string(&self, rva: usize) -> Result<String, String> {
        let start = self.ptr::<u8>(rva)?;
        let rest = unsafe { std::slice::from_raw_parts(start, self.size - rva) };
        CStr::from_bytes_until_nul(rest)
            .map(|s| s.to_string_lossy().into_owned())
            .map_err(|_| format!("unterminated string at {rva:#x}"))
    }

    pub fn load(file: &[u8], pe: &Pe, use_preferred_base: bool) -> Result<Image, String> {
        let size = page_up(pe.image_size);
        if size == 0 {
            return Err("image size is zero".into());
        }
        let hint = if use_preferred_base { pe.image_base } else { 0 };
        let base = sys::map_anon(hint, size, sys::PROT_READ | sys::PROT_WRITE)
            .ok_or("cannot allocate memory for the image")?;
        let img = Image { base, size };

        img.copy(file, 0, 0, pe.headers_size)?;
        for s in &pe.sections {
            // File data is padded to the file alignment; the padding is not part of the section.
            let n = if s.virtual_size == 0 { s.file_size } else { s.file_size.min(s.virtual_size) };
            img.copy(file, s.file_offset, s.rva, n)?;
        }
        img.relocate(pe)?;
        img.bind_imports(pe)?;
        img.protect(pe)?;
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
                    10 => self.write(target, self.read::<usize>(target)?.wrapping_add(delta))?,
                    kind => return Err(format!("unsupported relocation type {kind}")),
                }
            }
            block += block_len;
        }
        Ok(())
    }

    fn bind_imports(&self, pe: &Pe) -> Result<(), String> {
        let (mut desc, len) = pe.dirs[pe::DIR_IMPORT];
        if len == 0 {
            return Ok(());
        }
        let mut missing: Vec<(usize, String)> = Vec::new();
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
                let entry = self.read::<u64>(lookup + i * 8)?;
                if entry == 0 {
                    break;
                }
                let slot = iat + i * 8;
                let symbol = if entry >> 63 == 1 {
                    format!("#{}", entry as u16)
                } else {
                    // The name follows a 2-byte hint.
                    self.string((entry as u32 & 0x7fff_ffff) as usize + 2)?
                };
                match Module::by_name(&dll).and_then(|m| m.lookup(&symbol)) {
                    Some(f) => self.write(slot, f)?,
                    None => missing.push((slot, format!("{dll}!{symbol}"))),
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
        let size = page_up(missing.len() * STUB);
        let code = sys::map_anon(0, size, sys::PROT_READ | sys::PROT_WRITE).ok_or("cannot allocate stubs")?;
        for (i, (slot, name)) in missing.iter().enumerate() {
            let name = CString::new(name.as_str()).unwrap().into_raw(); // lives as long as the process
            let mut stub = Vec::with_capacity(STUB);
            stub.extend([0x48, 0xb9]); // mov rcx, name
            stub.extend((name as usize).to_le_bytes());
            stub.extend([0x48, 0xb8]); // mov rax, missing_import
            stub.extend((missing_import as *const () as usize).to_le_bytes());
            stub.extend([0xff, 0xe0]); // jmp rax
            let at = code + i * STUB;
            unsafe { std::ptr::copy_nonoverlapping(stub.as_ptr(), at as *mut u8, stub.len()) };
            self.write(*slot, at)?;
        }
        set_protection(code, size, sys::PROT_READ | sys::PROT_EXEC)
    }

    fn protect(&self, pe: &Pe) -> Result<(), String> {
        for s in &pe.sections {
            let len = page_up(s.virtual_size.max(s.file_size));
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
            set_protection(self.base + s.rva, len, prot)?;
        }
        Ok(())
    }

    /// Makes the function table known to `MODULE`.
    pub fn publish(&self, pe: &Pe) -> Result<(), String> {
        const ENTRY: usize = 12;
        let (functions, len) = pe.dirs[pe::DIR_EXCEPTION];
        if functions.checked_add(len).is_none_or(|end| end > self.size) {
            return Err("the function table is outside the image".into());
        }
        let _ = MODULE.set(ModuleInfo { base: self.base, size: self.size, functions, function_count: len / ENTRY });
        Ok(())
    }

    /// Reads the TLS directory. The only module of the process gets index 0.
    pub fn tls(&self, pe: &Pe) -> Result<Option<Tls>, String> {
        let (dir, size) = pe.dirs[pe::DIR_TLS];
        if size == 0 {
            return Ok(None);
        }
        // The directory holds absolute addresses, already relocated.
        let rva = |va: usize| va.wrapping_sub(self.base);
        let start = self.read::<usize>(dir)?;
        let end = self.read::<usize>(dir + 8)?;
        let index = self.read::<usize>(dir + 16)?;
        let callbacks = self.read::<usize>(dir + 24)?;
        let zero_fill = self.read::<u32>(dir + 32)? as usize;

        let len = end.checked_sub(start).ok_or("bad TLS directory")?;
        if len > 0 && rva(start).checked_add(len).is_none_or(|end| end > self.size) {
            return Err("TLS data is outside the image".into());
        }
        if index != 0 {
            self.write(rva(index), 0u32)?;
        }
        let mut list = Vec::new();
        while callbacks != 0 {
            match self.read::<usize>(rva(callbacks) + list.len() * 8)? {
                0 => break,
                f => list.push(f),
            }
        }
        Ok(Some(Tls { module: self.base, start, len, zero_fill, callbacks: list }))
    }
}

fn set_protection(at: usize, len: usize, prot: i32) -> Result<(), String> {
    match unsafe { sys::mprotect(at as *mut c_void, len, prot) } {
        0 => Ok(()),
        _ => Err(format!("mprotect failed: {}", std::io::Error::last_os_error())),
    }
}

unsafe extern "win64" fn missing_import(name: *const c_char) -> ! {
    eprintln!("suttung: called unimplemented function {}", CStr::from_ptr(name).to_string_lossy());
    std::process::exit(crate::EXIT_LOADER_ERROR);
}
