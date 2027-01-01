//! What parameters and structures look like for programs of 32 bits.
//!
//! Numbers of 32 bits and less are the same on both sides. Addresses, handles and lengths have half the size,
//! which also moves everything behind them in a structure. `Shape` describes a type in memory, and `Arg` a
//! parameter. A pointer to a structure with another form leads to a converted copy during the call, so functions
//! that keep such a pointer, or get an array, must know about programs of 32 bits themselves: see `List`.
//!
//! The compiler puts the conversion of a whole function together from these, see `Signature`.
use crate::gate::{self, Slot};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU32};
use std::sync::Mutex;

/// A type in memory.
pub trait Shape: Sized {
    /// The same for programs of 32 bits.
    type Guest;
    /// Both forms are equal, so nothing needs to be copied.
    const SAME: bool;
    /// Nobody has described the other form yet, see `unknown!`.
    const IS_KNOWN: bool = true;
    unsafe fn widen(from: &Self::Guest) -> Self;
    unsafe fn narrow(&self) -> Self::Guest;
}

/// For types that look the same on both sides.
#[macro_export]
macro_rules! same {
    ($($t:ty),* $(,)?) => { $(
        impl $crate::Shape for $t {
            type Guest = std::mem::MaybeUninit<$t>;
            const SAME: bool = true;
            unsafe fn widen(from: &Self::Guest) -> Self { std::ptr::read(from.as_ptr()) }
            unsafe fn narrow(&self) -> Self::Guest { std::ptr::read((self as *const Self).cast()) }
        }
    )* };
}
same!(u8, i8, u16, i16, u32, i32, u64, i64, f32, f64, bool, c_void, ());
same!(AtomicU32, AtomicI32, AtomicI64);

/// For structures with addresses, handles or lengths inside. Names all fields with their types.
#[macro_export]
macro_rules! shape {
    ($t:ident $(<$($p:ident),*>)? { $($field:ident: $of:ty),* $(,)? }) => {
        const _: () = {
            #[repr(C)]
            pub struct Guest $(<$($p: $crate::Shape),*>)? { $($field: <$of as $crate::Shape>::Guest),* }
            impl $(<$($p: $crate::Shape),*>)? $crate::Shape for $t $(<$($p),*>)? {
                type Guest = Guest $(<$($p),*>)?;
                const SAME: bool = false;
                unsafe fn widen(from: &Self::Guest) -> Self {
                    $t { $($field: <$of as $crate::Shape>::widen(&from.$field)),* }
                }
                unsafe fn narrow(&self) -> Self::Guest {
                    // Some of these are packed, so nothing can refer to a field.
                    Guest { $($field: $crate::Shape::narrow(&std::ptr::read_unaligned(&raw const self.$field))),* }
                }
            }
        };
    };
}

/// The same if the first field is the size of the structure, which has to fit the form.
#[macro_export]
macro_rules! sized_shape {
    ($t:ident { $size:ident: u32, $($field:ident: $of:ty),* $(,)? }) => {
        const _: () = {
            #[repr(C)]
            pub struct Guest { $size: u32, $($field: <$of as $crate::Shape>::Guest),* }
            const MORE: u32 = (size_of::<$t>() - size_of::<Guest>()) as u32;
            impl $crate::Shape for $t {
                type Guest = Guest;
                const SAME: bool = false;
                unsafe fn widen(from: &Guest) -> Self {
                    $t { $size: from.$size.saturating_add(MORE), $($field: <$of as $crate::Shape>::widen(&from.$field)),* }
                }
                unsafe fn narrow(&self) -> Guest {
                    Guest { $size: self.$size.saturating_sub(MORE), $($field: $crate::Shape::narrow(&self.$field)),* }
                }
            }
        };
    };
}
/// For types whose other form nobody has described yet. Functions with them are missing for programs of 32 bits.
#[macro_export]
macro_rules! unknown {
    ($($t:ty),* $(,)?) => { $(
        impl $crate::Shape for $t {
            type Guest = u32;
            const SAME: bool = false;
            const IS_KNOWN: bool = false;
            unsafe fn widen(_: &u32) -> Self { unreachable!() }
            unsafe fn narrow(&self) -> u32 { unreachable!() }
        }
    )* };
}

