//! `FILE *`. Files of macOS are behind it, whose addresses programs of 32 bits cannot hold. Those get the address of
//! a small record instead, and the conversion of parameters finds the file for it.
use super::c;
use narrow::types::{Translated, Translation};
use std::sync::Mutex;

/// A file of macOS, as a parameter or result of a function.
pub type File = Translated<Files>;
pub struct Files;

/// What macros of old compilers look into. The count is always 0, so that they call `_filbuf` and `_flsbuf`.
#[repr(C)]
#[derive(Default)]
pub struct Record {
    next: u32,
    count: i32,
    base: u32,
    pub flags: u32,
    number: u32,
    rest: [u32; 3],
}
narrow::same!(Record);
pub const AT_END: u32 = 0x10;
pub const HAS_FAILED: u32 = 0x20;

/// Where the old runtime has its three streams.
const OLD_SIZE: usize = 48;
const OLD_SIZE_32: usize = size_of::<Record>();
#[repr(align(16))]
struct Old(std::cell::UnsafeCell<[u8; OLD_SIZE * 3]>);
unsafe impl Sync for Old {}
static OLD: Old = Old(std::cell::UnsafeCell::new([0; OLD_SIZE * 3]));
pub fn old_streams() -> usize {
    OLD.0.get() as usize
}

static RECORDS: Mutex<Vec<(usize, Box<Record>)>> = Mutex::new(Vec::new());

/// One of the three that exist from the start.
pub fn standard(index: u32) -> File {
    unsafe {
        match index {
            0 => c::__stdinp,
            1 => c::__stdoutp,
            _ => c::__stderrp,
        }
    }
}
/// For programs of 64 bits, whose parameters are not converted.
pub fn resolved(f: File) -> File {
    if narrow::is_on() { f } else { File::new(Files::from_program(f.0 as usize) as _) }
}
/// Must be called before the file is closed.
pub fn forget(f: File) {
    RECORDS.lock().unwrap().retain(|(file, _)| *file != f.0 as usize);
}

impl Translation for Files {
    /// What the program means by an address.
    fn from_program(at: usize) -> usize {
        let size = if narrow::is_on() { OLD_SIZE_32 } else { OLD_SIZE };
        let index = at.wrapping_sub(old_streams()) / size;
        if index < 3 {
            return standard(index as u32).0 as usize;
        }
        if !narrow::is_on() {
            return at;
        }
        let records = RECORDS.lock().unwrap();
        records.iter().find(|(_, record)| &raw const **record as usize == at).map_or(at, |(file, _)| *file)
    }
    fn for_program(file: usize) -> usize {
        if !narrow::is_on() || file == 0 {
            return file;
        }
        if let Some(index) = (0..3).find(|i| standard(*i).0 as usize == file) {
            return old_streams() + index as usize * OLD_SIZE_32;
        }
        let mut records = RECORDS.lock().unwrap();
        if let Some((_, record)) = records.iter().find(|(known, _)| *known == file) {
            return &raw const **record as usize;
        }
        let record = Box::new(Record::default());
        let at = &raw const *record as usize;
        records.push((file, record));
        at
    }
}
