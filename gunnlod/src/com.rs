//! COM objects written in Rust.
//!
//! A class lists its interfaces with `interfaces!`. Methods are `unsafe extern "win64" fn` whose
//! first parameter is `This<T>`, which gives access to the data of the object.
//!
//! An object has two counters, as Direct3D needs: the program's references, and all of them
//! including our own. A texture that is still bound lives on after the program has let it go.
use narrow::{List, Slot};
use std::ffi::c_void;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

pub type Guid = [u8; 16];
pub type Hresult = u32;

pub const S_OK: Hresult = 0;
pub const S_FALSE: Hresult = 1;
pub const E_NOTIMPL: Hresult = 0x8000_4001;
pub const E_NOINTERFACE: Hresult = 0x8000_4002;
pub const E_POINTER: Hresult = 0x8000_4003;
pub const E_FAIL: Hresult = 0x8000_4005;
pub const E_OUTOFMEMORY: Hresult = 0x8007_000e;
pub const E_INVALIDARG: Hresult = 0x8007_0057;
const DXGI_ERROR_NOT_FOUND: Hresult = 0x887a_0002;
const DXGI_ERROR_MORE_DATA: Hresult = 0x887a_0003;

/// Written as in the headers: `guid(0x11223344, 0x5566, 0x7788, 0x99aa_bbccddeeff00)`.
pub const fn guid(a: u32, b: u16, c: u16, d: u64) -> Guid {
    let (a, b, c, d) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes(), d.to_be_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}
pub const IUNKNOWN: Guid = guid(0, 0, 0, 0xc000_0000_0000_0046);

// --- Functions that the program calls ---

/// Where to note the stack pointer in the TEB when the program calls us, or 0.
static ENTRY_OFFSET: AtomicUsize = AtomicUsize::new(0);
/// Must be called before the first object is made.
pub fn init(entry_offset: usize) {
    ENTRY_OFFSET.store(entry_offset, SeqCst);
}

/// Small functions that differ only in two numbers, which are kept outside of the code.
///
/// Rosetta does not allow writing to a page while another thread runs code on it. So a page is
/// filled with copies of the function at once, and never changes after that.
struct Copies {
    /// The first unused copy, and how many there are.
    free: Mutex<(usize, usize)>,
}
impl Copies {
    /// The size of the code, a page of the processor. The numbers follow it.
    const PAGE: usize = 0x4000;
    const SIZE: usize = 32;

