//! Undoes the prolog of one function, using the tables in the .pdata and .xdata sections.
//!
//! Not supported: exceptions inside an epilog. They are treated as if in the body.
use super::context::{Context, RSP};
use crate::loader;
use std::sync::Mutex;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RuntimeFunction {
    pub begin: u32,
    pub end: u32,
    pub unwind: u32,
}
narrow::unknown!(RuntimeFunction);

/// Finds the table entry of a function. Functions without one do not touch the stack.
pub fn find_function(pc: usize) -> Option<&'static RuntimeFunction> {
    let in_module = || {
        let module = loader::containing(pc)?;
        let base = module.image.base;
        let rva = (pc - base) as u32;
        let table: &'static [RuntimeFunction] =
            unsafe { std::slice::from_raw_parts(module.functions as *const _, module.function_count) };
        let after = table.partition_point(|f| f.begin <= rva);
        Some((base, table[..after].last().filter(|f| rva < f.end)?))
    };
    let (base, mut found) = in_module().or_else(|| find_added(pc))?;
    // With the lowest bit set, the entry points to another one.
    if found.unwind & 1 != 0 {
        found = unsafe { &*((base + (found.unwind & !1) as usize) as *const RuntimeFunction) };
    }
    Some(found)
}

type Lookup = unsafe extern "win64" fn(usize, usize) -> *const RuntimeFunction;
/// The runtime either provides an array of entries or looks them up for an address range.
#[derive(Clone, Copy)]
struct Added {
    table: usize,
    /// Number of entries for an array, or length in bytes for a callback.
    count: usize,
    base: usize,
    callback: Option<(Lookup, usize)>,
}
static ADDED: Mutex<Vec<Added>> = Mutex::new(Vec::new());

/// Such a table need not be sorted.
fn find_added(pc: usize) -> Option<(usize, &'static RuntimeFunction)> {
    let added = ADDED.lock().unwrap();
    for a in added.iter().rev() {
        let Some(rva) = pc.checked_sub(a.base).and_then(|r| u32::try_from(r).ok()) else { continue };
        if let Some((lookup, context)) = a.callback {
            if rva as usize >= a.count {
                continue;
            }
            // The runtime may change its tables during the callback.
            let base = a.base;
            drop(added);
            return unsafe { lookup(pc, context).as_ref().map(|entry| (base, entry)) };
        }
        let table: &'static [RuntimeFunction] = unsafe { std::slice::from_raw_parts(a.table as *const _, a.count) };
        if let Some(entry) = table.iter().find(|f| (f.begin..f.end).contains(&rva)) {
            return Some((a.base, entry));
        }
    }
    None
}
/// The start of the program, the DLL, or the code with a table of its own that contains an address, or 0.
pub fn image_base(pc: usize) -> usize {
    let added = || {
        let tables = ADDED.lock().unwrap();
        for a in tables.iter().rev() {
            if a.callback.is_some() && pc.wrapping_sub(a.base) < a.count {
                return Some(a.base);
            }
        }
        drop(tables);
        find_added(pc).map(|(base, _)| base)
    };
    loader::containing(pc)
        .map(|l| l.image.base)
        .or_else(|| crate::modules::Module::containing(pc))
        .or_else(added)
        .unwrap_or(0)
}
pub unsafe extern "win64" fn RtlAddFunctionTable(table: usize, count: u32, base: usize) -> u8 {
    ADDED.lock().unwrap().push(Added { table, count: count as usize, base, callback: None });
    1
}
pub unsafe extern "win64" fn RtlInstallFunctionTableCallback(
    table: usize, base: usize, length: u32, lookup: Option<Lookup>, context: usize, _dll: usize,
) -> u8 {
    let Some(lookup) = lookup else { return 0 };
    if table & 3 != 3 || length == 0 {
        return 0;
    }
    let mut tables = ADDED.lock().unwrap();
    let callback = Some((lookup, context));
    tables.push(Added { table, count: length as usize, base, callback });
    1
}
pub unsafe extern "win64" fn RtlDeleteFunctionTable(table: usize) -> u8 {
    let mut added = ADDED.lock().unwrap();
    let before = added.len();
    added.retain(|a| a.table != table);
    (added.len() < before) as u8
}
/// Its handle is the address of the table.
pub unsafe extern "win64" fn RtlAddGrowableFunctionTable(
    out: *mut usize, table: usize, count: u32, _most: u32, base: usize, _end: usize,
) -> u32 {
    *out = table;
    RtlAddFunctionTable(table, count, base);
    0
}
pub unsafe extern "win64" fn RtlGrowFunctionTable(table: usize, count: u32) {
    ADDED.lock().unwrap().iter_mut().filter(|a| a.table == table).for_each(|a| a.count = count as usize);
}
pub unsafe extern "win64" fn RtlDeleteGrowableFunctionTable(table: usize) {
    RtlDeleteFunctionTable(table);
}

