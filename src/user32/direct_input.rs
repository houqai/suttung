//! dinput8: DirectInput with the keyboard and the mouse. There are no game controllers.
//!
//! `deliver` hands over what macOS reports with `feed`, at the same moment as it changes the
//! state for GetAsyncKeyState. Every acquired device keeps its own state and its own buffer,
//! so reading does not depend on the messages of a window.
//!
//! The lock for the windows is always taken before the one of a device, never after it.
use super::input::{key_name, Button, Key};
use super::*;
use crate::sync::set_event;
use gunnlod::com::{guid, Class, Guid, Interface, Ref, This};
use gunnlod::interfaces;
use std::collections::VecDeque;
use std::sync::{Arc, Weak};

type Status = u32;
const DI_OK: Status = 0;
/// Also DI_NOTATTACHED, DI_PROPNOEFFECT and DI_BUFFEROVERFLOW.
const S_FALSE: Status = 1;
const E_POINTER: Status = 0x8000_4003;
const DIERR_DEVICENOTREG: Status = 0x8004_0154;
const DIERR_INVALIDPARAM: Status = 0x8007_0057;
const DIERR_UNSUPPORTED: Status = 0x8000_4001;
const DIERR_NOTACQUIRED: Status = 0x8007_000c;
const DIERR_INPUTLOST: Status = 0x8007_001e;
const DIERR_ACQUIRED: Status = 0x8007_00aa;
const DIERR_OTHERAPPHASPRIO: Status = 0x8007_0005;
const DIERR_OBJECTNOTFOUND: Status = 0x8007_0002;
const DIERR_NOTBUFFERED: Status = 0x8004_0207;

const DIRECT_INPUT_8A: Guid = guid(0xbf79_8030, 0x483a, 0x4da2, 0xaa99_5d64_ed36_9700);
const DIRECT_INPUT_8W: Guid = guid(0xbf79_8031, 0x483a, 0x4da2, 0xaa99_5d64_ed36_9700);
const DEVICE_8A: Guid = guid(0x54d4_1080, 0xdc15, 0x4833, 0xa41b_748f_73a3_8179);
const DEVICE_8W: Guid = guid(0x54d4_1081, 0xdc15, 0x4833, 0xa41b_748f_73a3_8179);
const SYS_MOUSE: Guid = guid(0x6f1d_2b60, 0xd5a0, 0x11cf, 0xbfc7_4445_5354_0000);
const SYS_KEYBOARD: Guid = guid(0x6f1d_2b61, 0xd5a0, 0x11cf, 0xbfc7_4445_5354_0000);
const X_AXIS: Guid = guid(0xa36d_02e0, 0xc9f3, 0x11cf, 0xbfc7_4445_5354_0000);
const Y_AXIS: Guid = guid(0xa36d_02e1, 0xc9f3, 0x11cf, 0xbfc7_4445_5354_0000);
const Z_AXIS: Guid = guid(0xa36d_02e2, 0xc9f3, 0x11cf, 0xbfc7_4445_5354_0000);
const BUTTON: Guid = guid(0xa36d_02f0, 0xc9f3, 0x11cf, 0xbfc7_4445_5354_0000);
const KEY: Guid = guid(0x5572_8220, 0xd33c, 0x11cf, 0xbfc7_4445_5354_0000);

const DIDFT_RELAXIS: u32 = 1;
const DIDFT_PSHBUTTON: u32 = 4;
const DIDFT_OPTIONAL: u32 = 0x8000_0000;
const ANY_INSTANCE: u32 = 0xffff;

api! { DirectInput8Create }

// --- Devices and what they have ---