/// Handles like -1 have all bits set on both sides. Everything else is an address or a length.
pub fn widen(value: u32) -> usize {
    const SMALLEST_NEGATIVE: u32 = 0xffff_0000;
    if value >= SMALLEST_NEGATIVE { value as i32 as usize } else { value as usize }
}
impl Shape for usize {
    type Guest = u32;
    const SAME: bool = false;
    unsafe fn widen(from: &u32) -> usize { widen(*from) }
    unsafe fn narrow(&self) -> u32 { *self as u32 }
}
impl Shape for isize {
    type Guest = i32;
    const SAME: bool = false;
    unsafe fn widen(from: &i32) -> isize { *from as isize }
    unsafe fn narrow(&self) -> i32 { *self as i32 }
}
impl<T> Shape for *const T {
    type Guest = u32;
    const SAME: bool = false;
    unsafe fn widen(from: &u32) -> *const T { *from as usize as *const T }
    unsafe fn narrow(&self) -> u32 { *self as usize as u32 }
}
impl<T> Shape for *mut T {
    type Guest = u32;
    const SAME: bool = false;
    unsafe fn widen(from: &u32) -> *mut T { *from as usize as *mut T }
    unsafe fn narrow(&self) -> u32 { *self as usize as u32 }
}
impl<T: Shape, const N: usize> Shape for [T; N] {
    type Guest = [T::Guest; N];
    const SAME: bool = T::SAME;
    unsafe fn widen(from: &Self::Guest) -> Self { std::array::from_fn(|i| T::widen(&from[i])) }
    unsafe fn narrow(&self) -> Self::Guest { std::array::from_fn(|i| self[i].narrow()) }
}
impl<A: Shape, B: Shape> Shape for (A, B) {
    type Guest = Pair<A::Guest, B::Guest>;
    const SAME: bool = false;
    unsafe fn widen(from: &Self::Guest) -> Self { (A::widen(&from.0), B::widen(&from.1)) }
    unsafe fn narrow(&self) -> Self::Guest { Pair(self.0.narrow(), self.1.narrow()) }
}
#[repr(C)]
pub struct Pair<A, B>(A, B);

/// Reads a value in the form that the program uses.
pub unsafe fn read<T: Shape>(at: *const T) -> T {
    if gate::is_on() && !T::SAME { T::widen(&at.cast::<T::Guest>().read_unaligned()) } else { at.read_unaligned() }
}
pub unsafe fn write<T: Shape>(at: *mut T, value: T) {
    if gate::is_on() && !T::SAME { at.cast::<T::Guest>().write_unaligned(value.narrow()) } else { at.write_unaligned(value) }
}
/// The size of a value in the memory of the program.
/// Lends a value to the program, which gets its address and may change it.
pub fn lend<T: Shape, R>(value: &mut T, f: impl FnOnce(usize) -> R) -> R {
    if T::SAME || !crate::is_on() {
        return f(value as *mut T as usize);
    }
    unsafe {
        let mut guest = value.narrow();
        let result = f(&raw mut guest as usize);
        *value = T::widen(&guest);
        result
    }
}
pub fn size<T: Shape>() -> usize {
    if gate::is_on() && !T::SAME { size_of::<T::Guest>() } else { size_of::<T>() }
}

/// A pointer to one or more values in the form that the program uses. A function with such a parameter converts
/// what it reads and writes itself, so it can also keep the pointer.
#[repr(transparent)]
pub struct List<T>(pub *mut T);
impl<T> Clone for List<T> {
    fn clone(&self) -> Self { *self }
}
impl<T> Copy for List<T> {}
unsafe impl<T> Send for List<T> {}
unsafe impl<T> Sync for List<T> {}
impl<T: Shape> List<T> {
    pub fn is_null(self) -> bool {
        self.0.is_null()
    }
    pub fn address(self) -> usize {
        self.0 as usize
    }
    /// The address of an entry.
    pub fn at(self, i: usize) -> List<T> {
        List((self.0 as usize + i * size::<T>()) as *mut T)
    }
    pub unsafe fn get(self, i: usize) -> T {
        read(self.at(i).0)
    }
    pub unsafe fn set(self, i: usize, value: T) {
        write(self.at(i).0, value)
    }
    pub unsafe fn read(self) -> T {
        read(self.0)
    }
    pub unsafe fn write(self, value: T) {
        write(self.0, value)
    }
    pub unsafe fn to_vec(self, count: usize) -> Vec<T> {
        if self.is_null() { Vec::new() } else { (0..count).map(|i| self.get(i)).collect() }
    }
}
/// Both are pointers, so the caller of a function can make one out of the other.
impl<T> From<*const T> for List<T> {
    fn from(p: *const T) -> Self { List(p as *mut T) }
}
impl<T> From<*mut T> for List<T> {
    fn from(p: *mut T) -> Self { List(p) }
}

