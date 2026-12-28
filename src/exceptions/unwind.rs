//! Undoes the prolog of one function, using the tables in the .pdata and .xdata sections.
//!
//! Not supported: exceptions inside an epilog. They are treated as if in the body.
use super::context::{Context, RSP};
use crate::image::MODULE;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RuntimeFunction {
    pub begin: u32,
    pub end: u32,
    pub unwind: u32,
}

/// Finds the table entry of a function. Functions without one do not touch the stack.
pub fn find_function(pc: usize) -> Option<&'static RuntimeFunction> {
    let module = MODULE.get()?;
    let rva = u32::try_from(pc.checked_sub(module.base)?).ok()?;
    let table: &'static [RuntimeFunction] =
        unsafe { std::slice::from_raw_parts((module.base + module.functions) as *const _, module.function_count) };
    let after = table.partition_point(|f| f.begin <= rva);
    let mut found = table[..after].last().filter(|f| rva < f.end)?;
    // With the lowest bit set, the entry points to another one.
    if found.unwind & 1 != 0 {
        found = unsafe { &*((module.base + (found.unwind & !1) as usize) as *const RuntimeFunction) };
    }
    Some(found)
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