    const fn new() -> Copies {
        Copies { free: Mutex::new((0, 0)) }
    }
    /// The code consists of pieces. After each one comes the distance to a number, if it has one.
    fn get(&self, pieces: &[(&[u8], usize)], numbers: [usize; 2]) -> usize {
        extern "C" {
            fn mmap(a: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
            fn mprotect(a: *mut c_void, len: usize, prot: i32) -> i32;
        }
        /// Two numbers of 8 bytes.
        const NUMBERS: usize = 16;
        let mut free = self.free.lock().unwrap();
        unsafe {
            if free.1 == 0 {
                let page = mmap(std::ptr::null_mut(), 2 * Self::PAGE, 3, 0x1002, -1, 0);
                assert!(page as isize != -1, "no memory for code");
                let count = Self::PAGE / Self::SIZE;
                for i in 0..count {
                    let mut bytes = Vec::with_capacity(Self::SIZE);
                    for (piece, number) in pieces {
                        bytes.extend(*piece);
                        let next = i * Self::SIZE + bytes.len() + 4;
                        bytes.extend(((Self::PAGE + i * NUMBERS + number * 8 - next) as u32).to_le_bytes());
                    }
                    assert!(bytes.len() <= Self::SIZE);
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), page.cast::<u8>().add(i * Self::SIZE), bytes.len());
                }
                assert_eq!(mprotect(page, Self::PAGE, 5), 0, "no memory for code");
                *free = (page as usize, count);
            }
            let (at, left) = *free;
            let i = Self::PAGE / Self::SIZE - left;
            let page = at - i * Self::SIZE;
            ((page + Self::PAGE + i * NUMBERS) as *mut [usize; 2]).write(numbers);
            *free = (at + Self::SIZE, left - 1);
            at
        }
    }
}
/// The same for a method with a name, whose calls can be printed.
pub fn method(name: &'static str, function: usize, slot: Option<Slot>) -> usize {
    if narrow::is_on() {
        return slot.map(Slot::publish).unwrap_or_else(|| missing(name, "of 32 bits"));
    }
    let function = entry(function);
    crate::HOST.get().map_or(function, |host| (host.trace)(name, function))
}
/// The same for methods that are called too often to print them.
pub fn method_without_name(function: usize, slot: Option<Slot>) -> usize {
    match slot {
        Some(slot) if narrow::is_on() => slot.publish(),
        _ => entry(function),
    }
}
/// Notes the stack pointer and jumps to a function.
pub fn entry(function: usize) -> usize {
    let offset = ENTRY_OFFSET.load(SeqCst);
    if offset == 0 {
        return function;
    }
    let mut bytes = vec![0x65, 0x4c, 0x8b, 0x1c, 0x25, 0x30, 0, 0, 0]; // mov r11, gs:[0x30]
    bytes.extend([0x49, 0x89, 0xa3]); // mov [r11 + offset], rsp
    bytes.extend((offset as u32).to_le_bytes());
    bytes.extend([0xff, 0x25]); // jmp [function]
    static COPIES: Copies = Copies::new();
    COPIES.get(&[(&bytes, 0)], [function, 0])
}
/// A method that only reports that it is missing.
/// Programs of 32 bits expect that it removes its parameters, so there the name can end with their size: `Name@8`.
pub fn missing(class: &'static str, method: &'static str) -> usize {
    unsafe extern "win64" fn report(name: *const (&'static str, &'static str, AtomicU32)) -> Hresult {
        let (class, method, calls) = &*name;
        if calls.fetch_add(1, SeqCst) == 0 {
            eprintln!("suttung: {class}::{method} is not implemented");
        }
        E_NOTIMPL
    }
    let name = Box::leak(Box::new((class, method, AtomicU32::new(0)))) as *const _ as usize;
    if narrow::is_on() {
        unsafe extern "sysv64" fn adapt(name: usize, _: *const u32) -> u64 {
            report(name as *const _).into()
        }
        unsafe extern "sysv64" fn give_up(name: usize, _: *const u32) -> u64 {
            report(name as *const _);
            std::process::exit(127)
        }
        let size = method.rsplit_once('@').and_then(|(_, size)| size.parse().ok());
        let adapter = if size.is_some() { adapt } else { give_up };
        return Slot { adapter, target: name, pop: size.unwrap_or(0), is_float: 0 }.publish();
    }
    static COPIES: Copies = Copies::new();
    // mov rcx, [name]; jmp [report]
    COPIES.get(&[(&[0x48, 0x8b, 0x0d], 0), (&[0xff, 0x25], 1)], [name, report as *const () as usize])
}

// --- Objects ---

pub struct Interface {
    pub ids: Vec<Guid>,
    pub methods: Vec<usize>,
}
/// The addresses of methods as the program reads them.
pub fn table(methods: Vec<usize>) -> Vec<usize> {
    if !narrow::is_on() {
        return methods;
    }
    methods.chunks(2).map(|pair| pair[0] | pair.get(1).copied().unwrap_or(0) << 32).collect()
}
pub trait Class: Sized + 'static {
    /// The first interface is the main one. At most `FACES`.
    fn interfaces(&self) -> &'static [Interface];
    /// The program has got its first reference, or has let go of the last one.
    fn used(&self, _yes: bool) {}
    /// Answers questions for interfaces that belong to another object.
    unsafe fn other(_this: &Ref<Self>, _id: &Guid, _out: *mut usize) -> Option<Hresult> {
        None
    }
}
const FACES: usize = 8;

/// What an interface pointer points to.
#[repr(C)]
struct Face {
    methods: *const usize,
    object: *const c_void,
}
pub struct Object<T: Class> {
    faces: [Face; FACES],
    program: AtomicU32,
    all: AtomicU32,
    private: Mutex<Vec<(Guid, Private)>>,
    data: T,
}
unsafe impl<T: Class> Send for Object<T> {}
unsafe impl<T: Class> Sync for Object<T> {}
enum Private {
    Bytes(Vec<u8>),
    Unknown(Unknown),
}

