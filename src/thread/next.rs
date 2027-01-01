//! Carries out a single instruction that has a breakpoint of the processor, without stopping at it again.
//!
//! Jumps are worked out here. Every other instruction runs in a copy, which then jumps to the one after the original.
//! A single step of the processor would do as well, but Rosetta often ends the whole process in that mode.

use crate::sys;
use std::ffi::c_void;
use std::sync::Mutex;

/// What the thread has in its registers, in the order of the processor's numbers.
pub struct Here {
    pub ip: u64,
    pub flags: u64,
    pub regs: [u64; 16],
    /// The thread runs code of 32 bits.
    pub is_narrow: bool,
}
const CX: usize = 1;
const SP: usize = 4;

#[derive(Debug, PartialEq)]
enum Instruction {
    /// It goes on here, with these values of RSP and RCX. A call also puts its return address on the stack.
    Jump { to: u64, sp: u64, cx: u64, returns_to: Option<u64> },
    /// Its length, and where it has an address that counts from its end.
    Other { len: usize, relative: Option<usize> },
}

/// Reads the code. It only looks at bytes that belong to the instruction, since the next page may be missing.
struct Reader {
    at: u64,
}
impl Reader {
    unsafe fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let found = (self.at as *const [u8; N]).read_unaligned();
        self.at += N as u64;
        found
    }
    unsafe fn byte(&mut self) -> u8 {
        self.bytes::<1>()[0]
    }
    /// A number with a sign, of 1, 2 or 4 bytes.
    unsafe fn signed(&mut self, size: u64) -> u64 {
        match size {
            0 => 0,
            1 => self.byte() as i8 as u64,
            2 => i16::from_le_bytes(self.bytes()) as u64,
            _ => i32::from_le_bytes(self.bytes()) as u64,
        }
    }
}

/// Whether the condition with this number, as in `jcc`, is true.
fn is_true(condition: u8, flags: u64) -> bool {
    let flag = |bit: u32| flags >> bit & 1 != 0;
    let (carry, parity, zero, sign, overflow) = (flag(0), flag(2), flag(6), flag(7), flag(11));
    let result = match condition >> 1 {
        0 => overflow,
        1 => carry,
        2 => zero,
        3 => carry || zero,
        4 => sign,
        5 => parity,
        6 => sign != overflow,
        _ => zero || sign != overflow,
    };
    result != (condition & 1 != 0)
}

