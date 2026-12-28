//! setjmp and longjmp, with the Windows layout of `jmp_buf`.
//!
//! On Windows longjmp also runs the `__finally` blocks and destructors that it jumps
//! over. Here it only restores the registers.
use crate::modules::api;
use std::arch::naked_asm;

api! { raw: __intrinsic_setjmp __intrinsic_setjmpex _setjmp _setjmpex longjmp }

/// rcx is the buffer, rdx is the frame of the caller.
#[unsafe(naked)]
unsafe extern "win64" fn __intrinsic_setjmp() {
    naked_asm!(
        "mov [rcx], rdx",
        "mov [rcx + 0x08], rbx",
        "lea rax, [rsp + 8]", // the stack pointer after the return
        "mov [rcx + 0x10], rax",
        "mov [rcx + 0x18], rbp",
        "mov [rcx + 0x20], rsi",
        "mov [rcx + 0x28], rdi",
        "mov [rcx + 0x30], r12",
        "mov [rcx + 0x38], r13",
        "mov [rcx + 0x40], r14",
        "mov [rcx + 0x48], r15",
        "mov rax, [rsp]",
        "mov [rcx + 0x50], rax",
        "stmxcsr [rcx + 0x58]",
        "fnstcw [rcx + 0x5c]",
        "movups [rcx + 0x60], xmm6",
        "movups [rcx + 0x70], xmm7",
        "movups [rcx + 0x80], xmm8",
        "movups [rcx + 0x90], xmm9",
        "movups [rcx + 0xa0], xmm10",
        "movups [rcx + 0xb0], xmm11",
        "movups [rcx + 0xc0], xmm12",
        "movups [rcx + 0xd0], xmm13",
        "movups [rcx + 0xe0], xmm14",
        "movups [rcx + 0xf0], xmm15",
        "xor eax, eax",
        "ret",
    )
}
#[unsafe(naked)]
unsafe extern "win64" fn __intrinsic_setjmpex() {
    naked_asm!("jmp {}", sym __intrinsic_setjmp)
}
#[unsafe(naked)]
unsafe extern "win64" fn _setjmp() {
    naked_asm!("jmp {}", sym __intrinsic_setjmp)
}
#[unsafe(naked)]
unsafe extern "win64" fn _setjmpex() {
    naked_asm!("jmp {}", sym __intrinsic_setjmp)
}

/// rcx is the buffer, edx is the value setjmp returns; 0 becomes 1.
#[unsafe(naked)]
unsafe extern "win64" fn longjmp() {
    naked_asm!(
        "mov rbx, rcx",
        "mov esi, edx",
        "mov rcx, [rcx + 0x10]",
        "sub rsp, 0x28",
        "call {forget}",
        "mov rcx, rbx",
        "mov eax, esi",
        "test eax, eax",
        "jnz 2f",
        "inc eax",
        "2:",
        "mov rbx, [rcx + 0x08]",
        "mov rsp, [rcx + 0x10]",
        "mov rbp, [rcx + 0x18]",
        "mov rsi, [rcx + 0x20]",
        "mov rdi, [rcx + 0x28]",
        "mov r12, [rcx + 0x30]",
        "mov r13, [rcx + 0x38]",
        "mov r14, [rcx + 0x40]",
        "mov r15, [rcx + 0x48]",
        "ldmxcsr [rcx + 0x58]",
        "fldcw [rcx + 0x5c]",
        "movups xmm6, [rcx + 0x60]",
        "movups xmm7, [rcx + 0x70]",
        "movups xmm8, [rcx + 0x80]",
        "movups xmm9, [rcx + 0x90]",
        "movups xmm10, [rcx + 0xa0]",
        "movups xmm11, [rcx + 0xb0]",
        "movups xmm12, [rcx + 0xc0]",
        "movups xmm13, [rcx + 0xd0]",
        "movups xmm14, [rcx + 0xe0]",
        "movups xmm15, [rcx + 0xf0]",
        "jmp [rcx + 0x50]",
        forget = sym crate::exceptions::forget_passes_below,
    )
}