/// A field that structures of 32 bits do not have.
#[repr(transparent)]
#[derive(Clone, Copy, Default)]
pub struct OnlyWide<T>(pub T);
impl<T: Default> Shape for OnlyWide<T> {
    type Guest = ();
    const SAME: bool = false;
    unsafe fn widen(_: &()) -> Self { OnlyWide(T::default()) }
    unsafe fn narrow(&self) {}
}

/// A parameter of a function.
pub trait Arg: Sized {
    const IS_KNOWN: bool = true;
    /// How many words of 32 bits it takes on the stack.
    const WORDS: usize;
    /// What lives during a call from the program to us.
    type Held;
    unsafe fn take(at: *const u32) -> Self::Held;
    unsafe fn give(held: &mut Self::Held) -> Self;
    unsafe fn done(_held: Self::Held, _at: *const u32) {}
    /// What lives during a call from us to the program.
    type Lent;
    /// The parameter is in the low bits of a register, or of 8 bytes on the stack.
    unsafe fn lend(value: u64) -> Self::Lent;
    unsafe fn push(lent: &mut Self::Lent, to: &mut Vec<u32>);
    unsafe fn returned(_lent: Self::Lent, _value: u64) {}
}
macro_rules! numbers {
    ($($t:ty, $words:literal, $held:ident, |$read:ident| $take:expr, |$bits:ident, $to:ident| $push:expr;)*) => { $(
        impl Arg for $t {
            const WORDS: usize = $words;
            type Held = $t;
            unsafe fn take($read: *const u32) -> $t { $take }
            unsafe fn give($held: &mut $t) -> $t { *$held }
            type Lent = u64;
            unsafe fn lend(value: u64) -> u64 { value }
            unsafe fn push($bits: &mut u64, $to: &mut Vec<u32>) { $push }
        }
    )* };
}
numbers! {
    u8, 1, held, |at| *at as u8, |v, to| to.push(*v as u8 as u32);
    i8, 1, held, |at| *at as i8, |v, to| to.push(*v as i8 as u32);
    u16, 1, held, |at| *at as u16, |v, to| to.push(*v as u16 as u32);
    i16, 1, held, |at| *at as i16, |v, to| to.push(*v as i16 as u32);
    u32, 1, held, |at| *at, |v, to| to.push(*v as u32);
    i32, 1, held, |at| *at as i32, |v, to| to.push(*v as u32);
    f32, 1, held, |at| f32::from_bits(*at), |v, to| to.push(*v as u32);
    usize, 1, held, |at| widen(*at), |v, to| to.push(*v as u32);
    isize, 1, held, |at| *at as i32 as isize, |v, to| to.push(*v as u32);
    u64, 2, held, |at| at.cast::<u64>().read_unaligned(), |v, to| to.extend([*v as u32, (*v >> 32) as u32]);
    i64, 2, held, |at| at.cast::<i64>().read_unaligned(), |v, to| to.extend([*v as u32, (*v >> 32) as u32]);
    f64, 2, held, |at| at.cast::<f64>().read_unaligned(), |v, to| to.extend([*v as u32, (*v >> 32) as u32]);
}

/// The address from the program, and the converted value if it has another form.
pub struct Copied<T>(usize, Option<T>);
/// The address on our side, and the converted value.
pub struct Lowered<T: Shape>(usize, Option<Box<T::Guest>>);