/// None for jumps between code of different kinds, and for those through other segments.
unsafe fn read(here: &Here) -> Option<Instruction> {
    let mut code = Reader { at: here.ip };
    let (mut has_small_operand, mut has_other_address, mut has_segment, mut rex) = (false, false, false, 0);
    let mut op = code.byte();
    loop {
        match op {
            0x66 => has_small_operand = true,
            0x67 => has_other_address = true,
            0x64 | 0x65 => has_segment = true,
            0x26 | 0x2e | 0x36 | 0x3e | 0xf0 | 0xf2 | 0xf3 => {}
            _ => break,
        }
        op = code.byte();
    }
    if !here.is_narrow && op & 0xf0 == 0x40 {
        rex = op;
        op = code.byte();
    }
    // Which table of instructions: the first, those after 0F, after 0F 38, and after 0F 3A.
    let mut table = 0;
    let is_vector = matches!(op, 0xc4 | 0xc5 | 0x62) && (!here.is_narrow || *(code.at as *const u8) >= 0xc0);
    if is_vector {
        table = match op {
            0xc5 => {
                code.byte();
                1
            }
            0xc4 => code.bytes::<2>()[0] & 31,
            _ => code.bytes::<3>()[0] & 7,
        };
        op = code.byte();
    } else if op == 0x0f {
        (table, op) = (1, code.byte());
        if matches!(op, 0x38 | 0x3a) {
            (table, op) = (if op == 0x38 { 2 } else { 3 }, code.byte());
        }
    }
    let is_wide = rex & 8 != 0;
    let operand: u64 = if has_small_operand && !is_wide { 2 } else { 4 };
    let has_modrm = match table {
        0 => matches!(op, 0x62 | 0x63 | 0x69 | 0x6b | 0x80..=0x8f | 0xc0 | 0xc1 | 0xc4..=0xc7 | 0xd0..=0xd3 | 0xd8..=0xdf
            | 0xf6 | 0xf7 | 0xfe | 0xff) || op < 0x40 && op & 7 < 4,
        1 if is_vector => op != 0x77,
        1 => !matches!(op, 0x05..=0x0b | 0x0e | 0x30..=0x37 | 0x77 | 0x80..=0x8f | 0xa0..=0xa2 | 0xa8..=0xaa | 0xc8..=0xcf),
        _ => true,
    };
    let word: u64 = if here.is_narrow { 4 } else { 8 };
    let short = |address: u64| if here.is_narrow { address & 0xffff_ffff } else { address };
    let (sp, cx) = (here.regs[SP], here.regs[CX]);
    let load = |at: u64| if here.is_narrow { u64::from((at as *const u32).read_unaligned()) } else { (at as *const u64).read_unaligned() };
    let call = |to: u64, from: u64| Some(Instruction::Jump { to, sp: short(sp.wrapping_sub(word)), cx, returns_to: Some(from) });
    let jump = |to: u64| Some(Instruction::Jump { to, sp, cx, returns_to: None });

    let (mut reg, mut relative) = (0, None);
    if has_modrm {
        let modrm = code.byte();
        let (mode, rm) = (modrm >> 6, modrm & 7);
        reg = modrm >> 3 & 7;
        // The register, or the address in memory if it is known.
        let mut place = Some(here.regs[usize::from(rm | (rex & 1) << 3)]);
        if mode != 3 && here.is_narrow && has_other_address {
            code.signed(match mode {
                0 => if rm == 6 { 2 } else { 0 },
                mode => mode.into(),
            });
            place = None;
        } else if mode != 3 {
            let (mut base, mut address) = (rm | (rex & 1) << 3, 0);
            if rm == 4 {
                let sib = code.byte();
                base = sib & 7 | (rex & 1) << 3;
                let index = sib >> 3 & 7 | (rex & 2) << 2;
                if index != 4 {
                    address = here.regs[usize::from(index)] << (sib >> 6);
                }
            }
            let has_base = mode != 0 || base & 7 != 5;
            if has_base {
                address = address.wrapping_add(here.regs[usize::from(base)]);
            } else if rm == 5 && !here.is_narrow {
                relative = Some((code.at - here.ip) as usize);
            }
            address = address.wrapping_add(code.signed(match mode {
                0 if has_base => 0,
                1 => 1,
                _ => 4,
            }));
            if relative.is_some() {
                address = address.wrapping_add(code.at);
            }
            place = (!has_segment && !has_other_address).then_some(short(address));
        }
        if table == 0 && op == 0xff && matches!(reg, 2 | 4) {
            let to = if mode == 3 { place? } else { load(place?) };
            return if reg == 2 { call(to, code.at) } else { jump(to) };
        }
    }
    let more = match (table, op) {
        (0, 0x70..=0x7f) | (1, 0x80..=0x8f) if !is_vector => {
            let by = code.signed(if table == 0 { 1 } else { 4 });
            return jump(if is_true(op & 15, here.flags) { short(code.at.wrapping_add(by)) } else { code.at });
        }
        (0, 0xe8 | 0xe9 | 0xeb) => {
            let by = code.signed(if op == 0xeb { 1 } else { 4 });
            let to = short(code.at.wrapping_add(by));
            return if op == 0xe8 { call(to, code.at) } else { jump(to) };
        }
        (0, 0xe0..=0xe3) if !has_other_address => {
            let cx = if op == 0xe3 { cx } else { short(cx.wrapping_sub(1)) };
            let is_zero = here.flags & 0x40 != 0;
            let is_taken = match op {
                0xe3 => cx == 0,
                0xe2 => cx != 0,
                op => cx != 0 && is_zero == (op == 0xe1),
            };
            let by = code.signed(1);
            let to = if is_taken { short(code.at.wrapping_add(by)) } else { code.at };
            return Some(Instruction::Jump { to, sp, cx, returns_to: None });
        }
        (0, 0xc2 | 0xc3) => {
            let more = if op == 0xc2 { u64::from(u16::from_le_bytes(code.bytes())) } else { 0 };
            return Some(Instruction::Jump { to: load(sp), sp: short(sp + word + more), cx, returns_to: None });
        }
        (0, 0xca | 0xcb | 0xcf | 0xea | 0x9a | 0xe0..=0xe3) => return None,
        (0, 0xff) if matches!(reg, 3 | 5) => return None,
        (0, 0xa0..=0xa3) => match (here.is_narrow, has_other_address) {
            (false, false) => 8,
            (true, true) => 2,
            _ => 4,
        },
        (0, 0xb8..=0xbf) if is_wide => 8,
        (0, 0x68 | 0x69 | 0x81 | 0xa9 | 0xb8..=0xbf | 0xc7) => operand,
        (0, 0xf7) if reg < 2 => operand,
        (0, 0xf6) if reg < 2 => 1,
        (0, 0xc8) => 3,
        (0, 0x6a | 0x6b | 0x80 | 0x82 | 0x83 | 0xa8 | 0xb0..=0xb7 | 0xc0 | 0xc1 | 0xc6 | 0xcd | 0xd4 | 0xd5 | 0xe4..=0xe7) => 1,
        (0, op) if op < 0x40 && op & 7 == 4 => 1,
        (0, op) if op < 0x40 && op & 7 == 5 => operand,
        (1, 0x70..=0x73 | 0xa4 | 0xac | 0xba | 0xc2 | 0xc4..=0xc6) => 1,
        (3, _) => 1,
        _ => 0,
    };
    Some(Instruction::Other { len: (code.at + more - here.ip) as usize, relative })
}

