//! What the DLLs that we replace look like in memory. Some programs do not ask GetProcAddress, but
//! read the headers and the list of exported functions of a DLL themselves, or change the first
//! instructions of a function. So each of our DLLs has an image with headers, exports, and a
//! short piece of code for each function that jumps to the real one.
use crate::image::{missing_import, missing_slot};
use crate::{sys, syscalls, watch};
use std::collections::HashMap;

pub struct Facade {
    pub base: usize,
    pub size: usize,
    /// The image as it was before the program could change it. Places in the file and in memory
    /// are the same, so this is also a valid DLL file.
    pub file: Vec<u8>,
    /// Writable pointer read by KiUserExceptionDispatcher on Windows (Wow64PrepareForException).
    pub prepare_for_exception: Option<usize>,
    functions: HashMap<&'static str, usize>,
}

const PAGE: usize = 0x1000;
const GRANULARITY: usize = 0x1_0000;
const STUB: usize = 32;

fn pages(n: usize) -> usize {
    n.div_ceil(PAGE) * PAGE
}
fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
    image[at..at + bytes.len()].copy_from_slice(bytes);
}
fn put32(image: &mut [u8], at: usize, value: usize) {
    put(image, at, &(value as u32).to_le_bytes());
}
fn put16(image: &mut [u8], at: usize, value: usize) {
    put(image, at, &(value as u16).to_le_bytes());
}