macro_rules! pointers {
    ($($p:ty, $is_out:literal;)*) => { $(
        impl<T: Shape> Arg for $p {
            const IS_KNOWN: bool = T::IS_KNOWN;
            const WORDS: usize = 1;
            type Held = Copied<T>;
            unsafe fn take(at: *const u32) -> Copied<T> {
                let address = *at as usize;
                // Small numbers stand for other things than addresses.
                let is_other = !T::SAME && address >= 0x1_0000;
                Copied(address, is_other.then(|| T::widen(&(address as *const T::Guest).read_unaligned())))
            }
            unsafe fn give(held: &mut Copied<T>) -> $p {
                held.1.as_mut().map_or(held.0 as $p, |value| value as *mut T as $p)
            }
            unsafe fn done(held: Copied<T>, _at: *const u32) {
                if let Copied(address, Some(value)) = held {
                    if $is_out {
                        (address as *mut T::Guest).write_unaligned(value.narrow());
                    }
                    std::mem::forget(value); // the program has its contents now
                }
            }
            type Lent = Lowered<T>;
            unsafe fn lend(value: u64) -> Lowered<T> {
                let address = value as usize;
                let is_other = !T::SAME && address >= 0x1_0000;
                Lowered(address, is_other.then(|| Box::new((*(address as *const T)).narrow())))
            }
            unsafe fn push(lent: &mut Lowered<T>, to: &mut Vec<u32>) {
                to.push(lent.1.as_mut().map_or(lent.0 as u32, |value| &raw mut **value as usize as u32));
            }
            unsafe fn returned(lent: Lowered<T>, _value: u64) {
                if let (true, Lowered(address, Some(value))) = ($is_out, lent) {
                    (address as *mut T).write(T::widen(&value));
                }
            }
        }
    )* };
}
pointers! { *const T, false; *mut T, true; }

/// For parameters that are a pointer, or a type around one, which needs no conversion.
#[macro_export]
macro_rules! plain_pointer {
    ($(($($g:tt)*) $t:ty),* $(,)?) => { $(
        impl<$($g)*> $crate::Arg for $t {
            const WORDS: usize = 1;
            type Held = usize;
            unsafe fn take(at: *const u32) -> usize { *at as usize }
            unsafe fn give(held: &mut usize) -> Self { std::mem::transmute_copy(held) }
            type Lent = u64;
            unsafe fn lend(value: u64) -> u64 { value }
            unsafe fn push(lent: &mut u64, to: &mut Vec<u32>) { to.push(*lent as u32) }
        }
    )* };
}
plain_pointer!((T) List<T>);

/// The result of a function.
pub trait Outcome {
    const IS_FLOAT: bool = false;
    /// The bits of EDX and EAX, or of a double.
    fn bits(self) -> u64;
    fn from_bits(bits: u64) -> Self;
}
macro_rules! outcomes {
    ($($t:ty, |$v:ident| $to:expr, |$b:ident| $from:expr;)*) => { $(
        impl Outcome for $t {
            fn bits(self) -> u64 { let $v = self; $to }
            fn from_bits($b: u64) -> Self { $from }
        }
    )* };
}
outcomes! {
    (), |_v| 0, |_b| ();
    u8, |v| v.into(), |b| b as u8;
    i8, |v| v as u32 as u64, |b| b as i8;
    u16, |v| v.into(), |b| b as u16;
    i16, |v| v as u32 as u64, |b| b as i16;
    u32, |v| v.into(), |b| b as u32;
    i32, |v| v as u32 as u64, |b| b as i32;
    usize, |v| v as u32 as u64, |b| widen(b as u32);
    isize, |v| v as u32 as u64, |b| b as i32 as isize;
    u64, |v| v, |b| b;
    i64, |v| v as u64, |b| b as i64;
    bool, |v| v as u64, |b| b as u8 != 0;
}
impl<F: Copy> Outcome for Option<F> where Option<F>: Callback {
    fn bits(self) -> u64 { self.address() }
    fn from_bits(bits: u64) -> Self { Self::from_address(bits as u32 as usize) }
}
/// A function of the program, which our side sees as one of its own.
pub trait Callback {
    /// Its address for the program.
    fn address(self) -> u64;
    fn from_address(address: usize) -> Self;
}
/// The function of the program that one from `callback` leads to.
fn target_of(function: usize) -> Option<usize> {
    MADE.lock().unwrap().iter().find(|(_, _, made)| *made == function).map(|(_, target, _)| *target)
}
impl Outcome for f64 {
    const IS_FLOAT: bool = true;
    fn bits(self) -> u64 { self.to_bits() }
    fn from_bits(bits: u64) -> f64 { f64::from_bits(bits) }
}
impl Outcome for f32 {
    const IS_FLOAT: bool = true;
    fn bits(self) -> u64 { f64::from(self).to_bits() }
    fn from_bits(bits: u64) -> f32 { f64::from_bits(bits) as f32 }
}
impl<T> Outcome for *const T {
    fn bits(self) -> u64 { self as usize as u32 as u64 }
    fn from_bits(bits: u64) -> Self { bits as u32 as usize as Self }
}
impl<T> Outcome for *mut T {
    fn bits(self) -> u64 { self as usize as u32 as u64 }
    fn from_bits(bits: u64) -> Self { bits as u32 as usize as Self }
}
/// The type `!` cannot be named here in this version of Rust, but it can be found as the result of a function.
pub trait Function {
    type Result;
}
impl<T> Function for fn() -> T {
    type Result = T;
}
impl Outcome for <fn() -> ! as Function>::Result {
    fn bits(self) -> u64 { self }
    fn from_bits(_bits: u64) -> Self { panic!("a function returned that never does") }
}

