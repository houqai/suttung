//! mscoree: the door to .NET, which is not here. Only the machine code in DLLs of C++/CLI works, so
//! that programs which seldom use the other part of such a DLL can start.
#![allow(non_snake_case)]
use crate::kernel32::Bool;
use crate::modules::{api, Handle};
use gunnlod::once;

api! { _CorDllMain }

/// The parts of a DLL that tell where its .NET code is.
struct Header {
    base: usize,
    at: usize,
}
impl Header {
    unsafe fn new(base: usize) -> Option<Header> {
        const DIRECTORIES: usize = 24 + 112;
        const DOTNET: usize = 14;
        let pe = base + (base as *const u32).byte_add(60).read_unaligned() as usize;
        let rva = ((pe + DIRECTORIES + DOTNET * 8) as *const u32).read_unaligned();
        (rva != 0).then_some(Header { base, at: base + rva as usize })
    }
    unsafe fn number(&self, at: usize) -> usize {
        ((self.at + at) as *const u32).read_unaligned() as usize
    }
    /// The function of machine code that starts the DLL.
    unsafe fn entry(&self) -> Option<usize> {
        const IS_MACHINE_CODE: usize = 0x10;
        let rva = self.number(20);
        (self.number(16) & IS_MACHINE_CODE != 0 && rva != 0).then_some(self.base + rva)
    }
    /// .NET would replace numbers in these tables with the addresses of functions for machine code.
    unsafe fn fill_tables(&self) {
        /// Where a table is, how many places it has, and what they are like.
        #[repr(C)]
        struct Table {
            rva: u32,
            count: u16,
            kind: u16,
        }
        const HAS_64_BITS: u16 = 2;
        let (rva, size) = (self.number(48), self.number(52));
        for i in 0..size / size_of::<Table>() {
            let table = &*((self.base + rva) as *const Table).add(i);
            if table.kind & HAS_64_BITS != 0 {
                let places = (self.base + table.rva as usize) as *mut usize;
                (0..table.count as usize).for_each(|i| places.add(i).write_unaligned(managed as *const () as usize));
            }
        }
    }
}
unsafe extern "win64" fn managed() -> usize {
    once("suttung: a function for .NET does nothing".into());
    0
}
unsafe extern "win64" fn _CorDllMain(module: Handle, reason: u32, reserved: usize) -> Bool {
    let Some(header) = Header::new(module) else { return 0 };
    if reason == crate::loader::PROCESS_ATTACH {
        header.fill_tables();
    }
    match header.entry() {
        Some(entry) => {
            let entry: unsafe extern "win64" fn(Handle, u32, usize) -> Bool = std::mem::transmute(entry);
            entry(module, reason, reserved)
        }
        None => 1,
    }
}