#[derive(Clone, std::marker::Copy, PartialEq)]
enum Kind {
    Keyboard,
    Mouse,
}
const KINDS: [Kind; 2] = [Kind::Mouse, Kind::Keyboard];
const AXES: usize = 3;
const BUTTONS: usize = 5;
/// A key, a button or an axis. The mouse has its axes first, then its buttons.
struct Object {
    guid: Guid,
    /// The type, with the number of the object from bit 8 on.
    id: u32,
    /// The place in the format of the device itself.
    offset: u32,
    name: String,
}
impl Kind {
    fn guid(self) -> Guid {
        if self == Kind::Keyboard { SYS_KEYBOARD } else { SYS_MOUSE }
    }
    /// The type in the low byte, and the subtype: a keyboard of 101 or 102 keys, or any mouse.
    fn device_type(self) -> u32 {
        if self == Kind::Keyboard { 0x413 } else { 0x112 }
    }
    fn name(self) -> &'static str {
        if self == Kind::Keyboard { "Keyboard" } else { "Mouse" }
    }
    fn object(self, i: usize) -> Option<Object> {
        let n = i as u32;
        Some(match self {
            Kind::Keyboard => {
                let name = (i < 256).then(|| name_of_key(i as u8)).filter(|name| !name.is_empty())?;
                Object { guid: KEY, id: DIDFT_PSHBUTTON | n << 8, offset: n, name }
            }
            Kind::Mouse if i < AXES => {
                let (guid, name) = [(X_AXIS, "X-axis"), (Y_AXIS, "Y-axis"), (Z_AXIS, "Wheel")][i];
                Object { guid, id: DIDFT_RELAXIS | n << 8, offset: n * 4, name: name.into() }
            }
            Kind::Mouse if i < AXES + BUTTONS => {
                let button = n - AXES as u32;
                Object { guid: BUTTON, id: DIDFT_PSHBUTTON | n << 8, offset: 12 + button, name: format!("Button {button}") }
            }
            Kind::Mouse => return None,
        })
    }
    fn objects(self) -> impl Iterator<Item = (usize, Object)> {
        (0..256).filter_map(move |i| self.object(i).map(|o| (i, o)))
    }
}

/// DirectInput numbers keys by their scan code, with the highest bit for the extended ones.
/// Num Lock and Pause are the other way round than in messages.
fn number_of_key(key: Key) -> u8 {
    const VK_PAUSE: u8 = 0x13;
    const VK_NUMLOCK: u8 = 0x90;
    const VK_RSHIFT: u8 = 0xa1;
    match key.code {
        VK_PAUSE => 0xc5,
        VK_NUMLOCK => 0x45,
        VK_RSHIFT => 0x36,
        _ => key.scan & 0x7f | (key.extended as u8) << 7,
    }
}
fn name_of_key(number: u8) -> String {
    let (scan, extended) = match number {
        0x45 => (0x45, true),
        0xc5 => (0x45, false),
        _ => (number & 0x7f, number & 0x80 != 0),
    };
    key_name(i32::from(scan) << 16 | i32::from(extended) << 24)
}

// --- State ---