/// A pointer to a function with the convention of Windows for 64 bits.
pub trait Signature: Copy {
    /// For programs of 32 bits that call it.
    fn slot(self) -> Option<Slot>;
    /// A function with this type that calls one of a program of 32 bits.
    fn from_program(address: usize) -> Self;
}

/// The runner, the target and the function that was made for them.
static MADE: Mutex<Vec<(usize, usize, usize)>> = Mutex::new(Vec::new());
/// Makes a function that notes which one is meant, and goes on to one that knows the types.
fn callback(runner: usize, target: usize) -> usize {
    static FREE: Mutex<(usize, usize)> = Mutex::new((0, 0));
    const SIZE: usize = 16;
    const HALF: usize = crate::low::UNIT / 2;
    let mut known = MADE.lock().unwrap();
    if let Some((_, _, made)) = known.iter().find(|(r, t, _)| (*r, *t) == (runner, target)) {
        return *made;
    }
    let mut free = FREE.lock().unwrap();
    if free.1 == 0 {
        extern "C" {
            fn mprotect(a: *mut c_void, len: usize, prot: i32) -> i32;
        }
        let page = crate::low::take(crate::low::Place::Last(0), 2 * HALF, 3).expect("no memory for functions");
        for i in 0..HALF / SIZE {
            let at = page + i * SIZE;
            // The numbers are as far away as from any other copy.
            let mut code = vec![0x4c, 0x8b, 0x1d]; // mov r11, [target]
            code.extend((HALF as u32 - 7).to_le_bytes());
            code.extend([0xff, 0x25]); // jmp [runner]
            code.extend((HALF as u32 - 13 + 8).to_le_bytes());
            unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len()) };
        }
        unsafe { mprotect(page as *mut c_void, HALF, 5) };
        *free = (page, HALF / SIZE);
    }
    let (at, left) = *free;
    unsafe { ((at + HALF) as *mut [usize; 2]).write([target, runner]) };
    *free = (at + SIZE, left - 1);
    known.push((runner, target, at));
    at
}

macro_rules! signatures {
    ($([$($p:ident $held:ident $i:tt),*])*) => { $(
        impl<$($p: Arg,)* R: Outcome> Signature for unsafe extern "win64" fn($($p),*) -> R {
            #[allow(unused, non_snake_case)]
            fn slot(self) -> Option<Slot> {
                unsafe extern "sysv64" fn adapt<$($p: Arg,)* R: Outcome>(target: usize, at: *const u32) -> u64 {
                    let f: unsafe extern "win64" fn($($p),*) -> R = std::mem::transmute(target);
                    let start = at;
                    $(let mut $held = $p::take(at); let at = at.add($p::WORDS);)*
                    let result = f($($p::give(&mut $held)),*);
                    let at = start;
                    $($p::done($held, at); let at = at.add($p::WORDS);)*
                    result.bits()
                }
                (true $(&& $p::IS_KNOWN)*).then(|| Slot {
                    adapter: adapt::<$($p,)* R>,
                    target: self as usize,
                    pop: (0 $(+ $p::WORDS)*) as u32 * 4,
                    is_float: R::IS_FLOAT as u32,
                })
            }
            #[allow(unused, non_snake_case)]
            fn from_program(address: usize) -> Self {
                unsafe extern "win64" fn run<$($p: Arg,)* R: Outcome>(target: usize, slots: *const u64) -> u64 {
                    $(let mut $held = $p::lend(*slots.add($i));)*
                    let mut parameters = Vec::with_capacity(8);
                    $($p::push(&mut $held, &mut parameters);)*
                    let result = gate::call(target, &parameters);
                    $($p::returned($held, 0);)*
                    // The result of a function with a wider type than 32 bits may be negative.
                    widened::<R>(result)
                }
                #[unsafe(naked)]
                unsafe extern "win64" fn enter<$($p: Arg,)* R: Outcome>() {
                    std::arch::naked_asm!(
                        "mov [rsp + 8], rcx",
                        "mov [rsp + 16], rdx",
                        "mov [rsp + 24], r8",
                        "mov [rsp + 32], r9",
                        "mov rcx, r11",
                        "lea rdx, [rsp + 8]",
                        "sub rsp, 0x28",
                        "call {run}",
                        "add rsp, 0x28",
                        "ret",
                        run = sym run::<$($p,)* R>,
                    )
                }
                let made = callback(enter::<$($p,)* R> as *const () as usize, address);
                unsafe { std::mem::transmute::<usize, Self>(made) }
            }
        }
    )* };
}
/// The result as our side expects it in RAX.
fn widened<R: Outcome>(bits: u64) -> u64 {
    let value = std::mem::ManuallyDrop::new(R::from_bits(bits));
    let mut out = 0u64;
    let len = size_of::<R>().min(8);
    unsafe { std::ptr::copy_nonoverlapping((&raw const value).cast::<u8>(), (&raw mut out).cast::<u8>(), len) };
    out
}
signatures! {
    []
    [A a 0]
    [A a 0, B b 1]
    [A a 0, B b 1, C c 2]
    [A a 0, B b 1, C c 2, D d 3]
    [A a 0, B b 1, C c 2, D d 3, E e 4]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8, J k 9]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8, J k 9, K l 10]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8, J k 9, K l 10, L m 11]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8, J k 9, K l 10, L m 11, M n 12]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8, J k 9, K l 10, L m 11, M n 12, N o 13]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8, J k 9, K l 10, L m 11, M n 12, N o 13, O p 14]
    [A a 0, B b 1, C c 2, D d 3, E e 4, F g 5, G h 6, H i 7, I j 8, J k 9, K l 10, L m 11, M n 12, N o 13, O p 14, P q 15]
}