/// An instruction that runs somewhere else. These stay forever, since there are only a few breakpoints, and since
/// Rosetta translates a page again after each change.
struct Copy {
    original: u64,
    code: Vec<u8>,
    at: u64,
}
static COPIES: Mutex<Vec<Copy>> = Mutex::new(Vec::new());

/// Memory for code that is not further away than addresses in instructions can reach.
unsafe fn near(original: u64, code: &[u8]) -> Option<u64> {
    const PRIVATE_AND_OWN: i32 = 0x1002;
    const REACH: u64 = 0x7000_0000;
    const SIZE: usize = 0x1000;
    for hint in [original + 0x1000_0000, original.saturating_sub(0x1000_0000), original + 0x4000_0000] {
        let hint = (hint & !0xffff) as *mut c_void;
        let at = sys::mmap(hint, SIZE, sys::PROT_READ | sys::PROT_WRITE, PRIVATE_AND_OWN, -1, 0);
        if (at as u64).abs_diff(original) < REACH {
            std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len());
            sys::mprotect(at, SIZE, sys::PROT_READ | sys::PROT_EXEC);
            return Some(at as u64);
        }
        if at as isize != -1 {
            sys::munmap(at, SIZE);
        }
    }
    None
}
unsafe fn copy_of(here: &Here, len: usize, relative: Option<usize>) -> Option<u64> {
    let code = std::slice::from_raw_parts(here.ip as *const u8, len).to_vec();
    let mut copies = COPIES.lock().unwrap();
    if let Some(known) = copies.iter().find(|c| c.original == here.ip && c.code == code) {
        return Some(known.at);
    }
    let next = here.ip + len as u64;
    let at = if here.is_narrow {
        narrow::gate::code_page(|page| {
            let by = (next as u32).wrapping_sub((page + len + 5) as u32);
            [&code[..], &[0xe9], &by.to_le_bytes()].concat()
        }) as u64
    } else {
        // jmp [rip], with the address behind it
        let mut all = [&code[..], &[0xff, 0x25, 0, 0, 0, 0], &next.to_le_bytes()].concat();
        let at = near(here.ip, &all)?;
        if let Some(place) = relative {
            let old = i32::from_le_bytes(all[place..place + 4].try_into().unwrap());
            let new = i32::try_from(i64::from(old) + here.ip as i64 - at as i64).ok()?;
            all[place..place + 4].copy_from_slice(&new.to_le_bytes());
            sys::mprotect(at as *mut c_void, 0x1000, sys::PROT_READ | sys::PROT_WRITE);
            std::ptr::copy_nonoverlapping(all.as_ptr(), at as *mut u8, all.len());
            sys::mprotect(at as *mut c_void, 0x1000, sys::PROT_READ | sys::PROT_EXEC);
        }
        at
    };
    copies.push(Copy { original: here.ip, code, at });
    Some(at)
}