pub const HAS_EXCEPTION_HANDLER: u32 = 1;
pub const HAS_UNWIND_HANDLER: u32 = 2;
const CHAINED: u32 = 4;

/// What was found out about a frame.
#[derive(Default)]
pub struct Frame {
    /// The fixed address that identifies the frame.
    pub establisher: u64,
    pub handler: usize,
    pub handler_data: usize,
}

/// Pointers to where the registers were saved: 16 for xmm, then 16 for the others.
pub type Pointers = [*mut u64; 32];

/// Changes `context` to that of the caller.
/// Returns the handler of the function if it has one of the wanted kind.
pub unsafe fn unwind_frame(
    wanted: u32, base: usize, pc: usize, function: Option<&RuntimeFunction>, context: &mut Context,
    pointers: Option<&mut Pointers>,
) -> Frame {
    let mut frame = Frame { establisher: context.regs[RSP], ..Frame::default() };
    let mut unused: Pointers = [std::ptr::null_mut(); 32];
    let pointers = pointers.unwrap_or(&mut unused);
    let mut machine_frame = false;
    let mut function = function.copied();
    // How far into the prolog the code has got.
    let mut progress = function.map_or(0, |f| pc - base - f.begin as usize);
    let mut first = true;

    while let Some(f) = function {
        let info = (base + f.unwind as usize) as *const u8;
        let flags = (*info >> 3) as u32;
        let prolog = *info.add(1) as usize;
        let count = *info.add(2) as usize;
        let register = (*info.add(3) & 15) as usize;
        let offset = (*info.add(3) >> 4) as u64 * 16;
        let codes = info.add(4) as *const u16;
        let slot = |i: usize| codes.add(i).read_unaligned() as u64;

        if register != 0 && first {
            // The frame register is only valid once the prolog has set it.
            let set = (0..count).any(|i| slot(i) >> 8 & 15 == 3 && (slot(i) & 0xff) as usize <= progress);
            if progress >= prolog || set {
                frame.establisher = context.regs[register] - offset;
            }
        }

        let mut i = 0;
        while i < count {
            let code = slot(i);
            let (at, op, value) = ((code & 0xff) as usize, code >> 8 & 15, (code >> 12) as usize);
            let far = |i: usize| slot(i + 1) | slot(i + 2) << 16;
            let size = match op {
                0 | 2 | 3 | 6 | 10 => 1,
                1 => if value == 0 { 2 } else { 3 },
                4 | 8 => 2,
                _ => 3,
            };
            if at <= progress {
                match op {
                    // A pushed register.
                    0 => {
                        let p = context.regs[RSP] as *mut u64;
                        context.regs[value] = *p;
                        pointers[16 + value] = p;
                        context.regs[RSP] += 8;
                    }
                    1 => context.regs[RSP] += if value == 0 { slot(i + 1) * 8 } else { far(i) },
                    2 => context.regs[RSP] += value as u64 * 8 + 8,
                    3 => context.regs[RSP] = context.regs[register] - offset,
                    // Registers stored with `mov`.
                    4 | 5 => {
                        let p = (frame.establisher + if op == 4 { slot(i + 1) * 8 } else { far(i) }) as *mut u64;
                        context.regs[value] = *p;
                        pointers[16 + value] = p;
                    }
                    8 | 9 => {
                        let p = (frame.establisher + if op == 8 { slot(i + 1) * 16 } else { far(i) }) as *mut u64;
                        context.set_xmm(value, *(p as *const [u8; 16]));
                        pointers[value] = p;
                    }
                    // An interrupt frame, optionally with an error code.
                    10 => {
                        let p = (context.regs[RSP] + value as u64 * 8) as *const u64;
                        context.rip = *p;
                        context.regs[RSP] = *p.add(3);
                        machine_frame = true;
                    }
                    _ => {}
                }
            }
            i += size;
        }

        let after_codes = codes.add((count + 1) & !1);
        if flags & CHAINED != 0 {
            // Another part of the same function, whose prolog has run completely.
            function = Some((after_codes as *const RuntimeFunction).read_unaligned());
            progress = usize::MAX;
        } else {
            if flags & wanted != 0 && progress >= prolog {
                frame.handler = base + (after_codes as *const u32).read_unaligned() as usize;
                frame.handler_data = after_codes as usize + 4;
            }
            function = None;
        }
        first = false;
    }

    if !machine_frame {
        context.rip = *(context.regs[RSP] as *const u64);
        context.regs[RSP] += 8;
    }
    frame
}