/// A function of the program, from its address.
pub unsafe fn function_at<F: Signature>(address: usize) -> F {
    if crate::is_on() {
        return F::from_program(address);
    }
    assert!(size_of::<F>() == size_of::<usize>());
    std::mem::transmute_copy(&address)
}
/// A method of an object of the program, by its place in the table.
pub unsafe fn method<F: Signature>(object: usize, place: usize) -> F {
    let table = List(object as *mut usize).read();
    function_at(List(table as *mut usize).get(place))
}

/// Functions of the program as parameters. Our side gets one that it can call like any other.
macro_rules! callbacks {
    ($([$($p:ident),*])*) => { $(
        impl<$($p: Arg,)* R: Outcome> Arg for unsafe extern "win64" fn($($p),*) -> R {
            const IS_KNOWN: bool = true $(&& $p::IS_KNOWN)*;
            const WORDS: usize = 1;
            type Held = usize;
            unsafe fn take(at: *const u32) -> usize { *at as usize }
            unsafe fn give(held: &mut usize) -> Self { Self::from_program(*held) }
            type Lent = u64;
            unsafe fn lend(value: u64) -> u64 { value }
            unsafe fn push(lent: &mut u64, to: &mut Vec<u32>) { to.push(*lent as u32) }
        }
        impl<$($p: Arg,)* R: Outcome> Arg for Option<unsafe extern "win64" fn($($p),*) -> R> {
            const IS_KNOWN: bool = true $(&& $p::IS_KNOWN)*;
            const WORDS: usize = 1;
            type Held = usize;
            unsafe fn take(at: *const u32) -> usize { *at as usize }
            unsafe fn give(held: &mut usize) -> Self {
                (*held != 0).then(|| <unsafe extern "win64" fn($($p),*) -> R>::from_program(*held))
            }
            type Lent = u64;
            unsafe fn lend(value: u64) -> u64 { value }
            unsafe fn push(lent: &mut u64, to: &mut Vec<u32>) { to.push(*lent as u32) }
        }
        impl<$($p: Arg,)* R: Outcome> Shape for Option<unsafe extern "win64" fn($($p),*) -> R> {
            type Guest = u32;
            const SAME: bool = false;
            unsafe fn widen(from: &u32) -> Self {
                (*from != 0).then(|| <unsafe extern "win64" fn($($p),*) -> R>::from_program(*from as usize))
            }
            unsafe fn narrow(&self) -> u32 { self.address() as u32 }
        }
        impl<$($p: Arg,)* R: Outcome> Callback for Option<unsafe extern "win64" fn($($p),*) -> R> {
            fn address(self) -> u64 {
                let Some(f) = self else { return 0 };
                // One of our own gets a form that the program can call.
                target_of(f as usize).or_else(|| f.slot().map(Slot::publish)).unwrap_or(0) as u64
            }
            fn from_address(address: usize) -> Self {
                (address != 0).then(|| <unsafe extern "win64" fn($($p),*) -> R>::from_program(address))
            }
        }
    )* };
}
callbacks! {
    [] [A] [A, B] [A, B, C] [A, B, C, D] [A, B, C, D, E] [A, B, C, D, E, F] [A, B, C, D, E, F, G] [A, B, C, D, E, F, G, H]
    [A, B, C, D, E, F, G, H, I]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{function, low};

    #[repr(C)]
    struct Message {
        window: usize,
        number: u32,
        l: isize,
        time: u64,
    }
    shape!(Message { window: usize, number: u32, l: isize, time: u64 });

    unsafe extern "win64" fn mix(a: u32, b: usize, c: u64, d: f64, e: i16, m: *mut Message) -> isize {
        assert_eq!((a, b, c, d, e), (1, usize::MAX, 0x1234_5678_9abc_def0, 2.5, -3));
        assert_eq!(((*m).window, (*m).number, (*m).l, (*m).time), (7, 8, -9, 10));
        (*m).l = -20;
        -5
    }
    unsafe extern "win64" fn half(x: f32) -> f64 {
        x as f64 / 2.0
    }
    unsafe extern "win64" fn apply(f: unsafe extern "win64" fn(usize, *mut Message) -> isize, m: *mut Message) -> isize {
        f(5, m) + 1
    }

    /// A stack and a block for FS, as `thread` has them for a program.
    fn on_low_stack(f: extern "C" fn(*mut c_void) -> *mut c_void) {
        extern "C" {
            fn pthread_attr_init(a: *mut [u64; 8]) -> i32;
            fn pthread_attr_setstack(a: *mut [u64; 8], at: *mut c_void, size: usize) -> i32;
            fn pthread_create(t: *mut usize, a: *const [u64; 8], f: extern "C" fn(*mut c_void) -> *mut c_void, p: *mut c_void) -> i32;
            fn pthread_join(t: usize, out: *mut *mut c_void) -> i32;
        }
        unsafe {
            let (mut attributes, mut thread) = ([0; 8], 0);
            let size = 1 << 20;
            let stack = low::take(low::Place::Last(0), size, 3).unwrap();
            pthread_attr_init(&mut attributes);
            assert_eq!(pthread_attr_setstack(&mut attributes, stack as *mut c_void, size), 0);
            assert_eq!(pthread_create(&mut thread, &attributes, f, std::ptr::null_mut()), 0);
            pthread_join(thread, std::ptr::null_mut());
        }
    }
    extern "C" fn body(_: *mut c_void) -> *mut c_void {
        let block = low::take(low::Place::Last(0), low::UNIT, 3).unwrap();
        unsafe { *((block + 0x18) as *mut u32) = 0xabcd };
        let thread = gate::Thread::new(block);
        thread.enter();
        let mix = function!(mix).slot().unwrap().publish();
        let half = function!(half).slot().unwrap().cdecl().publish();
        let apply = function!(apply).slot().unwrap().publish();
        let m = low::allocate(24, 16);
        let mut code: Vec<u8> = Vec::new();
        let put32 = |code: &mut Vec<u8>, op: &[u8], v: u32| {
            code.extend(op);
            code.extend(v.to_le_bytes());
        };
        // int first(): mix(1, -1, 0x123456789abcdef0, 2.5, -3, m), checks that ESP is right again
        code.extend([0x55, 0x89, 0xe5]); // push ebp; mov ebp, esp
        put32(&mut code, &[0x68], m as u32);
        put32(&mut code, &[0x68], -3i32 as u32);
        put32(&mut code, &[0x68], (2.5f64.to_bits() >> 32) as u32);
        put32(&mut code, &[0x68], 2.5f64.to_bits() as u32);
        put32(&mut code, &[0x68], 0x1234_5678);
        put32(&mut code, &[0x68], 0x9abc_def0);
        put32(&mut code, &[0x68], u32::MAX);
        put32(&mut code, &[0x68], 1);
        put32(&mut code, &[0xb8], mix as u32);
        // call eax; cmp esp, ebp; jne bad; pop ebp; ret; bad: ud2
        code.extend([0xff, 0xd0, 0x39, 0xec, 0x75, 0x02, 0x5d, 0xc3, 0x0f, 0x0b]);
        code.resize(0x80, 0xcc);
        // int second(float x): half(x), which comes back on the stack for floating points
        code.extend([0xff, 0x74, 0x24, 0x04]); // push [esp + 4]
        put32(&mut code, &[0xb8], half as u32);
        // call eax; fistp dword ptr [esp]; pop eax; ret
        code.extend([0xff, 0xd0, 0xdb, 0x1c, 0x24, 0x58, 0xc3]);
        code.resize(0xc0, 0xcc);
        // int __stdcall third(int a, struct message *m): m->number += a; return m->l + fs:[0x18]
        code.extend([0x8b, 0x44, 0x24, 0x04, 0x8b, 0x54, 0x24, 0x08]); // mov eax, [esp + 4]; mov edx, [esp + 8]
        code.extend([0x01, 0x42, 0x04, 0x8b, 0x42, 0x08]); // add [edx + 4], eax; mov eax, [edx + 8]
        code.extend([0x64, 0x03, 0x05, 0x18, 0, 0, 0, 0xc2, 0x08, 0x00]); // add eax, fs:[0x18]; ret 8
        code.resize(0x100, 0xcc);
        let page = low::take(low::Place::First, low::UNIT, 7).unwrap();
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
            write(m as *mut Message, Message { window: 7, number: 8, l: -9, time: 10 });
            assert_eq!(gate::call(page, &[]) as i32, -5);
            let after = read(m as *const Message);
            assert_eq!((after.window, after.l, after.time), (7, -20, 10));
            assert_eq!(gate::call(apply, &[(page + 0xc0) as u32, m as u32]) as i32, 0xabcd - 20 + 1);
            assert_eq!(read(m as *const Message).number, 13);
            assert_eq!(gate::call(page + 0x80, &[84f32.to_bits()]) as u32, 42);
            let start = std::time::Instant::now();
            for _ in 0..100_000 {
                write(m as *mut Message, Message { window: 7, number: 8, l: -9, time: 10 });
                gate::call(page, &[]);
            }
            eprintln!("a call to the program and back into us: {:?}", start.elapsed() / 100_000);
        }
        std::ptr::null_mut()
    }
    #[test]
    fn both_ways() {
        gate::start();
        on_low_stack(body);
    }
}

