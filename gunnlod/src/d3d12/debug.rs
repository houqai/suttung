//! The debug layer: its switches, the information queue and the debug device.
//!
//! The layer checks what the rest of the code checks itself. It keeps messages that programs add,
//! reports missing or mismatched pipeline, primitive topology and root signature state, bad or
//! missing root arguments, bad descriptor heaps, bad vertex or index buffers and their states at
//! draws, color render target and depth stencil states at draws and clears, target formats,
//! sample counts and bindings at draws, inconsistent buffer and texture transitions, copies of
//! resources in the wrong state, unordered access clears, indirect argument and stream output
//! states, shader resource and constant buffer states at draws and dispatches, and can be asked
//! about live objects. It does not check every use of the API.
use super::*;
use std::collections::HashSet;
use std::ffi::{c_char, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

/// Whether the program has enabled the debug layer.
static ENABLED: AtomicBool = AtomicBool::new(false);
pub(crate) fn is_enabled() -> bool {
    ENABLED.load(SeqCst)
}

/// Whether it has ever been. Turning it off does not change devices that are there already.
static WAS_ENABLED: AtomicBool = AtomicBool::new(false);
pub(crate) fn lists_objects() -> bool {
    WAS_ENABLED.load(SeqCst)
}

pub(crate) const ID3D12_DEBUG: Guid = guid(0x344488b7, 0x6846, 0x474b, 0xb989_f027448245e0);
pub(crate) const ID3D12_DEBUG1: Guid = guid(0xaffaa4ca, 0x63fe, 0x4d8e, 0xb8ad_159000af4304);
pub(crate) const ID3D12_DEBUG2: Guid = guid(0x93a665c4, 0xa3b2, 0x4e5d, 0xb692_a26ae14e3374);
pub(crate) const ID3D12_DEBUG3: Guid = guid(0x5cf4e58f, 0xf671, 0x4ff1, 0xa542_3686e3d153d1);
pub(crate) const ID3D12_DEBUG4: Guid = guid(0x014b816e, 0x9ec5, 0x4a2f, 0xa845_ffbe441ce13a);
pub(crate) const ID3D12_DEBUG5: Guid = guid(0x548d6b12, 0x09fa, 0x40e0, 0x9069_5dcd589a52c9);
pub(crate) const ID3D12_DEBUG6: Guid = guid(0x82a816d6, 0x5d01, 0x4157, 0x97d0_4975463fd1ed);
pub(crate) const ID3D12_DEBUG7: Guid = guid(0x31d409f9, 0x22b4, 0x409d, 0x9c44_f72da8a2ba61);
pub(crate) const ID3D12_DEBUG_DEVICE: Guid = guid(0x3febd6dd, 0x4973, 0x4787, 0x8194_e45f9e28923e);
pub(crate) const ID3D12_DEBUG_DEVICE1: Guid = guid(0xa9b71770, 0xd099, 0x4a65, 0xa698_3dee10020f88);
pub(crate) const ID3D12_DEBUG_DEVICE2: Guid = guid(0x60eccbc1, 0x378d, 0x4df1, 0x894c_f8ac5ce4d7dd);
pub(crate) const ID3D12_INFO_QUEUE: Guid = guid(0x0742a90b, 0xc387, 0x483f, 0xb946_30a7e4e61458);
pub(crate) const ID3D12_INFO_QUEUE1: Guid = guid(0x2852dd88, 0xb484, 0x4c0c, 0xb6b1_67168500e600);

pub(crate) struct Debug;
impl Class for Debug {
    fn interfaces(&self) -> &'static [Interface] {
        interfaces!(Debug, "ID3D12Debug";
            [ID3D12_DEBUG, ID3D12_DEBUG1, ID3D12_DEBUG3, ID3D12_DEBUG4, ID3D12_DEBUG5, ID3D12_DEBUG6, ID3D12_DEBUG7] {
                EnableDebugLayer SetEnableGPUBasedValidation SetEnableSynchronizedCommandQueueValidation
                SetGPUBasedValidationFlags DisableDebugLayer SetEnableAutoName SetForceLegacyBarrierValidation
                SetEnableDriverReportedMessages
            }
            [ID3D12_DEBUG2] {
                SetGPUBasedValidationFlags
            })
    }
}
pub(crate) unsafe extern "win64" fn EnableDebugLayer(_this: This<Debug>) {
    ENABLED.store(true, SeqCst);
    WAS_ENABLED.store(true, SeqCst);
}
pub(crate) unsafe extern "win64" fn SetEnableGPUBasedValidation(_this: This<Debug>, enable: i32) {
    if enable != 0 {
        crate::once("GPU shader instrumentation for the Direct3D 12 debug layer is unavailable".into());
    }
}
pub(crate) unsafe extern "win64" fn SetEnableSynchronizedCommandQueueValidation(_this: This<Debug>, _enable: i32) {}
pub(crate) unsafe extern "win64" fn SetGPUBasedValidationFlags(_this: This<Debug>, _flags: u32) {}
pub(crate) unsafe extern "win64" fn DisableDebugLayer(_this: This<Debug>) {
    ENABLED.store(false, SeqCst);
}
pub(crate) unsafe extern "win64" fn SetEnableAutoName(_this: This<Debug>, _enable: i32) {}
pub(crate) unsafe extern "win64" fn SetForceLegacyBarrierValidation(_this: This<Debug>, _enable: i32) {}
pub(crate) unsafe extern "win64" fn SetEnableDriverReportedMessages(_this: This<Debug>, _enable: i32) {}

