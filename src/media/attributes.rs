//! Lists of values under GUIDs (IMFAttributes). Many other interfaces start with its methods.
use super::*;

#[derive(Clone)]
pub enum Value {
    Number(u32),
    Long(u64),
    Double(f64),
    Guid(Guid),
    /// Without the zero at the end.
    Text(Vec<u16>),
    Bytes(Vec<u8>),
    Object(Unknown),
}
impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        use Value::*;
        match (self, other) {
            (Number(a), Number(b)) => a == b,
            (Long(a), Long(b)) => a == b,
            (Double(a), Double(b)) => a == b,
            (Guid(a), Guid(b)) => a == b,
            (Text(a), Text(b)) => a == b,
            (Bytes(a), Bytes(b)) => a == b,
            (Object(a), Object(b)) => a.0 == b.0,
            _ => false,
        }
    }
}
impl Value {
    fn kind(&self) -> u16 {
        match self {
            Value::Number(_) => vt::UI4,
            Value::Long(_) => vt::UI8,
            Value::Double(_) => vt::R8,
            Value::Guid(_) => vt::CLSID,
            Value::Text(_) => vt::LPWSTR,
            Value::Bytes(_) => vt::BYTES,
            Value::Object(_) => vt::UNKNOWN,
        }
    }
    /// A copy that the program frees with PropVariantClear.
    unsafe fn to_variant(&self) -> Variant {
        let data = match self {
            Value::Number(n) => [*n as usize, 0],
            Value::Long(n) => [*n as usize, 0],
            Value::Double(n) => [n.to_bits() as usize, 0],
            Value::Guid(g) => [task_memory(g), 0],
            Value::Text(t) => [task_text(t), 0],
            Value::Bytes(b) => [b.len(), task_memory(b)],
            Value::Object(o) => [give_unknown(o), 0],
        };
        Variant { kind: self.kind(), data, ..Variant::default() }
    }
    unsafe fn from_variant(v: &Variant) -> Option<Value> {
        Some(match v.kind {
            vt::UI4 => Value::Number(v.data[0] as u32),
            vt::UI8 => Value::Long(v.data[0] as u64),
            vt::R8 => Value::Double(f64::from_bits(v.data[0] as u64)),
            vt::CLSID => Value::Guid(*(v.data[0] as *const Guid)),
            vt::LPWSTR => Value::Text(units(v.data[0] as *const u16)),
            vt::BYTES => Value::Bytes(std::slice::from_raw_parts(v.data[1] as *const u8, v.data[0] as u32 as usize).to_vec()),
            vt::UNKNOWN => Value::Object(Unknown::new(v.data[0])?),
            _ => return None,
        })
    }
}

#[derive(Default)]
pub struct Store(Mutex<Vec<(Guid, Value)>>);
impl Store {
    pub fn with(values: Vec<(Guid, Value)>) -> Store {
        Store(Mutex::new(values))
    }
    pub fn get(&self, key: &Guid) -> Option<Value> {
        self.0.lock().unwrap().iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }
    /// The old value is dropped after the lock is free, since that may call the program.
    pub fn set(&self, key: Guid, value: Value) {
        let mut list = self.0.lock().unwrap();
        let old = match list.iter_mut().find(|(k, _)| *k == key) {
            Some((_, v)) => Some(std::mem::replace(v, value)),
            None => {
                list.push((key, value));
                None
            }
        };
        drop(list);
        drop(old);
    }
    pub fn number(&self, key: &Guid) -> Option<u32> {
        if let Some(Value::Number(n)) = self.get(key) { Some(n) } else { None }
    }
    pub fn guid(&self, key: &Guid) -> Option<Guid> {
        if let Some(Value::Guid(g)) = self.get(key) { Some(g) } else { None }
    }
    pub fn object(&self, key: &Guid) -> Option<Unknown> {
        if let Some(Value::Object(o)) = self.get(key) { Some(o) } else { None }
    }
    pub fn all(&self) -> Vec<(Guid, Value)> {
        self.0.lock().unwrap().clone()
    }
}

pub trait HasStore: Class {
    fn store(&self) -> &Store;
}

/// Like `interfaces!`, but the first interface has the methods of IMFAttributes in front.
macro_rules! with_attributes {
    ($t:ty, $name:literal; [$($id:expr),*] { $($method:tt)* } $($rest:tt)*) => {{
        use $crate::media::attributes as a;
        gunnlod::interfaces!($t, $name; [a::IMF_ATTRIBUTES $(, $id)*] {
            (a::GetItem::<$t>) (a::GetItemType::<$t>) "CompareItem" "Compare" (a::GetUINT32::<$t>) (a::GetUINT64::<$t>)
            (a::GetDouble::<$t>) (a::GetGUID::<$t>) (a::GetStringLength::<$t>) (a::GetString::<$t>)
            (a::GetAllocatedString::<$t>) (a::GetBlobSize::<$t>) (a::GetBlob::<$t>) (a::GetAllocatedBlob::<$t>)
            (a::GetUnknown::<$t>) (a::SetItem::<$t>) (a::DeleteItem::<$t>) (a::DeleteAllItems::<$t>) (a::SetUINT32::<$t>)
            (a::SetUINT64::<$t>) (a::SetDouble::<$t>) (a::SetGUID::<$t>) (a::SetString::<$t>) (a::SetBlob::<$t>)
            (a::SetUnknown::<$t>) (a::LockStore::<$t>) (a::LockStore::<$t>) (a::GetCount::<$t>) (a::GetItemByIndex::<$t>)
            (a::CopyAllItems::<$t>) $($method)*
        } $($rest)*)
    }};
}
pub(super) use with_attributes;