#[repr(C)]
#[derive(Clone, std::marker::Copy)]
struct ObjectData {
    offset: u32,
    data: u32,
    time: u32,
    sequence: u32,
    /// Not there for old versions of the structure.
    app: usize,
}
struct DeviceState {
    kind: Kind,
    /// Which object is at which offset for the program, and the size of the whole.
    format: Vec<(usize, u32)>,
    size: u32,
    is_absolute: bool,
    /// The window, and the DISCL_ flags.
    level: Option<(Hwnd, u32)>,
    is_acquired: bool,
    /// Another window came to the front. The program is told once.
    is_lost: bool,
    held: [bool; 256],
    axes: [i32; AXES],
    room: usize,
    waiting: VecDeque<ObjectData>,
    has_overflowed: bool,
    event: Handle,
}
impl DeviceState {
    fn change(&mut self, object: usize, value: i32, sequence: u32) {
        let is_axis = self.kind == Kind::Mouse && object < AXES;
        let data = if is_axis {
            self.axes[object] = self.axes[object].wrapping_add(value);
            if self.is_absolute { self.axes[object] } else { value }
        } else {
            self.held[object] = value != 0;
            if value != 0 { 0x80 } else { 0 }
        };
        let Some((_, offset)) = self.format.iter().find(|(o, _)| *o == object) else { return };
        if self.room == 0 {
            return;
        }
        if self.waiting.len() == self.room {
            self.has_overflowed = true;
            return;
        }
        let time = crate::kernel32::ticks() as u32;
        self.waiting.push_back(ObjectData { offset: *offset, data: data as u32, time, sequence, app: 0 });
    }
    /// What reading gives if the device is not acquired.
    fn check(&mut self) -> Result<(), Status> {
        if std::mem::take(&mut self.is_lost) {
            return Err(DIERR_INPUTLOST);
        }
        if self.is_acquired { Ok(()) } else { Err(DIERR_NOTACQUIRED) }
    }
    fn unacquire(&mut self) {
        self.is_acquired = false;
        self.held = [false; 256];
        self.axes = [0; AXES];
    }
}
type Shared = Arc<Mutex<DeviceState>>;
static DEVICES: Mutex<Vec<Weak<Mutex<DeviceState>>>> = Mutex::new(Vec::new());
static SEQUENCE: AtomicUsize = AtomicUsize::new(0);

fn devices() -> Vec<Shared> {
    let mut list = DEVICES.lock().unwrap();
    list.retain(|d| d.strong_count() > 0);
    list.iter().filter_map(Weak::upgrade).collect()
}
/// Changes that belong together have one sequence number.
fn change(kind: Kind, changes: &[(usize, i32)]) {
    let mut sequence = None;
    for device in devices() {
        let mut device = device.lock().unwrap();
        if device.kind != kind || !device.is_acquired {
            continue;
        }
        let sequence = *sequence.get_or_insert_with(|| SEQUENCE.fetch_add(1, SeqCst) as u32 + 1);
        for (object, value) in changes {
            device.change(*object, *value, sequence);
        }
        if device.event != 0 {
            set_event(device.event, true);
        }
    }
}
pub(super) fn feed_key(key: Key, down: bool) {
    change(Kind::Keyboard, &[(number_of_key(key).into(), down as i32)]);
}
pub(super) fn feed_move(dx: i32, dy: i32) {
    let moved: Vec<_> = [(0, dx), (1, dy)].into_iter().filter(|(_, by)| *by != 0).collect();
    if !moved.is_empty() {
        change(Kind::Mouse, &moved);
    }
}
pub(super) fn feed_wheel(delta: i32) {
    change(Kind::Mouse, &[(2, delta)]);
}
fn number_of_button(button: Button) -> usize {
    AXES + match button {
        Button::Left => 0,
        Button::Right => 1,
        Button::Middle => 2,
        Button::X1 => 3,
        Button::X2 => 4,
    }
}
pub(super) fn feed_button(button: Button, down: bool) {
    change(Kind::Mouse, &[(number_of_button(button), down as i32)]);
}
/// Another program came to the front. macOS reports no keys from then on, so none stays held.
pub(super) fn lose_focus() {
    const DISCL_BACKGROUND: u32 = 8;
    for device in devices() {
        let mut device = device.lock().unwrap();
        if !device.is_acquired {
            continue;
        }
        if device.level.is_none_or(|(_, flags)| flags & DISCL_BACKGROUND == 0) {
            device.unacquire();
            device.is_lost = true;
        } else {
            let sequence = SEQUENCE.fetch_add(1, SeqCst) as u32 + 1;
            for object in 0..256 {
                if device.held[object] {
                    device.change(object, 0, sequence);
                }
            }
        }
        if device.event != 0 {
            set_event(device.event, true);
        }
    }
}

// --- IDirectInput8 ---