/// A message that the queue keeps.
struct StoredMessage {
    category: u32,
    severity: u32,
    id: u32,
    text: CString,
}
/// D3D12_MESSAGE
#[repr(C)]
pub(crate) struct Message {
    category: u32,
    severity: u32,
    id: u32,
    description: *const c_char,
    description_len: usize,
}
narrow::unknown!(Message);
/// D3D12_INFO_QUEUE_FILTER_DESC
#[repr(C)]
struct FilterDesc {
    categories: u32,
    category_list: *mut u32,
    severities: u32,
    severity_list: *mut u32,
    ids: u32,
    id_list: *mut u32,
}
/// D3D12_INFO_QUEUE_FILTER
#[repr(C)]
pub(crate) struct Filter {
    allow: FilterDesc,
    deny: FilterDesc,
}
narrow::unknown!(Filter);

#[derive(Clone, Default)]
struct Rules {
    allow: [Vec<u32>; 3],
    deny: [Vec<u32>; 3],
}
impl Rules {
    fn accepts(&self, category: u32, severity: u32, id: u32) -> bool {
        let matches = |lists: &[Vec<u32>; 3]| {
            lists.iter().zip([category, severity, id]).any(|(list, value)| list.contains(&value))
        };
        (self.allow.iter().all(Vec::is_empty) || matches(&self.allow)) && !matches(&self.deny)
    }
    unsafe fn add(&mut self, filter: *const Filter) -> Hresult {
        let Some(filter) = filter.as_ref() else { return E_INVALIDARG };
        let mut next = self.clone();
        for (lists, desc) in [(&mut next.allow, &filter.allow), (&mut next.deny, &filter.deny)] {
            let parts = [(desc.categories, desc.category_list), (desc.severities, desc.severity_list),
                         (desc.ids, desc.id_list)];
            for (list, (count, ptr)) in lists.iter_mut().zip(parts) {
                if count == 0 { continue }
                if ptr.is_null() { return E_INVALIDARG }
                for &value in std::slice::from_raw_parts(ptr, count as usize) {
                    if !list.contains(&value) { list.push(value) }
                }
            }
        }
        *self = next;
        S_OK
    }
    unsafe fn write(&self, filter: *mut Filter, length: *mut usize) -> Hresult {
        let Some(length) = length.as_mut() else { return E_INVALIDARG };
        let words: usize = self.allow.iter().chain(&self.deny).map(Vec::len).sum();
        let need = size_of::<Filter>() + 4 * words;
        let capacity = std::mem::replace(length, need);
        if filter.is_null() { return S_FALSE }
        if capacity < need { return E_INVALIDARG }
        let mut tail = filter.add(1).cast::<u32>();
        let mut copy = |list: &[u32]| {
            if list.is_empty() { return std::ptr::null_mut() }
            let start = tail;
            std::ptr::copy_nonoverlapping(list.as_ptr(), tail, list.len());
            tail = tail.add(list.len());
            start
        };
        let mut desc = |[categories, severities, ids]: &[Vec<u32>; 3]| FilterDesc {
            categories: categories.len() as u32, category_list: copy(categories),
            severities: severities.len() as u32, severity_list: copy(severities),
            ids: ids.len() as u32, id_list: copy(ids),
        };
        filter.write(Filter { allow: desc(&self.allow), deny: desc(&self.deny) });
        S_OK
    }
}