/// An address that the program never sees if it has 32 bits. `K` knows what it gets instead.
#[repr(transparent)]
pub struct Translated<K>(pub *mut c_void, std::marker::PhantomData<K>);
pub trait Translation {
    fn from_program(at: usize) -> usize;
    fn for_program(at: usize) -> usize;
}
impl<K> Clone for Translated<K> {
    fn clone(&self) -> Self { *self }
}
impl<K> Copy for Translated<K> {}
impl<K> PartialEq for Translated<K> {
    fn eq(&self, other: &Self) -> bool { self.0 == other.0 }
}
impl<K> Translated<K> {
    pub const fn new(p: *mut c_void) -> Self {
        Translated(p, std::marker::PhantomData)
    }
    pub const fn null() -> Self {
        Self::new(std::ptr::null_mut())
    }
    pub fn is_null(self) -> bool {
        self.0.is_null()
    }
}
impl<K: Translation> Arg for Translated<K> {
    const WORDS: usize = 1;
    type Held = usize;
    unsafe fn take(at: *const u32) -> usize { *at as usize }
    unsafe fn give(held: &mut usize) -> Self { Self::new(K::from_program(*held) as *mut c_void) }
    type Lent = u64;
    unsafe fn lend(value: u64) -> u64 { value }
    unsafe fn push(lent: &mut u64, to: &mut Vec<u32>) { to.push(K::for_program(*lent as usize) as u32) }
}
impl<K: Translation> Outcome for Translated<K> {
    fn bits(self) -> u64 { K::for_program(self.0 as usize) as u64 }
    fn from_bits(bits: u64) -> Self { Self::new(K::from_program(bits as u32 as usize) as *mut c_void) }
}
impl<K: Translation> Shape for Translated<K> {
    type Guest = u32;
    const SAME: bool = false;
    unsafe fn widen(from: &u32) -> Self { Self::new(K::from_program(*from as usize) as *mut c_void) }
    unsafe fn narrow(&self) -> u32 { K::for_program(self.0 as usize) as u32 }
}