/// One of our own references.
pub struct Ref<T: Class>(*const Object<T>);
unsafe impl<T: Class> Send for Ref<T> {}
unsafe impl<T: Class> Sync for Ref<T> {}
impl<T: Class> Ref<T> {
    pub fn new(data: T) -> Ref<T> {
        let interfaces = data.interfaces();
        assert!(interfaces.len() <= FACES);
        let object = Box::into_raw(Box::new(Object {
            faces: [const { Face { methods: std::ptr::null(), object: std::ptr::null() } }; FACES],
            program: AtomicU32::new(0),
            all: AtomicU32::new(1),
            private: Mutex::new(Vec::new()),
            data,
        }));
        for (i, interface) in interfaces.iter().enumerate() {
            unsafe { (*object).faces[i] = Face { methods: interface.methods.as_ptr(), object: object as *const c_void } };
        }
        Ref(object)
    }
    fn face(&self, i: usize) -> usize {
        unsafe { &(*self.0).faces[i] as *const Face as usize }
    }
    /// A new reference for the program, to the main interface.
    pub fn give(&self) -> usize {
        self.add_program();
        self.face(0)
    }
    /// The same if there is a place for it. It is common to pass null.
    pub unsafe fn give_to(&self, out: *mut usize) {
        if !out.is_null() {
            *out = self.give();
        }
    }
    /// The same with one of the other interfaces.
    pub unsafe fn give_as(&self, id: &Guid, out: *mut usize) {
        if let Some(address) = self.address_of(id).filter(|_| !out.is_null()) {
            self.add_program();
            *out = address;
        }
    }
    /// The pointer to another interface without a new reference.
    pub fn address_of(&self, id: &Guid) -> Option<usize> {
        self.interfaces().iter().position(|i| i.ids.contains(id)).map(|i| self.face(i))
    }
    /// The main interface pointer without a new reference.
    pub fn address(&self) -> usize {
        self.face(0)
    }
    fn add_program(&self) -> u32 {
        let object = unsafe { &*self.0 };
        let before = object.program.fetch_add(1, SeqCst);
        if before == 0 {
            object.all.fetch_add(1, SeqCst);
            object.data.used(true);
        }
        before + 1
    }
    fn release_program(&self) -> u32 {
        let object = unsafe { &*self.0 };
        let before = object.program.fetch_sub(1, SeqCst);
        if before == 1 {
            object.data.used(false);
            drop(Ref(self.0));
        }
        before.wrapping_sub(1)
    }
}
impl<T: Class> Clone for Ref<T> {
    fn clone(&self) -> Self {
        unsafe { (*self.0).all.fetch_add(1, SeqCst) };
        Ref(self.0)
    }
}
impl<T: Class> Drop for Ref<T> {
    fn drop(&mut self) {
        unsafe {
            if (*self.0).all.fetch_sub(1, SeqCst) == 1 {
                drop(Box::from_raw(self.0 as *mut Object<T>));
            }
        }
    }
}
impl<T: Class> Deref for Ref<T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &(*self.0).data }
    }
}
impl<T: Class> PartialEq for Ref<T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

/// A reference that only counts while the program uses the object which has it. Otherwise
/// two objects that need each other would never go away.
pub struct Back<T: Class>(*const Object<T>);
unsafe impl<T: Class> Send for Back<T> {}
unsafe impl<T: Class> Sync for Back<T> {}
impl<T: Class> Back<T> {
    pub fn new(object: &Ref<T>) -> Back<T> {
        Back(object.0)
    }
    /// To be called from `Class::used`.
    pub fn used(&self, yes: bool) {
        if yes {
            std::mem::forget(self.get());
        } else {
            drop(Ref(self.0));
        }
    }
    pub fn get(&self) -> Ref<T> {
        (*std::mem::ManuallyDrop::new(Ref(self.0))).clone()
    }
}

/// An interface pointer from the program to one of our objects.
#[repr(transparent)]
pub struct This<T: Class> {
    face: *const Face,
    class: PhantomData<T>,
}
narrow::plain_pointer!((T: Class) This<T>);
impl<T: Class> narrow::Shape for This<T> {
    type Guest = u32;
    const SAME: bool = false;
    unsafe fn widen(from: &u32) -> Self { from_address(*from as usize) }
    unsafe fn narrow(&self) -> u32 { self.face as usize as u32 }
}
impl<T: Class> Clone for This<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: Class> Copy for This<T> {}
impl<T: Class> This<T> {
    /// None for a null pointer.
    pub fn get(self) -> Option<Ref<T>> {
        (!self.face.is_null()).then(|| {
            let borrowed = std::mem::ManuallyDrop::new(Ref::<T>(unsafe { (*self.face).object } as *const Object<T>));
            (*borrowed).clone()
        })
    }
    /// Whether it is an interface of this object.
    pub fn is(self, object: &Ref<T>) -> bool {
        !self.face.is_null() && unsafe { (*self.face).object } as *const Object<T> == object.0
    }
    /// Our own reference to the object of a method call.
    pub fn object(self) -> Ref<T> {
        self.get().expect("a method was called on a null pointer")
    }
}
impl<T: Class> Deref for This<T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &(*((*self.face).object as *const Object<T>)).data }
    }
}
pub unsafe fn from_address<T: Class>(address: usize) -> This<T> {
    This { face: address as *const Face, class: PhantomData }
}
/// The object that one of our own functions hands out as the program would get it.
pub fn made<T: Class>(make: impl FnOnce(*mut usize) -> Hresult) -> Result<Ref<T>, Hresult> {
    let mut address = 0;
    let result = make(&mut address);
    if address == 0 {
        return Err(if result == S_OK { E_FAIL } else { result });
    }
    unsafe {
        let object = from_address::<T>(address).object();
        release(from_address::<T>(address));
        Ok(object)
    }
}
/// Reads an array of interface pointers. A null array counts as all null.
pub unsafe fn list<T: Class>(p: List<This<T>>, count: u32) -> Vec<Option<Ref<T>>> {
    (0..count as usize).map(|i| if p.is_null() { None } else { p.get(i).get() }).collect()
}