pub const IMF_ATTRIBUTES: Guid = guid(0x2cd2d921, 0xc447, 0x44a7, 0xa13c_4adabfc247e3);

/// An object that has nothing else.
pub struct Attributes(pub Store);
impl Class for Attributes {
    fn interfaces(&self) -> &'static [Interface] {
        with_attributes!(Attributes, "IMFAttributes"; [] {})
    }
}
impl HasStore for Attributes {
    fn store(&self) -> &Store {
        &self.0
    }
}

pub unsafe extern "win64" fn GetItem<T: HasStore>(this: This<T>, key: *const Guid, out: *mut Variant) -> Hresult {
    let Some(value) = this.store().get(&*key) else { return MF_E_ATTRIBUTENOTFOUND };
    if !out.is_null() {
        *out = value.to_variant();
    }
    S_OK
}
pub unsafe extern "win64" fn GetItemType<T: HasStore>(this: This<T>, key: *const Guid, out: *mut u32) -> Hresult {
    let Some(value) = this.store().get(&*key) else { return MF_E_ATTRIBUTENOTFOUND };
    *out = value.kind().into();
    S_OK
}

/// Defines the methods that get and set one kind of value.
macro_rules! simple {
    ($get:ident $set:ident $kind:ident $t:ty) => {
        pub unsafe extern "win64" fn $get<T: HasStore>(this: This<T>, key: *const Guid, out: *mut $t) -> Hresult {
            match this.store().get(&*key) {
                Some(Value::$kind(value)) => out.write(value),
                Some(_) => return MF_E_INVALIDTYPE,
                None => return MF_E_ATTRIBUTENOTFOUND,
            }
            S_OK
        }
        pub unsafe extern "win64" fn $set<T: HasStore>(this: This<T>, key: *const Guid, value: $t) -> Hresult {
            this.store().set(*key, Value::$kind(value));
            S_OK
        }
    };
}
// parameters: 3 GetUINT32 SetUINT32 GetUINT64 SetUINT64 GetDouble SetDouble
simple!(GetUINT32 SetUINT32 Number u32);
simple!(GetUINT64 SetUINT64 Long u64);
simple!(GetDouble SetDouble Double f64);

pub unsafe extern "win64" fn GetGUID<T: HasStore>(this: This<T>, key: *const Guid, out: *mut Guid) -> Hresult {
    match this.store().get(&*key) {
        Some(Value::Guid(value)) => *out = value,
        Some(_) => return MF_E_INVALIDTYPE,
        None => return MF_E_ATTRIBUTENOTFOUND,
    }
    S_OK
}
pub unsafe extern "win64" fn SetGUID<T: HasStore>(this: This<T>, key: *const Guid, value: *const Guid) -> Hresult {
    this.store().set(*key, Value::Guid(*value));
    S_OK
}

