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
}
pub(crate) unsafe extern "win64" fn SetEnableGPUBasedValidation(_this: This<Debug>, _enable: i32) {}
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

type Callback = unsafe extern "win64" fn(u32, u32, u32, *const c_char, *mut c_void);

pub(crate) struct DebugState {
    messages: Vec<StoredMessage>,
    limit: u64,
    discarded: u64,
    features: u32,
    mute: bool,
    break_categories: HashSet<u32>,
    break_severities: HashSet<u32>,
    break_ids: HashSet<u32>,
    storage_depth: u32,
    retrieval_depth: u32,
    callbacks: Vec<(u32, usize, usize)>,
    next_cookie: u32,
}
impl Default for DebugState {
    fn default() -> DebugState {
        DebugState {
            messages: Vec::new(),
            limit: 1024,
            discarded: 0,
            features: 0,
            mute: false,
            break_categories: HashSet::new(),
            break_severities: HashSet::new(),
            break_ids: HashSet::new(),
            storage_depth: 0,
            retrieval_depth: 0,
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
pub(crate) unsafe extern "win64" fn DebugDeviceReportLive(_this: This<Device>, _flags: u32) -> Hresult {
    S_OK
}
pub(crate) unsafe extern "win64" fn DebugDeviceSetParameter(
    _this: This<Device>, _kind: u32, data: *const u8, size: u32,
) -> Hresult {
    if size != 0 && data.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}
pub(crate) unsafe extern "win64" fn DebugDeviceGetParameter(
    _this: This<Device>, _kind: u32, data: *mut u8, size: u32,
) -> Hresult {
    if size != 0 && data.is_null() {
        return E_INVALIDARG;
    }
    if !data.is_null() {
        std::ptr::write_bytes(data, 0, size as usize);
    }
    S_OK
}

unsafe fn add_message(device: &Device, category: u32, severity: u32, id: u32, description: *const c_char) -> Hresult {
    if description.is_null() {
        return E_INVALIDARG;
    }
    let text = CStr::from_ptr(description).to_owned();
    let callbacks: Vec<(usize, usize)> = {
        let mut state = device.debug.lock().unwrap();
        if state.limit == 0 {
            state.discarded = state.discarded.saturating_add(1);
        } else {
            let limit = usize::try_from(state.limit).unwrap_or(usize::MAX);
            while state.messages.len() >= limit {
                state.messages.remove(0);
                state.discarded = state.discarded.saturating_add(1);
            }
            state.messages.push(StoredMessage { category, severity, id, text: text.clone() });
        }
        state.callbacks.iter().map(|(_, function, context)| (*function, *context)).collect()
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
    this.debug.lock().unwrap().messages.clear();
}
pub(crate) unsafe extern "win64" fn InfoQueueGetMessage(
    this: This<Device>, index: u64, message: *mut Message, length: *mut usize,
) -> Hresult {
    let Some(length) = length.as_mut() else { return E_INVALIDARG };
    let state = this.debug.lock().unwrap();
    let Some(stored) = state.messages.get(index as usize) else {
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
    this.debug.lock().unwrap().messages.len() as u64
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumMessagesDeniedByStorageFilter(_this: This<Device>) -> u64 {
    0
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumStoredMessages(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().messages.len() as u64
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumStoredMessagesAllowedByRetrievalFilter(
    this: This<Device>,
) -> u64 {
    this.debug.lock().unwrap().messages.len() as u64
}
pub(crate) unsafe extern "win64" fn InfoQueueGetNumMessagesDiscardedByMessageCountLimit(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().discarded
}
pub(crate) unsafe extern "win64" fn InfoQueueGetMessageCountLimit(this: This<Device>) -> u64 {
    this.debug.lock().unwrap().limit
}
pub(crate) unsafe extern "win64" fn InfoQueueAddStorageFilterEntries(
    _this: This<Device>, filter: *mut Filter,
) -> Hresult {
    if filter.is_null() { E_INVALIDARG } else { S_OK }
}
pub(crate) unsafe extern "win64" fn InfoQueueGetStorageFilter(
    _this: This<Device>, filter: *mut Filter, length: *mut usize,
) -> Hresult {
    empty_filter(filter, length)
}
pub(crate) unsafe extern "win64" fn InfoQueueClearStorageFilter(this: This<Device>) {
    this.debug.lock().unwrap().storage_depth = 0;
}
pub(crate) unsafe extern "win64" fn InfoQueuePushEmptyStorageFilter(this: This<Device>) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    state.storage_depth = state.storage_depth.saturating_add(1);
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueuePushCopyOfStorageFilter(this: This<Device>) -> Hresult {
    InfoQueuePushEmptyStorageFilter(this)
}
pub(crate) unsafe extern "win64" fn InfoQueuePushStorageFilter(_this: This<Device>, filter: *mut Filter) -> Hresult {
    if filter.is_null() { E_INVALIDARG } else { S_OK }
}
pub(crate) unsafe extern "win64" fn InfoQueuePopStorageFilter(this: This<Device>) {
    let mut state = this.debug.lock().unwrap();
    state.storage_depth = state.storage_depth.saturating_sub(1);
}
pub(crate) unsafe extern "win64" fn InfoQueueGetStorageFilterStackSize(this: This<Device>) -> u32 {
    this.debug.lock().unwrap().storage_depth
}
pub(crate) unsafe extern "win64" fn InfoQueueAddRetrievalFilterEntries(
    _this: This<Device>, filter: *mut Filter,
) -> Hresult {
    if filter.is_null() { E_INVALIDARG } else { S_OK }
}
pub(crate) unsafe extern "win64" fn InfoQueueGetRetrievalFilter(
    _this: This<Device>, filter: *mut Filter, length: *mut usize,
) -> Hresult {
    empty_filter(filter, length)
}
pub(crate) unsafe extern "win64" fn InfoQueueClearRetrievalFilter(this: This<Device>) {
    this.debug.lock().unwrap().retrieval_depth = 0;
}
pub(crate) unsafe extern "win64" fn InfoQueuePushEmptyRetrievalFilter(this: This<Device>) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    state.retrieval_depth = state.retrieval_depth.saturating_add(1);
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueuePushCopyOfRetrievalFilter(this: This<Device>) -> Hresult {
    InfoQueuePushEmptyRetrievalFilter(this)
}
pub(crate) unsafe extern "win64" fn InfoQueuePushRetrievalFilter(_this: This<Device>, filter: *mut Filter) -> Hresult {
    if filter.is_null() { E_INVALIDARG } else { S_OK }
}
pub(crate) unsafe extern "win64" fn InfoQueuePopRetrievalFilter(this: This<Device>) {
    let mut state = this.debug.lock().unwrap();
    state.retrieval_depth = state.retrieval_depth.saturating_sub(1);
}
pub(crate) unsafe extern "win64" fn InfoQueueGetRetrievalFilterStackSize(this: This<Device>) -> u32 {
    this.debug.lock().unwrap().retrieval_depth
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
    this: This<Device>, function: usize, _flags: u32, context: *mut c_void, cookie: *mut u32,
) -> Hresult {
    if function == 0 || cookie.is_null() {
        return E_INVALIDARG;
    }
    let mut state = this.debug.lock().unwrap();
    let value = state.next_cookie;
    state.next_cookie = state.next_cookie.wrapping_add(1).max(1);
    state.callbacks.push((value, function, context as usize));
    *cookie = value;
    S_OK
}
pub(crate) unsafe extern "win64" fn InfoQueueUnregisterMessageCallback(this: This<Device>, cookie: u32) -> Hresult {
    let mut state = this.debug.lock().unwrap();
    let Some(position) = state.callbacks.iter().position(|(id, _, _)| *id == cookie) else { return E_INVALIDARG };
    state.callbacks.remove(position);
    S_OK
}

unsafe fn empty_filter(filter: *mut Filter, length: *mut usize) -> Hresult {
    let Some(length) = length.as_mut() else { return E_INVALIDARG };
    let need = std::mem::size_of::<Filter>();
    if filter.is_null() {
        *length = need;
        return S_FALSE;
    }
    if *length < need {
        *length = need;
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(filter as *mut u8, 0, need);
    *length = need;
    S_OK
}
