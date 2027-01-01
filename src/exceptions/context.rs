//! Saving and restoring all registers, in the layout of the Windows `CONTEXT`.
use std::arch::naked_asm;

#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Context {
    home: [u64; 6],
    pub flags: u32,
    pub mxcsr: u32,
    pub segments: [u16; 6],
    pub eflags: u32,
    /// dr0 to dr3, dr6 and dr7
    pub debug: [u64; 6],
    /// In the order of the processor's register numbers.
    pub regs: [u64; 16],
    pub rip: u64,
    /// The memory image of `fxsave`.
    pub fx: [u8; 512],
    vector: [u128; 26],
    control: [u64; 6],
}
narrow::unknown!(Context);
const _: () = assert!(size_of::<Context>() == 0x4d0);
const _: () = assert!(std::mem::offset_of!(Context, rip) == 0xf8);

pub const RAX: usize = 0;
pub const RCX: usize = 1;
pub const RDX: usize = 2;
pub const RBX: usize = 3;
pub const RSP: usize = 4;
const XMM: usize = 160; // offset of xmm0 in `fx`

impl Context {
    pub fn new() -> Context {
        let mut context: Context = unsafe { std::mem::zeroed() };
        context.set_defaults();
        context
    }
    /// Fields that programs expect, but that we never load.
    pub fn set_defaults(&mut self) {
        self.flags = 0x10_000f; // CONTEXT_FULL | CONTEXT_SEGMENTS, for x64
        self.segments = [0x33, 0x2b, 0x2b, 0x53, 0x2b, 0x2b];
    }
    pub fn set_xmm(&mut self, i: usize, value: [u8; 16]) {
        self.fx[XMM + i * 16..][..16].copy_from_slice(&value);
    }
}

/// Saves the registers of the caller, as they will be after the return.
#[unsafe(naked)]
pub unsafe extern "win64" fn RtlCaptureContext(context: *mut Context) {
    naked_asm!(
        "mov [rcx + 0x78], rax",
        "mov [rcx + 0x80], rcx",
        "mov [rcx + 0x88], rdx",
        "mov [rcx + 0x90], rbx",
        "lea rax, [rsp + 8]",
        "mov [rcx + 0x98], rax",
        "mov [rcx + 0xa0], rbp",
        "mov [rcx + 0xa8], rsi",
        "mov [rcx + 0xb0], rdi",
        "mov [rcx + 0xb8], r8",
        "mov [rcx + 0xc0], r9",
        "mov [rcx + 0xc8], r10",
        "mov [rcx + 0xd0], r11",
        "mov [rcx + 0xd8], r12",
        "mov [rcx + 0xe0], r13",
        "mov [rcx + 0xe8], r14",
        "mov [rcx + 0xf0], r15",
        "mov rax, [rsp]",
        "mov [rcx + 0xf8], rax",
        "fxsave [rcx + 0x100]",
        "stmxcsr [rcx + 0x34]",
        "pushfq",
        "pop rax",
        "mov [rcx + 0x44], eax",
        "mov dword ptr [rcx + 0x30], 0x10000f",
        "mov rax, [rcx + 0x78]",
        "ret",
    )
}