#[derive(Default)]
struct Filters {
    current: Rules,
    saved: Vec<Rules>,
}
impl Filters {
    fn push(&mut self, rules: Rules) -> Hresult {
        self.saved.push(std::mem::replace(&mut self.current, rules));
        S_OK
    }
    unsafe fn push_filter(&mut self, filter: *const Filter) -> Hresult {
        let mut rules = Rules::default();
        if rules.add(filter) != S_OK { return E_INVALIDARG }
        self.push(rules)
    }
    fn pop(&mut self) {
        if let Some(old) = self.saved.pop() { self.current = old }
    }
}

type Callback = unsafe extern "win64" fn(u32, u32, u32, *const c_char, *mut c_void);

pub(crate) struct DebugState {
    pub(super) live: std::collections::BTreeMap<usize, (u32, &'static str)>,
    validation: [u32; 3],
    slowdown: u32,
    messages: Vec<StoredMessage>,
    limit: u64,
    discarded: u64,
    features: u32,
    mute: bool,
    break_categories: HashSet<u32>,
    break_severities: HashSet<u32>,
    break_ids: HashSet<u32>,
    storage: Filters,
    retrieval: Filters,
    allowed: u64,
    denied: u64,
    callbacks: Vec<(u32, usize, usize, bool)>,
    next_cookie: u32,
}
impl Default for DebugState {
    fn default() -> DebugState {
        DebugState {
            live: Default::default(),
            validation: [256, 0, 0],
            slowdown: 1.0f32.to_bits(),
            messages: Vec::new(),
            limit: 1024,
            discarded: 0,
            features: 0,
            mute: false,
            break_categories: HashSet::new(),
            break_severities: HashSet::new(),
            break_ids: HashSet::new(),
            storage: Filters::default(),
            retrieval: Filters::default(),
            allowed: 0,
            denied: 0,
            callbacks: Vec::new(),
            next_cookie: 1,
        }
    }
}

pub(crate) unsafe extern "win64" fn DebugDeviceSetFeatureMask(this: This<Device>, mask: u32) -> Hresult {
    this.debug.lock().unwrap().features = mask;
    S_OK
}
pub(crate) unsafe extern "win64" fn DebugDeviceGetFeatureMask(this: This<Device>) -> u32 {
    this.debug.lock().unwrap().features
}
pub(crate) unsafe extern "win64" fn DebugDeviceReportLive(this: This<Device>, flags: u32) -> Hresult {
    if flags & !7 != 0 { return E_INVALIDARG }
    // Callbacks may release objects or query the queue again.
    let live = this.debug.lock().unwrap().live.clone();
    if flags & 1 != 0 {
        let text = CString::new(format!("Live device objects held by the application: {}", live.len())).unwrap();
        add_message(&this, 3, 3, 0xff, text.as_ptr());
    }
    if flags & 2 != 0 {
        add_message(&this, 3, 3, 0x112, c"Live device".as_ptr());
        for (address, (id, name)) in live {
            let text = CString::new(format!("Live {name} at {address:#x}")).unwrap();
            add_message(&this, 3, 3, id, text.as_ptr());
        }
    }
    S_OK
}
impl DebugState {
    fn parameter(&mut self, kind: u32, size: u32) -> Option<&mut [u32]> {
        match (kind, size) {
            (0, 4) => Some(std::slice::from_mut(&mut self.features)),
            (1, 12) => Some(&mut self.validation),
            (2, 4) => Some(std::slice::from_mut(&mut self.slowdown)),
            _ => None,
        }
    }
}
pub(crate) unsafe extern "win64" fn DebugDeviceSetParameter(
    this: This<Device>, kind: u32, data: *const u8, size: u32,
) -> Hresult {
    if data.is_null() { return E_INVALIDARG }
    let mut state = this.debug.lock().unwrap();
    let Some(words) = state.parameter(kind, size) else { return E_INVALIDARG };
    std::ptr::copy_nonoverlapping(data, words.as_mut_ptr().cast(), size as usize);
    S_OK
}
pub(crate) unsafe extern "win64" fn DebugDeviceGetParameter(
    this: This<Device>, kind: u32, data: *mut u8, size: u32,
) -> Hresult {
    if data.is_null() { return E_INVALIDARG }
    let mut state = this.debug.lock().unwrap();
    let Some(words) = state.parameter(kind, size) else { return E_INVALIDARG };
    std::ptr::copy_nonoverlapping(words.as_ptr().cast(), data, size as usize);
    S_OK
}

unsafe fn add_message(device: &Device, category: u32, severity: u32, id: u32, description: *const c_char) -> Hresult {
    if description.is_null() {
        return E_INVALIDARG;
    }
    let text = CStr::from_ptr(description).to_owned();
    let callbacks: Vec<(usize, usize)> = {
        let mut state = device.debug.lock().unwrap();
        let accept = state.storage.current.accepts(category, severity, id);
        state.allowed += accept as u64;
        state.denied += (!accept) as u64;
        if accept && state.limit == 0 {
            state.discarded = state.discarded.saturating_add(1);
        } else if accept {
            let limit = usize::try_from(state.limit).unwrap_or(usize::MAX);
            while state.messages.len() >= limit {
                state.messages.remove(0);
                state.discarded = state.discarded.saturating_add(1);
            }
            state.messages.push(StoredMessage { category, severity, id, text: text.clone() });
        }
        state.callbacks.iter().filter_map(|&(_, function, context, ignore)| {
            (accept || ignore).then_some((function, context))
        }).collect()
    };
    for (function, context) in callbacks {
        let callback: Callback = std::mem::transmute(function);
        callback(category, severity, id, text.as_ptr(), context as *mut c_void);
    }
    S_OK
}

/// Adds a message from a check of the debug layer itself.
pub(crate) fn report(device: &Device, category: u32, severity: u32, id: u32, text: &str) {
    if !is_enabled() {
        return;
    }
    let Ok(text) = CString::new(text) else { return };
    unsafe { add_message(device, category, severity, id, text.as_ptr()); }
}

pub(crate) unsafe extern "win64" fn InfoQueueSetMessageCountLimit(this: This<Device>, limit: u64) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    state.limit = limit;
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    if state.messages.len() > limit {
        let drop = state.messages.len() - limit;
        state.messages.drain(..drop);
        state.discarded = state.discarded.saturating_add(drop as u64);
    }
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueueClearStoredMessages(this: This<Device>) {
    let mut state = this.debug.lock().unwrap();
    state.messages.clear();
    state.allowed = 0;
    state.denied = 0;
    state.discarded = 0;
}
pub(crate) unsafe extern "win64" fn InfoQueueGetMessage(
    this: This<Device>, index: u64, message: *mut Message, length: *mut usize,
) -> Hresult {
    let Some(length) = length.as_mut() else { return E_INVALIDARG };
    let state = this.debug.lock().unwrap();
    let mut visible = state.messages.iter().filter(|m| state.retrieval.current.accepts(m.category, m.severity, m.id));
    let Some(stored) = visible.nth(index as usize) else {
        *length = 0;
        return E_INVALIDARG;
    };
    let text = stored.text.as_bytes_with_nul();
    let need = std::mem::size_of::<Message>() + text.len();
    if message.is_null() {
        *length = need;
        return S_FALSE;
    }
    if *length < need {
        *length = need;
        return E_INVALIDARG;
    }
    let tail = (message as *mut u8).add(std::mem::size_of::<Message>());
    std::ptr::copy_nonoverlapping(text.as_ptr(), tail, text.len());
    message.write(Message {
        category: stored.category,
        severity: stored.severity,
        id: stored.id,
        description: tail as *const c_char,
        description_len: text.len(),
    });
    *length = need;
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumMessagesAllowedByStorageFilter(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().allowed
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumMessagesDeniedByStorageFilter(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().denied
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumStoredMessages(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().messages.len() as u64
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumStoredMessagesAllowedByRetrievalFilter(
    this: This<Device>,
) -> u64 {
    let state = this.debug.lock().unwrap();
    state.messages.iter().filter(|m| state.retrieval.current.accepts(m.category, m.severity, m.id)).count() as u64
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumMessagesDiscardedByMessageCountLimit(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().discarded
}
pub(crate) unsafe extern "win64" fn InfoQueueGetMessageCountLimit(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().limit
}
pub(crate) unsafe extern "win64" fn InfoQueueAddStorageFilterEntries(
    this: This<Device>, filter: *mut Filter,
) -> Hresult {
    this.debug.lock().unwrap().storage.current.add(filter)
}
pub(crate) unsafe extern "win64" fn InfoQueueGetStorageFilter(
    this: This<Device>, filter: *mut Filter, length: *mut usize,
) -> Hresult {
    this.debug.lock().unwrap().storage.current.write(filter, length)
}
pub(crate) unsafe extern "win64" fn InfoQueueClearStorageFilter(this: This<Device>) {
    this.debug.lock().unwrap().storage.current = Rules::default();
}
pub(crate) unsafe extern "win64" fn InfoQueuePushEmptyStorageFilter(this: This<Device>) -> Hresult {
    this.debug.lock().unwrap().storage.push(Rules::default())
}
pub(crate) unsafe extern "win64" fn InfoQueuePushCopyOfStorageFilter(this: This<Device>) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    let copy = state.storage.current.clone();
    state.storage.push(copy)
}
pub(crate) unsafe extern "win64" fn InfoQueuePushStorageFilter(this: This<Device>, filter: *mut Filter) -> Hresult {
    this.debug.lock().unwrap().storage.push_filter(filter)
}
pub(crate) unsafe extern "win64" fn InfoQueuePopStorageFilter(this: This<Device>) {
    this.debug.lock().unwrap().storage.pop();
}
pub(crate) unsafe extern "win64" fn InfoQueueGetStorageFilterStackSize(this: This<Device>) -> u32 {
    this.debug.lock().unwrap().storage.saved.len() as u32
}
pub(crate) unsafe extern "win64" fn InfoQueueAddRetrievalFilterEntries(
    this: This<Device>, filter: *mut Filter,
) -> Hresult {
    this.debug.lock().unwrap().retrieval.current.add(filter)
}
pub(crate) unsafe extern "win64" fn InfoQueueGetRetrievalFilter(
    this: This<Device>, filter: *mut Filter, length: *mut usize,
) -> Hresult {
    this.debug.lock().unwrap().retrieval.current.write(filter, length)
}
pub(crate) unsafe extern "win64" fn InfoQueueClearRetrievalFilter(this: This<Device>) {
    this.debug.lock().unwrap().retrieval.current = Rules::default();
}
pub(crate) unsafe extern "win64" fn InfoQueuePushEmptyRetrievalFilter(this: This<Device>) -> Hresult {
    this.debug.lock().unwrap().retrieval.push(Rules::default())
}
pub(crate) unsafe extern "win64" fn InfoQueuePushCopyOfRetrievalFilter(this: This<Device>) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    let copy = state.retrieval.current.clone();
    state.retrieval.push(copy)
}
pub(crate) unsafe extern "win64" fn InfoQueuePushRetrievalFilter(this: This<Device>, filter: *mut Filter) -> Hresult {
    this.debug.lock().unwrap().retrieval.push_filter(filter)
}
pub(crate) unsafe extern "win64" fn InfoQueuePopRetrievalFilter(this: This<Device>) {
    this.debug.lock().unwrap().retrieval.pop();
}
pub(crate) unsafe extern "win64" fn InfoQueueGetRetrievalFilterStackSize(this: This<Device>) -> u32 {
    this.debug.lock().unwrap().retrieval.saved.len() as u32
}
pub(crate) unsafe extern "win64" fn InfoQueueAddMessage(
    this: This<Device>, category: u32, severity: u32, id: u32, description: *const c_char,
) -> Hresult {
    add_message(&this, category, severity, id, description)
}
pub(crate) unsafe extern "win64" fn InfoQueueAddApplicationMessage(
    this: This<Device>, severity: u32, description: *const c_char,
) -> Hresult {
    add_message(&this, 0, severity, 0, description)
}
pub(crate) unsafe extern "win64" fn InfoQueueSetBreakOnCategory(
    this: This<Device>, category: u32, enable: i32,
) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    if enable != 0 { state.break_categories.insert(category); } else { state.break_categories.remove(&category); }
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueueSetBreakOnSeverity(
    this: This<Device>, severity: u32, enable: i32,
) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    if enable != 0 { state.break_severities.insert(severity); } else { state.break_severities.remove(&severity); }
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueueSetBreakOnID(this: This<Device>, id: u32, enable: i32) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    if enable != 0 { state.break_ids.insert(id); } else { state.break_ids.remove(&id); }
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueueGetBreakOnCategory(this: This<Device>, category: u32) -> i32 {
    this.debug.lock().unwrap().break_categories.contains(&category) as i32
}
pub(crate) unsafe extern "win64" fn InfoQueueGetBreakOnSeverity(this: This<Device>, severity: u32) -> i32 {
    this.debug.lock().unwrap().break_severities.contains(&severity) as i32
}
pub(crate) unsafe extern "win64" fn InfoQueueGetBreakOnID(this: This<Device>, id: u32) -> i32 {
    this.debug.lock().unwrap().break_ids.contains(&id) as i32
}
pub(crate) unsafe extern "win64" fn InfoQueueSetMuteDebugOutput(this: This<Device>, mute: i32) {
    this.debug.lock().unwrap().mute = mute != 0;
}
pub(crate) unsafe extern "win64" fn InfoQueueGetMuteDebugOutput(this: This<Device>) -> i32 {
    this.debug.lock().unwrap().mute as i32
}
pub(crate) unsafe extern "win64" fn InfoQueueRegisterMessageCallback(
    this: This<Device>, function: usize, flags: u32, context: *mut c_void, cookie: *mut u32,
) -> Hresult {
    if function == 0 || cookie.is_null() {
        return E_INVALIDARG;
    }
    let mut state = this.debug.lock().unwrap();
    let value = state.next_cookie;
    state.next_cookie = state.next_cookie.wrapping_add(1).max(1);
    state.callbacks.push((value, function, context as usize, flags & 1 != 0));
    *cookie = value;
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueueUnregisterMessageCallback(this: This<Device>, cookie: u32) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    let Some(position) = state.callbacks.iter().position(|(id, ..)| *id == cookie) else { return E_INVALIDARG };
    state.callbacks.remove(position);
    S_OK
}