/// Puts a text into an array of 260 characters.
unsafe fn put_name(name: &str, at: *mut u8, is_wide: bool) {
    const MAX_PATH: usize = 260;
    if is_wide {
        for (i, c) in name.encode_utf16().take(MAX_PATH - 1).chain([0]).enumerate() {
            (at as *mut u16).add(i).write_unaligned(c);
        }
    } else {
        for (i, c) in name.bytes().take(MAX_PATH - 1).chain([0]).enumerate() {
            *at.add(i) = c;
        }
    }
}
/// The room for such a text.
fn name_size(is_wide: bool) -> usize {
    if is_wide { 520 } else { 260 }
}
/// DIDEVICEINSTANCE without its size: two ids, the type, two names, an id and the usage.
unsafe fn describe_device(kind: Kind, out: *mut u8, is_wide: bool) {
    const NAMES: usize = 40;
    let (size, len) = (*(out as *const u32) as usize, name_size(is_wide));
    std::ptr::write_bytes(out.add(4), 0, size - 4);
    (out.add(4) as *mut Guid).write_unaligned(kind.guid());
    (out.add(20) as *mut Guid).write_unaligned(kind.guid());
    *(out.add(36) as *mut u32) = kind.device_type();
    put_name(kind.name(), out.add(NAMES), is_wide);
    put_name(kind.name(), out.add(NAMES + len), is_wide);
    let usage = NAMES + 2 * len + 16;
    if size >= usage + 4 {
        *(out.add(usage) as *mut u16) = 1; // generic desktop
        *(out.add(usage + 2) as *mut u16) = if kind == Kind::Keyboard { 6 } else { 2 };
    }
}

struct DirectInput {
    is_wide: bool,
}
impl Class for DirectInput {
    fn interfaces(&self) -> &'static [Interface] {
        if self.is_wide {
            interfaces!(DirectInput, "IDirectInput8"; [DIRECT_INPUT_8W] {
                CreateDevice EnumDevices GetDeviceStatus "RunControlPanel" Initialize FindDevice EnumDevicesBySemantics
                "ConfigureDevices" })
        } else {
            interfaces!(DirectInput, "IDirectInput8"; [DIRECT_INPUT_8A] {
                CreateDevice EnumDevices GetDeviceStatus "RunControlPanel" Initialize FindDevice EnumDevicesBySemantics
                "ConfigureDevices" })
        }
    }
}
unsafe extern "win64" fn CreateDevice(
    this: This<DirectInput>, id: *const Guid, out: *mut usize, _outer: usize,
) -> Status {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    *out = 0;
    let Some(kind) = KINDS.into_iter().find(|k| k.guid() == *id) else { return DIERR_DEVICENOTREG };
    let shared = Arc::new(Mutex::new(DeviceState {
        kind,
        format: Vec::new(),
        size: 0,
        is_absolute: false,
        level: None,
        is_acquired: false,
        is_lost: false,
        held: [false; 256],
        axes: [0; AXES],
        room: 0,
        waiting: VecDeque::new(),
        has_overflowed: false,
        event: 0,
    }));
    DEVICES.lock().unwrap().push(Arc::downgrade(&shared));
    Ref::new(Device { kind, is_wide: this.is_wide, shared }).give_to(out);
    DI_OK
}
unsafe extern "win64" fn EnumDevices(
    this: This<DirectInput>, class: u32, f: Option<unsafe extern "win64" fn(*mut u8, usize) -> Bool>, argument: usize,
    flags: u32,
) -> Status {
    const DIEDFL_FORCEFEEDBACK: u32 = 0x100;
    let Some(f) = f else { return DIERR_INVALIDPARAM };
    if flags & DIEDFL_FORCEFEEDBACK != 0 {
        return DI_OK;
    }
    for kind in KINDS {
        let fits = match class {
            0 => true,
            2 => kind == Kind::Mouse,
            3 => kind == Kind::Keyboard,
            _ => class == kind.device_type() & 0xff,
        };
        if !fits {
            continue;
        }
        let mut instance = [0u32; 275];
        instance[0] = if this.is_wide { 1100 } else { 580 };
        describe_device(kind, instance.as_mut_ptr() as *mut u8, this.is_wide);
        if f(instance.as_mut_ptr() as *mut u8, argument) == 0 {
            break;
        }
    }
    DI_OK
}
unsafe extern "win64" fn GetDeviceStatus(_this: This<DirectInput>, id: *const Guid) -> Status {
    if KINDS.iter().any(|k| k.guid() == *id) { DI_OK } else { DIERR_DEVICENOTREG }
}
unsafe extern "win64" fn Initialize(_this: This<DirectInput>, _instance: usize, _version: u32) -> Status {
    DI_OK
}
unsafe extern "win64" fn FindDevice(_this: This<DirectInput>, _class: usize, _name: usize, _out: usize) -> Status {
    DIERR_DEVICENOTREG
}
/// Finds the devices that suit a map of actions. No program that needs it is known.
unsafe extern "win64" fn EnumDevicesBySemantics(
    _this: This<DirectInput>, _user: usize, _format: usize, _f: usize, _argument: usize, _flags: u32,
) -> Status {
    DI_OK
}
unsafe extern "win64" fn DirectInput8Create(
    _instance: usize, _version: u32, id: *const Guid, out: *mut usize, _outer: usize,
) -> Status {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    Ref::new(DirectInput { is_wide: *id != DIRECT_INPUT_8A }).give_to(out);
    DI_OK
}