/// The registers that a thread had when it stopped, for `GetThreadContext`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Registers {
    pub regs: [u64; 16],
    pub rip: u64,
    pub eflags: u32,
    /// They are those of the program itself. Otherwise the thread was in one of our functions.
    pub is_program: bool,
    /// Where macOS will take the registers from when the thread continues, or 0. See `signals::change`.
    pub machine: usize,
}
impl Registers {
    /// The registers here. Values of the program may be in them, or in the stack above, where
    /// our functions have saved them. So the function that calls this must not return while they
    /// are in use, and this is always a part of it. Those that calls may change are missing.
    #[inline(always)]
    pub fn here() -> Registers {
        let mut registers = Registers::default();
        unsafe { capture(&mut registers) };
        registers
    }
}
impl From<&Context> for Registers {
    fn from(context: &Context) -> Registers {
        Registers { regs: context.regs, rip: context.rip, eflags: context.eflags, is_program: true, machine: 0 }
    }
}
#[unsafe(naked)]
unsafe extern "win64" fn capture(registers: *mut Registers) {
    naked_asm!(
        "mov [rcx + 0x18], rbx",
        "lea rax, [rsp + 8]",
        "mov [rcx + 0x20], rax",
        "mov [rcx + 0x28], rbp",
        "mov [rcx + 0x30], rsi",
        "mov [rcx + 0x38], rdi",
        "mov [rcx + 0x60], r12",
        "mov [rcx + 0x68], r13",
        "mov [rcx + 0x70], r14",
        "mov [rcx + 0x78], r15",
        "mov rax, [rsp]",
        "mov [rcx + 0x80], rax",
        "mov dword ptr [rcx + 0x88], 0x202",
        "ret",
    )
}

/// Loads all registers and continues there. Uses 24 bytes below the new stack pointer,
/// which are free by the Windows calling convention.
#[unsafe(naked)]
pub unsafe extern "win64" fn restore(context: *const Context) -> ! {
    naked_asm!(
        "fxrstor [rcx + 0x100]",
        "mov eax, [rcx + 0x44]",
        "push rax",
        "popfq",
        "mov rax, [rcx + 0x98]",
        // The context itself may end right below the new stack pointer. Its last bytes are unused.
        "mov rdx, [rcx + 0xf8]",
        "mov [rax - 8], rdx",
        "mov rdx, [rcx + 0x78]",
        "mov [rax - 16], rdx",
        "mov rdx, [rcx + 0x80]",
        "mov [rax - 24], rdx",
        "mov rdx, [rcx + 0x88]",
        "mov rbx, [rcx + 0x90]",
        "mov rbp, [rcx + 0xa0]",
        "mov rsi, [rcx + 0xa8]",
        "mov rdi, [rcx + 0xb0]",
        "mov r8, [rcx + 0xb8]",
        "mov r9, [rcx + 0xc0]",
        "mov r10, [rcx + 0xc8]",
        "mov r11, [rcx + 0xd0]",
        "mov r12, [rcx + 0xd8]",
        "mov r13, [rcx + 0xe0]",
        "mov r14, [rcx + 0xe8]",
        "mov r15, [rcx + 0xf0]",
        "lea rsp, [rax - 24]",
        "pop rcx",
        "pop rax",
        "ret",
    )
}

/// Defines a function that calls `$target(context, a, b, c, d)`, where the context holds
/// the registers of the caller and a..d are the four register arguments.
macro_rules! with_caller_context {
    ($name:ident => $target:path) => {
        #[unsafe(naked)]
        pub unsafe extern "win64" fn $name() {
            std::arch::naked_asm!(
                "mov [rsp + 8], rcx",
                "mov [rsp + 16], rdx",
                "mov [rsp + 24], r8",
                "mov [rsp + 32], r9",
                "sub rsp, 0x508",
                "lea rcx, [rsp + 0x30]",
                "call {capture}",
                "lea rcx, [rsp + 0x30]",
                // Correct what the call above has shifted.
                "lea rax, [rsp + 0x510]",
                "mov [rcx + 0x98], rax",
                "mov rax, [rsp + 0x508]",
                "mov [rcx + 0xf8], rax",
                "mov rdx, [rsp + 0x510]",
                "mov r8, [rsp + 0x518]",
                "mov r9, [rsp + 0x520]",
                "mov rax, [rsp + 0x528]",
                "mov [rsp + 0x20], rax",
                "call {target}",
                "add rsp, 0x508",
                "ret",
                capture = sym $crate::exceptions::context::RtlCaptureContext,
                target = sym $target,
            )
        }
    };
}
pub(crate) use with_caller_context;
