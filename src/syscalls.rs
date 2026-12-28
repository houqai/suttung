//! Programs that talk to the kernel of Windows without any DLL: system calls, and the page that
//! the kernel shares with all processes.
//!
//! macOS does not know the numbers of Windows and sends SIGSYS. The numbers change with every
//! version of Windows. These belong to the one in `kernel32::system::VERSION`.
use crate::exceptions::context::{restore, Context, RAX, RCX, RSP};
use crate::kernel32::{file_time, system::VERSION, ticks};
use crate::modules::Module;
use crate::{loader, sys, trace, watch};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use std::time::{Duration, SystemTime};

const NUMBERS: [(u32, &str); 35] = [
    (0x06, "NtReadFile"),
    (0x08, "NtWriteFile"),
    (0x0d, "NtSetInformationThread"),
    (0x0f, "NtClose"),
    (0x11, "NtQueryInformationFile"),
    (0x18, "NtAllocateVirtualMemory"),
    (0x19, "NtQueryInformationProcess"),
    (0x1c, "NtSetInformationProcess"),
    (0x1e, "NtFreeVirtualMemory"),
    (0x23, "NtQueryVirtualMemory"),
    (0x25, "NtQueryInformationThread"),
    (0x27, "NtSetInformationFile"),
    (0x28, "NtMapViewOfSection"),
    (0x2a, "NtUnmapViewOfSection"),
    (0x2c, "NtTerminateProcess"),
    (0x33, "NtOpenFile"),
    (0x34, "NtDelayExecution"),
    (0x36, "NtQuerySystemInformation"),
    (0x37, "NtOpenSection"),
    (0x3a, "NtWriteVirtualMemory"),
    (0x3d, "NtQueryAttributesFile"),
    (0x3f, "NtReadVirtualMemory"),
    (0x4a, "NtCreateSection"),
    (0x4b, "NtFlushBuffersFile"),
    (0x50, "NtProtectVirtualMemory"),
    (0x52, "NtResumeThread"),
    (0x55, "NtCreateFile"),
    (0xf2, "NtGetContextThread"),
    // Functions that do not exist here yet, so that the message has their name.
    (0x10, "NtQueryObject"),
    (0x12, "NtOpenKey"),
    (0x17, "NtQueryValueKey"),
    (0x26, "NtOpenProcess"),
    (0x3c, "NtDuplicateObject"),
    (0x04, "NtWaitForSingleObject"),
    (0x31, "NtQueryPerformanceCounter"),
];

/// The number of a function of ntdll, whose name may also start with "Zw".
pub fn number(name: &str) -> Option<u32> {
    let name = name.strip_prefix("Zw").or_else(|| name.strip_prefix("Nt"))?;
    NUMBERS.iter().find(|(_, known)| &known[2..] == name).map(|(number, _)| *number)
}

/// Carries out the system call of a thread, which then continues behind it.
/// Its result is in rax. Like in Windows, only rcx and r11 are lost.
pub unsafe fn carry_out(context: &mut Context) -> ! {
    const R10: usize = 10;
    const R11: usize = 11;
    const STATUS_INVALID_SYSTEM_SERVICE: u64 = 0xc000_001c;
    type Function = unsafe extern "win64" fn(
        u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64, u64,
    ) -> u32;
    let number = context.regs[RAX] as u32;
    let name = NUMBERS.iter().find(|(n, _)| *n == number).map(|(_, name)| *name);
    let regs = context.regs;
    trace::event(|| {
        let (name, from) = (name.unwrap_or("unknown"), loader::describe(context.rip as usize));
        format!("system call {number:#x} {name}({:#x}, {:#x}, {:#x}, {:#x}) from {from}", regs[R10], regs[2], regs[8], regs[9])
    });
    // Behind the return address and the place for the first four arguments.
    let more = |i: u64| ((regs[RSP] + 0x28 + i * 8) as *const u64).read_unaligned();
    context.regs[RAX] = match name.and_then(|name| Module::system_call(name)) {
        Some(f) => {
            let f: Function = std::mem::transmute(f);
            let result = f(
                regs[R10], regs[2], regs[8], regs[9], more(0), more(1), more(2), more(3), more(4), more(5), more(6), more(7),
            );
            u64::from(result)
        }
        None => {
            let name = name.unwrap_or("unknown");
            gunnlod::once(format!("system call {number:#x} ({name}) is missing"));
            STATUS_INVALID_SYSTEM_SERVICE
        }
    };
    context.regs[RCX] = context.rip;
    context.regs[R11] = context.eflags.into();
    restore(context)
}

// --- The shared page ---

const SHARED: usize = 0x7ffe_0000;

unsafe fn at(offset: usize) -> *mut u32 {
    (SHARED + offset) as *mut u32
}
/// A time of 64 bits that readers check by comparing both copies of its upper half.
unsafe fn write_time(offset: usize, time: u64) {
    let upper = (time >> 32) as u32;
    for (part, value) in [(8, upper), (0, time as u32), (4, upper)] {
        AtomicU32::from_ptr(at(offset + part)).store(value, SeqCst);
    }
}
unsafe fn update() {
    let ms = ticks();
    write_time(0x08, ms * 10_000);
    write_time(0x14, file_time(SystemTime::now()));
    // One tick takes 15.625 ms.
    write_time(0x320, ms * 64 / 1000);
}
/// Fills the page and keeps its clocks going.
pub fn share_page() -> Result<(), String> {
    const LEN: usize = 0x1000;
    let hint = sys::map_anon(SHARED, LEN, sys::PROT_READ | sys::PROT_WRITE);
    if hint != Some(SHARED) {
        return Err("the page that Windows shares with programs has no room".into());
    }
    let (major, minor, build) = VERSION;
    unsafe {
        *at(0x04) = 0x0fa0_0000; // for programs that calculate milliseconds from ticks
        *at(0x2c) = 0x8664 << 16 | 0x8664;
        for (i, unit) in "C:\\Windows".encode_utf16().enumerate() {
            *((SHARED + 0x30) as *mut u16).add(i) = unit;
        }
        *at(0x260) = build;
        *at(0x264) = 1; // a workstation
        *at(0x268) = 1 | 9 << 16; // the kind is valid, and the processor is x64
        *at(0x26c) = major;
        *at(0x270) = minor;
        for feature in 0..64 {
            *((SHARED + 0x274 + feature) as *mut u8) = crate::kernel32::process::has_feature(feature as u32) as u8;
        }
        *at(0x2d8) = 1; // the session
        *at(0x3c0) = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
        update();
    }
    watch::add("shared page", SHARED, LEN);
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_micros(15_625));
        unsafe { update() };
    });
    Ok(())
}