// --- IDirectInputDevice8 ---

struct Device {
    kind: Kind,
    is_wide: bool,
    shared: Shared,
}
impl Class for Device {
    fn interfaces(&self) -> &'static [Interface] {
        if self.is_wide {
            interfaces!(Device, "IDirectInputDevice8"; [DEVICE_8W] {
                GetCapabilities EnumObjects GetProperty SetProperty Acquire Unacquire GetDeviceState GetDeviceData
                SetDataFormat SetEventNotification SetCooperativeLevel GetObjectInfo GetDeviceInfo "RunControlPanel"
                InitializeDevice "CreateEffect" EnumEffects "GetEffectInfo" "GetForceFeedbackState"
                "SendForceFeedbackCommand" EnumCreatedEffectObjects "Escape" Poll "SendDeviceData" "EnumEffectsInFile"
                "WriteEffectToFile" "BuildActionMap" "SetActionMap" "GetImageInfo" })
        } else {
            interfaces!(Device, "IDirectInputDevice8"; [DEVICE_8A] {
                GetCapabilities EnumObjects GetProperty SetProperty Acquire Unacquire GetDeviceState GetDeviceData
                SetDataFormat SetEventNotification SetCooperativeLevel GetObjectInfo GetDeviceInfo "RunControlPanel"
                InitializeDevice "CreateEffect" EnumEffects "GetEffectInfo" "GetForceFeedbackState"
                "SendForceFeedbackCommand" EnumCreatedEffectObjects "Escape" Poll "SendDeviceData" "EnumEffectsInFile"
                "WriteEffectToFile" "BuildActionMap" "SetActionMap" "GetImageInfo" })
        }
    }
}
unsafe extern "win64" fn GetCapabilities(this: This<Device>, out: *mut u32) -> Status {
    const DIDC_ATTACHED: u32 = 1;
    let size = *out as usize;
    if size != 24 && size != 44 {
        return DIERR_INVALIDPARAM;
    }
    std::ptr::write_bytes(out.add(1), 0, size / 4 - 1);
    let axes = if this.kind == Kind::Mouse { AXES } else { 0 };
    *out.add(1) = DIDC_ATTACHED;
    *out.add(2) = this.kind.device_type();
    *out.add(3) = axes as u32;
    *out.add(4) = (this.kind.objects().count() - axes) as u32;
    DI_OK
}
/// DIDEVICEOBJECTINSTANCE without its size.
unsafe fn describe_object(object: &Object, offset: u32, out: *mut u8, is_wide: bool) {
    const NAME: usize = 32;
    let size = *(out as *const u32) as usize;
    std::ptr::write_bytes(out.add(4), 0, size - 4);
    (out.add(4) as *mut Guid).write_unaligned(object.guid);
    *(out.add(20) as *mut u32) = offset;
    *(out.add(24) as *mut u32) = object.id;
    put_name(&object.name, out.add(NAME), is_wide);
}
fn object_size(is_wide: bool) -> u32 {
    if is_wide { 576 } else { 316 }
}
unsafe extern "win64" fn EnumObjects(
    this: This<Device>, f: Option<unsafe extern "win64" fn(*mut u8, usize) -> Bool>, argument: usize, flags: u32,
) -> Status {
    let Some(f) = f else { return DIERR_INVALIDPARAM };
    for (_, object) in this.kind.objects() {
        if flags & 0xff != 0 && flags & 0xff & object.id == 0 {
            continue;
        }
        let mut instance = [0u32; 144];
        instance[0] = object_size(this.is_wide);
        describe_object(&object, object.offset, instance.as_mut_ptr() as *mut u8, this.is_wide);
        if f(instance.as_mut_ptr() as *mut u8, argument) == 0 {
            break;
        }
    }
    DI_OK
}
const DIPROP_BUFFERSIZE: usize = 1;
const DIPROP_AXISMODE: usize = 2;
const DIPROP_GRANULARITY: usize = 3;
const DIPROP_RANGE: usize = 4;
/// After the size, the size of the header, the object and how it is given comes the value.
unsafe extern "win64" fn GetProperty(this: This<Device>, id: usize, out: *mut u32) -> Status {
    const WHEEL_DELTA: u32 = 120;
    let state = this.shared.lock().unwrap();
    let value = out.add(4);
    match id {
        DIPROP_BUFFERSIZE => *value = state.room as u32,
        DIPROP_AXISMODE => *value = !state.is_absolute as u32,
        DIPROP_GRANULARITY if this.kind == Kind::Mouse => {
            let Some(object) = find_object(&state, *out.add(2), *out.add(3)) else { return DIERR_OBJECTNOTFOUND };
            *value = if object == 2 { WHEEL_DELTA } else { 1 };
        }
        DIPROP_RANGE if this.kind == Kind::Mouse => {
            // There is no limit in either direction.
            *value = i32::MIN as u32;
            *value.add(1) = i32::MAX as u32;
        }
        _ => return DIERR_UNSUPPORTED,
    }
    DI_OK
}
unsafe extern "win64" fn SetProperty(this: This<Device>, id: usize, value: *const u32) -> Status {
    let mut state = this.shared.lock().unwrap();
    let value = *value.add(4);
    match id {
        DIPROP_BUFFERSIZE | DIPROP_AXISMODE if state.is_acquired => return DIERR_ACQUIRED,
        DIPROP_BUFFERSIZE => {
            const MOST: u32 = 65536;
            state.room = value.min(MOST) as usize;
            state.waiting.clear();
        }
        DIPROP_AXISMODE => state.is_absolute = value == 0,
        _ => return DIERR_UNSUPPORTED,
    }
    DI_OK
}
unsafe extern "win64" fn Acquire(this: This<Device>) -> Status {
    const DISCL_FOREGROUND: u32 = 4;
    let windows = state();
    let mut device = this.shared.lock().unwrap();
    if device.format.is_empty() {
        return DIERR_INVALIDPARAM;
    }
    if device.is_acquired {
        return S_FALSE;
    }
    if let Some((hwnd, flags)) = device.level {
        let is_in_front = windows.foreground != 0 && windows.get(hwnd).is_some() && windows.root(hwnd) == windows.foreground;
        if flags & DISCL_FOREGROUND != 0 && !is_in_front {
            return DIERR_OTHERAPPHASPRIO;
        }
    }
    device.is_acquired = true;
    device.is_lost = false;
    device.has_overflowed = false;
    device.waiting.clear();
    // Keys that are held already count as held.
    if this.kind == Kind::Keyboard {
        for key in windows.input.held_keys() {
            device.held[number_of_key(key) as usize] = true;
        }
    } else {
        for button in windows.input.held_buttons() {
            device.held[number_of_button(button)] = true;
        }
    }
    DI_OK
}
unsafe extern "win64" fn Unacquire(this: This<Device>) -> Status {
    let mut state = this.shared.lock().unwrap();
    state.is_lost = false;
    if !state.is_acquired {
        return S_FALSE;
    }
    state.unacquire();
    DI_OK
}
unsafe extern "win64" fn GetDeviceState(this: This<Device>, size: u32, out: *mut u8) -> Status {
    let mut state = this.shared.lock().unwrap();
    if let Err(status) = state.check() {
        return status;
    }
    if out.is_null() || size != state.size {
        return DIERR_INVALIDPARAM;
    }
    std::ptr::write_bytes(out, 0, size as usize);
    for (object, offset) in &state.format {
        let at = out.add(*offset as usize);
        if this.kind == Kind::Mouse && *object < AXES {
            (at as *mut i32).write_unaligned(state.axes[*object]);
        } else {
            *at = if state.held[*object] { 0x80 } else { 0 };
        }
    }
    if !state.is_absolute {
        state.axes = [0; AXES];
    }
    DI_OK
}
unsafe extern "win64" fn GetDeviceData(
    this: This<Device>, size: u32, out: *mut u8, n: *mut u32, flags: u32,
) -> Status {
    const DIGDD_PEEK: u32 = 1;
    let mut state = this.shared.lock().unwrap();
    if n.is_null() || !matches!(size, 16 | 24) {
        return DIERR_INVALIDPARAM;
    }
    if state.room == 0 {
        return DIERR_NOTBUFFERED;
    }
    if let Err(status) = state.check() {
        return status;
    }
    let taken = state.waiting.len().min(*n as usize);
    if !out.is_null() {
        for (i, data) in state.waiting.iter().take(taken).enumerate() {
            let at = out.add(i * size as usize);
            std::ptr::copy_nonoverlapping(data as *const ObjectData as *const u8, at, size as usize);
        }
    }
    *n = taken as u32;
    let has_overflowed = state.has_overflowed;
    if flags & DIGDD_PEEK == 0 {
        state.waiting.drain(..taken);
        state.has_overflowed = false;
    }
    if has_overflowed { S_FALSE } else { DI_OK }
}
#[repr(C)]
struct DataFormat {
    size: u32,
    object_size: u32,
    flags: u32,
    data_size: u32,
    n: u32,
    objects: *const ObjectFormat,
}
narrow::shape!(DataFormat { size: u32, object_size: u32, flags: u32, data_size: u32, n: u32, objects: *const ObjectFormat });
#[repr(C)]
struct ObjectFormat {
    guid: *const Guid,
    offset: u32,
    id: u32,
    flags: u32,
}
narrow::shape!(ObjectFormat { guid: *const Guid, offset: u32, id: u32, flags: u32 });
unsafe extern "win64" fn SetDataFormat(this: This<Device>, format: *const DataFormat) -> Status {
    const DIDF_ABSAXIS: u32 = 1;
    let Some(format) = format.as_ref() else { return E_POINTER };
    let sizes = (narrow::types::size::<DataFormat>() as u32, narrow::types::size::<ObjectFormat>() as u32);
    if (format.size, format.object_size) != sizes {
        return DIERR_INVALIDPARAM;
    }
    let mut state = this.shared.lock().unwrap();
    if state.is_acquired {
        return DIERR_ACQUIRED;
    }
    let objects: Vec<(usize, Object)> = this.kind.objects().collect();
    let mut found: Vec<(usize, u32)> = Vec::new();
    for i in 0..format.n as usize {
        let wanted = narrow::List::from(format.objects).get(i);
        let instance = wanted.id >> 8 & ANY_INSTANCE;
        let suits = |(index, object): &&(usize, Object)| {
            (wanted.guid.is_null() || *wanted.guid == object.guid)
                && wanted.id & object.id & 0xff != 0
                && (instance == ANY_INSTANCE || instance == object.id >> 8)
                && !found.iter().any(|(used, _)| used == index)
        };
        let room = |index: usize| if this.kind == Kind::Mouse && index < AXES { 4 } else { 1 };
        match objects.iter().find(suits) {
            Some((index, _)) if wanted.offset.saturating_add(room(*index)) <= format.data_size => {
                found.push((*index, wanted.offset));
            }
            None if wanted.id & DIDFT_OPTIONAL != 0 => {}
            _ => return DIERR_INVALIDPARAM,
        }
    }
    state.format = found;
    state.size = format.data_size;
    state.is_absolute = format.flags & DIDF_ABSAXIS != 0;
    DI_OK
}
unsafe extern "win64" fn SetEventNotification(this: This<Device>, event: Handle) -> Status {
    let mut state = this.shared.lock().unwrap();
    if state.is_acquired {
        return DIERR_ACQUIRED;
    }
    state.event = event;
    DI_OK
}
unsafe extern "win64" fn SetCooperativeLevel(this: This<Device>, hwnd: Hwnd, flags: u32) -> Status {
    let has_one_of = |a: u32, b: u32| (flags & a != 0) != (flags & b != 0);
    if !has_one_of(1, 2) || !has_one_of(4, 8) {
        return DIERR_INVALIDPARAM;
    }
    let mut state = this.shared.lock().unwrap();
    if state.is_acquired {
        return DIERR_ACQUIRED;
    }
    state.level = Some((hwnd, flags));
    DI_OK
}
/// The object at an offset in the format of the program, or with a type and number.
fn find_object(state: &DeviceState, which: u32, how: u32) -> Option<usize> {
    const DIPH_BYOFFSET: u32 = 1;
    const DIPH_BYID: u32 = 2;
    match how {
        DIPH_BYOFFSET => state.format.iter().find(|(_, offset)| *offset == which).map(|(object, _)| *object),
        DIPH_BYID => state.kind.objects().find(|(_, o)| o.id == which).map(|(i, _)| i),
        _ => None,
    }
}
unsafe extern "win64" fn GetObjectInfo(this: This<Device>, out: *mut u8, which: u32, how: u32) -> Status {
    if *(out as *const u32) != object_size(this.is_wide) {
        return DIERR_INVALIDPARAM;
    }
    let state = this.shared.lock().unwrap();
    let Some(index) = find_object(&state, which, how) else { return DIERR_OBJECTNOTFOUND };
    let object = this.kind.object(index).unwrap();
    let offset = state.format.iter().find(|(o, _)| *o == index).map_or(object.offset, |(_, offset)| *offset);
    describe_object(&object, offset, out, this.is_wide);
    DI_OK
}
unsafe extern "win64" fn GetDeviceInfo(this: This<Device>, out: *mut u8) -> Status {
    // Version 3 has neither the id of the driver nor the usage.
    let full = if this.is_wide { 1100 } else { 580 };
    if !matches!(*(out as *const u32), size if size == full || size == full - 20) {
        return DIERR_INVALIDPARAM;
    }
    describe_device(this.kind, out, this.is_wide);
    DI_OK
}
unsafe extern "win64" fn InitializeDevice(_this: This<Device>, _instance: usize, _version: u32, _id: usize) -> Status {
    DI_OK
}
/// Neither device has force feedback.
unsafe extern "win64" fn EnumEffects(_this: This<Device>, _f: usize, _argument: usize, _type: u32) -> Status {
    DI_OK
}
unsafe extern "win64" fn EnumCreatedEffectObjects(_this: This<Device>, _f: usize, _argument: usize, _flags: u32) -> Status {
    DI_OK
}
unsafe extern "win64" fn Poll(this: This<Device>) -> Status {
    if this.shared.lock().unwrap().is_acquired { S_FALSE } else { DIERR_NOTACQUIRED }
}