// --- IUnknown ---

pub unsafe extern "win64" fn query<T: Class>(this: This<T>, id: *const Guid, out: *mut usize) -> Hresult {
    if out.is_null() {
        return E_POINTER;
    }
    let object = this.object();
    match object.interfaces().iter().position(|i| *id == IUNKNOWN || i.ids.contains(&*id)) {
        Some(i) => {
            object.add_program();
            *out = object.face(i);
            S_OK
        }
        None => {
            *out = 0;
            T::other(&object, &*id, out).unwrap_or(E_NOINTERFACE)
        }
    }
}
pub unsafe extern "win64" fn add_ref<T: Class>(this: This<T>) -> u32 {
    this.object().add_program()
}
pub unsafe extern "win64" fn release<T: Class>(this: This<T>) -> u32 {
    this.object().release_program()
}

// --- Private data, which Direct3D and DXGI objects have ---

unsafe fn replace_private<T: Class>(this: This<T>, id: *const Guid, value: Option<Private>) -> Hresult {
    let object = this.object();
    let mut list = (*object.0).private.lock().unwrap();
    let old: Vec<_> = list.extract_if(.., |(i, _)| *i == *id).collect();
    list.extend(value.map(|v| (*id, v)));
    drop(list);
    drop(old); // may call the program
    S_OK
}
pub unsafe extern "win64" fn set_private<T: Class>(this: This<T>, id: *const Guid, len: u32, data: *const u8) -> Hresult {
    let bytes = (!data.is_null()).then(|| Private::Bytes(std::slice::from_raw_parts(data, len as usize).to_vec()));
    replace_private(this, id, bytes)
}
pub unsafe extern "win64" fn set_private_interface<T: Class>(this: This<T>, id: *const Guid, object: usize) -> Hresult {
    replace_private(this, id, Unknown::new(object).map(Private::Unknown))
}
pub unsafe extern "win64" fn get_private<T: Class>(this: This<T>, id: *const Guid, len: *mut u32, out: *mut u8) -> Hresult {
    let object = this.object();
    let list = (*object.0).private.lock().unwrap();
    let Some((_, value)) = list.iter().find(|(i, _)| *i == *id) else {
        *len = 0;
        return DXGI_ERROR_NOT_FOUND;
    };
    let address;
    let bytes = match value {
        Private::Bytes(bytes) => &bytes[..],
        Private::Unknown(u) => {
            address = u.0.to_le_bytes();
            &address
        }
    };
    let room = std::mem::replace(&mut *len, bytes.len() as u32);
    if out.is_null() {
        return S_OK;
    }
    if (room as usize) < bytes.len() {
        return DXGI_ERROR_MORE_DATA;
    }
    if let Private::Unknown(u) = value {
        std::mem::forget(u.clone());
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    S_OK
}

/// A reference to an object of the program.
pub struct Unknown(pub usize);
impl Unknown {
    /// Adds a reference. None for a null pointer.
    pub unsafe fn new(address: usize) -> Option<Unknown> {
        (address != 0).then(|| {
            Unknown::call(address, 1);
            Unknown(address)
        })
    }
    /// Calls AddRef or Release, which have the numbers 1 and 2.
    unsafe fn call(address: usize, method: usize) {
        if narrow::is_on() {
            let methods = *(address as *const u32) as usize as *const u32;
            narrow::call(*methods.add(method) as usize, &[address as u32]);
            return;
        }
        let methods = *(address as *const *const usize);
        let f: unsafe extern "win64" fn(usize) -> u32 = std::mem::transmute(*methods.add(method));
        f(address);
    }
}
impl Clone for Unknown {
    fn clone(&self) -> Self {
        unsafe { Unknown::new(self.0) }.unwrap()
    }
}
impl Drop for Unknown {
    fn drop(&mut self) {
        unsafe { Unknown::call(self.0, 2) }
    }
}

/// Lists the interfaces of a class. Each has its ids and its methods after those of IUnknown,
/// in the order of the header. A string in place of a function is a method that is missing.
#[macro_export]
macro_rules! interfaces {
    ($t:ty, $name:literal; $([$($id:expr),*] {$($method:tt)*})*) => {{
        static LIST: std::sync::OnceLock<Vec<$crate::com::Interface>> = std::sync::OnceLock::new();
        &LIST.get_or_init(|| vec![$($crate::com::Interface {
            ids: vec![$($id),*],
            methods: $crate::com::table(vec![
                $crate::com::method(concat!($name, "::QueryInterface"), $crate::com::query::<$t> as *const () as usize,
                    narrow::Signature::slot($crate::com::query::<$t> as unsafe extern "win64" fn(_, _, _) -> _)),
                $crate::com::method_without_name($crate::com::add_ref::<$t> as *const () as usize,
                    narrow::Signature::slot($crate::com::add_ref::<$t> as unsafe extern "win64" fn(_) -> _)),
                $crate::com::method_without_name($crate::com::release::<$t> as *const () as usize,
                    narrow::Signature::slot($crate::com::release::<$t> as unsafe extern "win64" fn(_) -> _)),
                $($crate::method!($name, $method)),*
            ]),
        }),*])[..]
    }};
}
#[macro_export]
macro_rules! method {
    ($name:literal, $missing:literal) => { $crate::com::missing($name, $missing) };
    // A generic function is written as (function::<T>).
    ($name:literal, ($function:expr)) => {
        $crate::com::method(concat!($name, "::", stringify!($function)), $function as *const () as usize,
            narrow::slot!($function))
    };
    ($name:literal, $function:ident) => {
        $crate::com::method(concat!($name, "::", stringify!($function)), $function as *const () as usize,
            narrow::slot!($function))
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct Probe(Arc<AtomicU32>);
    const PROBE: Guid = guid(1, 2, 3, 4);
    const SECOND: Guid = guid(5, 6, 7, 8);
    impl Class for Probe {
        fn interfaces(&self) -> &'static [Interface] {
            interfaces!(Probe, "Probe"; [PROBE] { number "Absent" } [SECOND] { number })
        }
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.0.fetch_add(100, SeqCst);
        }
    }
    unsafe extern "win64" fn number(this: This<Probe>) -> u32 {
        this.0.load(SeqCst)
    }
    unsafe fn call(object: usize, method: usize) -> u32 {
        let f: unsafe extern "win64" fn(usize) -> u32 = std::mem::transmute(*(*(object as *const *const usize)).add(method));
        f(object)
    }

    #[test]
    fn counting() {
        unsafe {
            let state = Arc::new(AtomicU32::new(7));
            let own = Ref::new(Probe(state.clone()));
            let first = own.give();
            let mut second = 0;
            assert_eq!(query(from_address::<Probe>(first), &SECOND, &mut second), S_OK);
            assert_ne!(first, second);
            assert_eq!((call(first, 3), call(second, 3), call(first, 4)), (7, 7, E_NOTIMPL));
            assert_eq!(query(from_address::<Probe>(first), &guid(9, 9, 9, 9), &mut second.clone()), E_NOINTERFACE);
            // An object of the program can be stored in another one.
            let holder = Ref::new(Probe(Arc::default()));
            let h = from_address::<Probe>(holder.address());
            assert_eq!(set_private_interface(h, &PROBE, first), S_OK);
            assert_eq!((call(second, 2), call(first, 2)), (2, 1));
            drop(holder);
            assert_eq!(state.load(SeqCst), 7);
            drop(own);
            assert_eq!(state.load(SeqCst), 107);
        }
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;

    /// Rosetta stopped the program when code was added to a page that was running.
    #[test]
    fn methods_are_made_while_others_run() {
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let mut made: Vec<unsafe extern "win64" fn() -> Hresult> = Vec::new();
                    for _ in 0..500 {
                        made.push(unsafe { std::mem::transmute(missing("Test", "Method")) });
                        for method in made.iter().rev().take(20) {
                            assert_eq!(unsafe { method() }, E_NOTIMPL);
                        }
                    }
                });
            }
        });
    }
}