impl Facade {
    /// `functions` are the names and the addresses of the real ones, and `others` the names of
    /// those that Windows has and we do not. Calling one of these ends the program with a message.
    pub fn new(dll: &str, functions: Vec<(&'static str, usize)>, others: &'static str) -> Option<Facade> {
        // For a name in both lists, the first one stays.
        let mut functions: Vec<_> = functions.into_iter().map(|(name, f)| (name, Some(f))).collect();
        functions.extend(others.lines().map(|name| (name, None)));
        functions.sort_by_key(|(name, function)| (*name, function.is_none()));
        functions.dedup_by_key(|(name, _)| *name);
        let n = functions.len();
        let texts: usize = functions.iter().map(|(name, _)| name.len() + 1).sum::<usize>() + dll.len() + 1;
        const DIRECTORY: usize = 40;
        let code = PAGE;
        let exports = code + pages((n * STUB).max(1));
        let exports_len = DIRECTORY + n * 10 + texts;
        let is_ntdll = dll == "ntdll.dll";
        let data = exports + pages(exports_len);
        let size = data + if is_ntdll { PAGE } else { 0 };

        let raw = sys::map_anon(0, size + GRANULARITY, sys::PROT_READ | sys::PROT_WRITE)?;
        let base = raw.next_multiple_of(GRANULARITY);
        let image = unsafe { std::slice::from_raw_parts_mut(base as *mut u8, size) };

        const HEADERS: usize = 0x80;
        const OPTIONAL: usize = HEADERS + 24;
        // All fields behind the base are at other places in programs of 32 bits.
        let is_32 = narrow::is_on();
        let (optional_len, list) = if is_32 { (224, 92) } else { (240, 108) };
        put(image, 0, b"MZ");
        put32(image, 0x3c, HEADERS);
        put(image, HEADERS, b"PE\0\0");
        put16(image, HEADERS + 4, if is_32 { 0x14c } else { 0x8664 });
        put16(image, HEADERS + 6, if is_ntdll { 3 } else { 2 }); // sections
        put16(image, HEADERS + 20, optional_len);
        put16(image, HEADERS + 22, if is_32 { 0x2102 } else { 0x2022 }); // a DLL
        put16(image, OPTIONAL, if is_32 { 0x10b } else { 0x20b });
        put32(image, OPTIONAL + 4, exports - code);
        put32(image, OPTIONAL + 8, size - exports);
        put32(image, OPTIONAL + 20, code);
        if is_32 {
            put32(image, OPTIONAL + 24, exports);
            put32(image, OPTIONAL + 28, base);
        } else {
            put(image, OPTIONAL + 24, &base.to_le_bytes());
        }
        put32(image, OPTIONAL + 32, PAGE);
        put32(image, OPTIONAL + 36, PAGE); // the same in the file
        put16(image, OPTIONAL + 40, 10); // the version of Windows
        put16(image, OPTIONAL + 48, 10);
        put32(image, OPTIONAL + 56, size);
        put32(image, OPTIONAL + 60, PAGE);
        put16(image, OPTIONAL + 68, 3);
        put16(image, OPTIONAL + 70, 0x160);
        put32(image, OPTIONAL + list, 16);
        put32(image, OPTIONAL + list + 4, exports);
        put32(image, OPTIONAL + list + 8, exports_len);
        let mut sections = vec![(".text", code, exports - code, 0x6000_0020), (".rdata", exports, data - exports, 0x4000_0040)];
        if is_ntdll {
            sections.push((".data", data, PAGE, 0xc000_0040));
        }
        for (i, (name, start, len, flags)) in sections.into_iter().enumerate() {
            let at = OPTIONAL + optional_len + i * 40;
            put(image, at, name.as_bytes());
            for (field, value) in [(8, len), (12, start), (16, len), (20, start), (36, flags)] {
                put32(image, at + field, value);
            }
        }

        let (addresses, names, ordinals) = (exports + DIRECTORY, exports + DIRECTORY + n * 4, exports + DIRECTORY + n * 8);
        let mut text = ordinals + n * 2;
        put32(image, exports + 12, text);
        for (field, value) in [(16, 1), (20, n), (24, n), (28, addresses), (32, names), (36, ordinals)] {
            put32(image, exports + field, value);
        }
        put(image, text, dll.as_bytes());
        text += dll.len() + 1;
        let name_function = |image: &mut [u8], i: usize, stub: usize, text: &mut usize, name: &str| {
            put32(image, addresses + i * 4, stub);
            put32(image, names + i * 4, *text);
            put16(image, ordinals + i * 2, i);
            put(image, *text, name.as_bytes());
            *text += name.len() + 1;
        };
        let mut found = HashMap::new();
        for (i, (name, function)) in functions.into_iter().enumerate() {
            let stub = code + i * STUB;
            image[stub..stub + STUB].fill(0xcc);
            if is_32 {
                let target = function.unwrap_or_else(|| missing_slot(&format!("{dll}!{name}")));
                // Programs that change functions replace the first five bytes, and expect these: mov edi, edi;
                // push ebp; mov ebp, esp. Here pop ebp and a jump follow.
                put(image, stub, &[0x8b, 0xff, 0x55, 0x8b, 0xec, 0x5d, 0xe9]);
                put32(image, stub + 7, target.wrapping_sub(base + stub + 11));
                name_function(image, i, stub, &mut text, name);
                if function.is_some() {
                    found.insert(name, base + stub);
                }
                continue;
            }
            if is_ntdll && name == "KiUserExceptionDispatcher" {
                // Exactly as in Windows, since programs locate Wow64PrepareForException here.
                put(image, stub, &[0xfc, 0x48, 0x8b, 0x05]); // cld; mov rax, [rip + Wow64PrepareForException]
                put32(image, stub + 4, data - (stub + 8));
                put(image, stub + 8, &[0x48, 0x85, 0xc0, 0x74, 0x0d]); // test rax, rax; je +13
                put(image, stub + 13, &[0x48, 0x8d, 0x8c, 0x24, 0xf0, 0x04, 0x00, 0x00]); // lea rcx, [rsp+0x4f0]
                put(image, stub + 21, &[0x48, 0x8b, 0xd4, 0xff, 0xd0, 0xc3]); // mov rdx, rsp; call rax; ret
                name_function(image, i, stub, &mut text, name);
                found.insert(name, base + stub);
                continue;
            }
            let Some(function) = function else {
                put(image, stub, &[0x48, 0x8d, 0x0d]); // lea rcx, [name]
                put32(image, stub + 3, text - (stub + 7));
                put(image, stub + 7, &[0x49, 0xbb]); // mov r11, missing_import
                put(image, stub + 9, &(missing_import as *const () as usize).to_le_bytes());
                put(image, stub + 17, &[0x41, 0xff, 0xe3]); // jmp r11
                name_function(image, i, stub, &mut text, name);
                continue;
            };
            if let Some(number) = syscalls::number(name).filter(|_| dll == "ntdll.dll") {
                // Exactly as in Windows, since programs read the number here.
                put(image, stub, &[0x4c, 0x8b, 0xd1, 0xb8]); // mov r10, rcx; mov eax, number
                put32(image, stub + 4, number as usize);
                put(image, stub + 8, &[0xf6, 0x04, 0x25, 0x08, 0x03, 0xfe, 0x7f, 0x01]); // test byte ptr [0x7ffe0308], 1
                put(image, stub + 16, &[0x75, 0x03, 0x0f, 0x05, 0xc3, 0xcd, 0x2e, 0xc3]); // syscall; ret, or int 0x2e; ret
            } else {
                put(image, stub, &[0x49, 0xbb]); // mov r11, function
                put(image, stub + 2, &function.to_le_bytes());
                put(image, stub + 10, &[0x41, 0xff, 0xe3]); // jmp r11
            }
            name_function(image, i, stub, &mut text, name);
            found.insert(name, base + stub);
        }
        let file = image.to_vec();
        unsafe {
            sys::mprotect(base as *mut _, code, sys::PROT_READ);
            sys::mprotect((base + code) as *mut _, exports - code, sys::PROT_READ | sys::PROT_EXEC);
            sys::mprotect((base + exports) as *mut _, data - exports, sys::PROT_READ);
        }
        watch::add(&format!("{dll} headers"), base, code);
        watch::add(&format!("{dll} code"), base + code, exports - code);
        watch::add(&format!("{dll} exports"), base + exports, data - exports);
        let prepare_for_exception = (is_ntdll && !is_32).then_some(base + data);
        Some(Facade { base, size, file, prepare_for_exception, functions: found })
    }
    pub fn function(&self, name: &str) -> Option<usize> {
        self.functions.get(name).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports() {
        let facade = Facade::new("test.dll", vec![("Second", 0x2222), ("First", 0x1111)], "First\nZero").unwrap();
        let image = unsafe { std::slice::from_raw_parts(facade.base as *const u8, facade.size) };
        // The same reader that is used for real files.
        let pe = crate::pe::parse(image).unwrap();
        assert!(pe.is_dll);
        assert_eq!((pe.image_base, pe.image_size, pe.sections.len()), (facade.base, facade.size, 2));
        let u32_at = |at: usize| u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize;
        let (exports, _) = pe.dirs[0];
        assert_eq!(u32_at(exports + 24), 3);
        let name = u32_at(u32_at(exports + 32) + 4);
        assert_eq!(&image[name..name + 7], b"Second\0");
        let stub = u32_at(u32_at(exports + 28) + 4);
        assert_eq!(facade.function("Second"), Some(facade.base + stub));
        assert_eq!(image[stub..stub + 4], [0x49, 0xbb, 0x22, 0x22]);
        assert_eq!(facade.function("Third"), None);
        // Listed, but not there for those who ask us.
        assert_eq!(facade.function("Zero"), None);
    }
}