/// Lets a thread go past the instruction where it is. Returns false if that is not possible.
pub unsafe fn pass(here: &mut Here) -> bool {
    match read(here) {
        Some(Instruction::Jump { to, sp, cx, returns_to }) => {
            if let Some(from) = returns_to {
                if here.is_narrow { (sp as *mut u32).write_unaligned(from as u32) } else { (sp as *mut u64).write_unaligned(from) }
            }
            (here.ip, here.regs[SP], here.regs[CX]) = (to, sp, cx);
            true
        }
        Some(Instruction::Other { len, relative }) => copy_of(here, len, relative).map(|at| here.ip = at).is_some(),
        None => false,
    }
}
/// The place in the program for one in a copy.
pub fn original(ip: u64) -> Option<u64> {
    // A thread that is interrupted while it holds this is not in a copy.
    let copies = COPIES.try_lock().ok()?;
    let copy = copies.iter().find(|c| (c.at..c.at + 32).contains(&ip))?;
    Some(if ip == copy.at { copy.original } else { copy.original + copy.code.len() as u64 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn here(code: &[u8], is_narrow: bool, flags: u64, cx: u64, sp: u64) -> Here {
        let mut regs = [0; 16];
        (regs[CX], regs[SP]) = (cx, sp);
        Here { ip: code.as_ptr() as u64, flags, regs, is_narrow }
    }
    fn length(code: &[u8], is_narrow: bool) -> usize {
        let code = [code, &[0xcc; 16]].concat();
        match unsafe { read(&here(&code, is_narrow, 0, 0, 0)) } {
            Some(Instruction::Other { len, .. }) => len,
            other => panic!("{other:?} for {code:x?}"),
        }
    }
    #[test]
    fn lengths() {
        let wide: [(&[u8], usize); 14] = [
            (&[0x90], 1),
            (&[0x48, 0x89, 0x5c, 0x24, 0x08], 5),                // mov [rsp + 8], rbx
            (&[0x65, 0x4c, 0x8b, 0x1c, 0x25, 0x30, 0, 0, 0], 9), // mov r11, gs:[0x30]
            (&[0x48, 0xb8, 1, 2, 3, 4, 5, 6, 7, 8], 10),         // mov rax, a number
            (&[0x66, 0xb8, 1, 2], 4),                            // mov ax, a number
            (&[0x48, 0x8b, 0x05, 1, 2, 3, 4], 7),                // mov rax, [rip + ...]
            (&[0xf7, 0x05, 1, 2, 3, 4, 5, 6, 7, 8], 10),         // test dword ptr [rip + ...], a number
            (&[0xf7, 0xd8], 2),                                  // neg eax
            (&[0xf3, 0x0f, 0x10, 0x44, 0x24, 4], 6),             // movss xmm0, [rsp + 4]
            (&[0x66, 0x0f, 0x3a, 0x0f, 0xc1, 8], 6),             // palignr
            (&[0xc5, 0xf8, 0x28, 0xc1], 4),                      // vmovaps
            (&[0xc4, 0xe3, 0x7d, 0x19, 0xc1, 1], 6),             // vextractf128
            (&[0xc5, 0xf8, 0x77], 3),                            // vzeroupper
            (&[0x83, 0xec, 0x28], 3),                            // sub esp, 0x28
        ];
        for (code, len) in wide {
            assert_eq!(length(code, false), len, "{code:x?}");
        }
        // mov edi, edi; les eax, [ecx]; mov eax, [...]; mov ax, [bx + 2]
        let narrow: [(&[u8], usize); 4] = [(&[0x8b, 0xff], 2), (&[0xc4, 0x01], 2), (&[0xa1, 1, 2, 3, 4], 5), (&[0x67, 0x66, 0x8b, 0x47, 2], 5)];
        for (code, len) in narrow {
            assert_eq!(length(code, true), len, "{code:x?}");
        }
    }
    #[test]
    fn jumps() {
        const ZERO: u64 = 0x40;
        // The code, the flags, RCX, how far it goes, and RCX afterwards
        let near: [(&[u8], u64, u64, u64, u64); 6] = [
            (&[0x74, 4], ZERO, 0, 6, 0), // je
            (&[0x74, 4], 0, 0, 2, 0),
            (&[0x0f, 0x85, 0, 1, 0, 0], 0, 0, 0x106, 0), // jne
            (&[0xe9, 0x10, 0, 0, 0], 0, 0, 0x15, 0),
            (&[0xe2, 4], 0, 1, 2, 0), // loop
            (&[0xe2, 4], 0, 2, 6, 1),
        ];
        for (code, flags, before, by, cx) in near {
            let code = [code, &[0xcc; 16]].concat();
            let found = unsafe { read(&here(&code, false, flags, before, 0)) };
            assert_eq!(found, Some(Instruction::Jump { to: code.as_ptr() as u64 + by, sp: 0, cx, returns_to: None }));
        }
        // ret 8, call rcx, and jmp [rip] with the address behind it
        let stack = [0x77_u64];
        let sp = stack.as_ptr() as u64;
        let read = |code: &[u8]| (code.as_ptr() as u64, unsafe { read(&here(code, false, 0, 0x99, sp)) });
        assert_eq!(read(&[0xc2, 8, 0]).1, Some(Instruction::Jump { to: 0x77, sp: sp + 16, cx: 0x99, returns_to: None }));
        let (at, call) = read(&[0xff, 0xd1]);
        assert_eq!(call, Some(Instruction::Jump { to: 0x99, sp: sp - 8, cx: 0x99, returns_to: Some(at + 2) }));
        let far = read(&[0xff, 0x25, 0, 0, 0, 0, 0xbc, 0x9a, 0x78, 0x56, 0x34, 0x12, 0, 0]).1;
        assert_eq!(far, Some(Instruction::Jump { to: 0x1234_5678_9abc, sp, cx: 0x99, returns_to: None }));
    }
}