fn text<T: HasStore>(this: This<T>, key: &Guid) -> Result<Vec<u16>, Hresult> {
    match this.store().get(key) {
        Some(Value::Text(text)) => Ok(text),
        Some(_) => Err(MF_E_INVALIDTYPE),
        None => Err(MF_E_ATTRIBUTENOTFOUND),
    }
}
pub unsafe extern "win64" fn GetStringLength<T: HasStore>(this: This<T>, key: *const Guid, out: *mut u32) -> Hresult {
    match text(this, &*key) {
        Ok(text) => *out = text.len() as u32,
        Err(e) => return e,
    }
    S_OK
}
pub unsafe extern "win64" fn GetString<T: HasStore>(
    this: This<T>, key: *const Guid, out: *mut u16, room: u32, len: *mut u32,
) -> Hresult {
    let text = match text(this, &*key) {
        Ok(text) => text,
        Err(e) => return e,
    };
    if !len.is_null() {
        *len = text.len() as u32;
    }
    if room as usize <= text.len() {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
    *out.add(text.len()) = 0;
    S_OK
}
pub unsafe extern "win64" fn GetAllocatedString<T: HasStore>(
    this: This<T>, key: *const Guid, out: *mut usize, len: *mut u32,
) -> Hresult {
    let text = match text(this, &*key) {
        Ok(text) => text,
        Err(e) => return e,
    };
    if !len.is_null() {
        *len = text.len() as u32;
    }
    *out = task_text(&text);
    S_OK
}
pub unsafe extern "win64" fn SetString<T: HasStore>(this: This<T>, key: *const Guid, value: *const u16) -> Hresult {
    this.store().set(*key, Value::Text(units(value)));
    S_OK
}

fn bytes<T: HasStore>(this: This<T>, key: &Guid) -> Result<Vec<u8>, Hresult> {
    match this.store().get(key) {
        Some(Value::Bytes(bytes)) => Ok(bytes),
        Some(_) => Err(MF_E_INVALIDTYPE),
        None => Err(MF_E_ATTRIBUTENOTFOUND),
    }
}
pub unsafe extern "win64" fn GetBlobSize<T: HasStore>(this: This<T>, key: *const Guid, out: *mut u32) -> Hresult {
    match bytes(this, &*key) {
        Ok(bytes) => *out = bytes.len() as u32,
        Err(e) => return e,
    }
    S_OK
}
pub unsafe extern "win64" fn GetBlob<T: HasStore>(
    this: This<T>, key: *const Guid, out: *mut u8, room: u32, len: *mut u32,
) -> Hresult {
    let bytes = match bytes(this, &*key) {
        Ok(bytes) => bytes,
        Err(e) => return e,
    };
    if !len.is_null() {
        *len = bytes.len() as u32;
    }
    if (room as usize) < bytes.len() {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
    S_OK
}
pub unsafe extern "win64" fn GetAllocatedBlob<T: HasStore>(
    this: This<T>, key: *const Guid, out: *mut usize, len: *mut u32,
) -> Hresult {
    let bytes = match bytes(this, &*key) {
        Ok(bytes) => bytes,
        Err(e) => return e,
    };
    *len = bytes.len() as u32;
    *out = task_memory(&bytes);
    S_OK
}
pub unsafe extern "win64" fn SetBlob<T: HasStore>(this: This<T>, key: *const Guid, data: *const u8, len: u32) -> Hresult {
    let data = if len == 0 { Vec::new() } else { std::slice::from_raw_parts(data, len as usize).to_vec() };
    this.store().set(*key, Value::Bytes(data));
    S_OK
}

pub unsafe extern "win64" fn GetUnknown<T: HasStore>(
    this: This<T>, key: *const Guid, id: *const Guid, out: *mut usize,
) -> Hresult {
    match this.store().get(&*key) {
        Some(Value::Object(object)) => call!(object.0, 0, id => *const Guid, out => *mut usize),
        Some(_) => MF_E_INVALIDTYPE,
        None => MF_E_ATTRIBUTENOTFOUND,
    }
}
pub unsafe extern "win64" fn SetUnknown<T: HasStore>(this: This<T>, key: *const Guid, value: usize) -> Hresult {
    let Some(value) = Unknown::new(value) else { return DeleteItem(this, key) };
    this.store().set(*key, Value::Object(value));
    S_OK
}
pub unsafe extern "win64" fn SetItem<T: HasStore>(this: This<T>, key: *const Guid, value: *const Variant) -> Hresult {
    let Some(value) = Value::from_variant(&*value) else { return MF_E_INVALIDTYPE };
    this.store().set(*key, value);
    S_OK
}
pub unsafe extern "win64" fn DeleteItem<T: HasStore>(this: This<T>, key: *const Guid) -> Hresult {
    let old: Vec<_> = this.store().0.lock().unwrap().extract_if(.., |(k, _)| *k == *key).collect();
    drop(old);
    S_OK
}
pub unsafe extern "win64" fn DeleteAllItems<T: HasStore>(this: This<T>) -> Hresult {
    let old = std::mem::take(&mut *this.store().0.lock().unwrap());
    drop(old);
    S_OK
}
/// Also unlocks. Each call has a lock of its own, and that is enough for the programs so far.
pub unsafe extern "win64" fn LockStore<T: HasStore>(_this: This<T>) -> Hresult {
    S_OK
}
pub unsafe extern "win64" fn GetCount<T: HasStore>(this: This<T>, out: *mut u32) -> Hresult {
    *out = this.store().0.lock().unwrap().len() as u32;
    S_OK
}
pub unsafe extern "win64" fn GetItemByIndex<T: HasStore>(
    this: This<T>, index: u32, key: *mut Guid, out: *mut Variant,
) -> Hresult {
    let Some((k, value)) = this.store().all().into_iter().nth(index as usize) else { return E_INVALIDARG };
    *key = k;
    if !out.is_null() {
        *out = value.to_variant();
    }
    S_OK
}
pub unsafe extern "win64" fn CopyAllItems<T: HasStore>(this: This<T>, to: usize) -> Hresult {
    if to == 0 {
        return E_INVALIDARG;
    }
    const SET_ITEM: usize = 18;
    const DELETE_ALL_ITEMS: usize = 20;
    call!(to, DELETE_ALL_ITEMS);
    for (key, value) in this.store().all() {
        let mut variant = value.to_variant();
        call!(to, SET_ITEM, &key => *const Guid, &variant => *const Variant);
        crate::ole32::clear(&mut variant as *mut Variant as *mut _);
    }
    S_OK
}
