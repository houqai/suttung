//! XInput game controllers, read from the GameController framework of macOS.
//!
//! XInput knows four controllers, numbered from 0. Here the controllers with an extended gamepad
//! profile take the numbers in the order of `[GCController controllers]`. Every call reads their
//! elements directly: no handlers and no run loop of our own, so a program that never asks costs
//! nothing. macOS delivers the values to the main run loop, which runs while the program has
//! windows.
//!
//! A test puts one controller in `SUTTUNG_FAKE_GAMEPAD`, since a computer without a controller
//! has nothing to read. `@path` there names a file with the same text that is read on every call,
//! so that a test can change the controller while it runs.
#![allow(non_snake_case)]
use crate::kernel32::Bool;
use crate::modules::api;
use gunnlod::metal::{self, Id, Obj, Pool};
use gunnlod::msg;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, MutexGuard};

api! {
    XInputGetState XInputSetState XInputGetCapabilities XInputEnable XInputGetBatteryInformation XInputGetKeystroke
    XInputGetStateEx
}
pub const XINPUT_ORDINALS: &[(u16, &str)] = &[
    (2, "XInputGetState"),
    (3, "XInputSetState"),
    (4, "XInputGetCapabilities"),
    (5, "XInputEnable"),
    (7, "XInputGetBatteryInformation"),
    (8, "XInputGetKeystroke"),
    (100, "XInputGetStateEx"),
];

const ERROR_SUCCESS: u32 = 0;
const ERROR_BAD_ARGUMENTS: u32 = 160;
const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
/// No key is waiting for XInputGetKeystroke.
const ERROR_EMPTY: u32 = 4306;

// The buttons of XINPUT_GAMEPAD, as bits of wButtons.
const DPAD_UP: u16 = 0x0001;
const DPAD_DOWN: u16 = 0x0002;
const DPAD_LEFT: u16 = 0x0004;
const DPAD_RIGHT: u16 = 0x0008;
const START: u16 = 0x0010;
const BACK: u16 = 0x0020;
const LEFT_THUMB: u16 = 0x0040;
const RIGHT_THUMB: u16 = 0x0080;
const LEFT_SHOULDER: u16 = 0x0100;
const RIGHT_SHOULDER: u16 = 0x0200;
/// Only XInputGetStateEx reports it, the usual call never has this bit.
const GUIDE: u16 = 0x0400;
const A: u16 = 0x1000;
const B: u16 = 0x2000;
const X: u16 = 0x4000;
const Y: u16 = 0x8000;

// Codes of buttons for XInputGetKeystroke, from VK_PAD_* of Windows.
const KEY_A: u16 = 0x5800;
const KEY_B: u16 = 0x5801;
const KEY_X: u16 = 0x5802;
const KEY_Y: u16 = 0x5803;
const KEY_RIGHT_SHOULDER: u16 = 0x5804;
const KEY_LEFT_SHOULDER: u16 = 0x5805;
const KEY_LEFT_TRIGGER: u16 = 0x5806;
const KEY_RIGHT_TRIGGER: u16 = 0x5807;
const KEY_DPAD_UP: u16 = 0x5810;
const KEY_DPAD_DOWN: u16 = 0x5811;
const KEY_DPAD_LEFT: u16 = 0x5812;
const KEY_DPAD_RIGHT: u16 = 0x5813;
const KEY_START: u16 = 0x5814;
const KEY_BACK: u16 = 0x5815;
const KEY_LEFT_THUMB: u16 = 0x5816;
const KEY_RIGHT_THUMB: u16 = 0x5817;
const KEY_GUIDE: u16 = 0x5820;

/// Every button and the code of its keystroke. Pressing a stick and pushing it far report the
/// same code, as in Windows.
const BUTTON_KEYS: [(u16, u16); 15] = [
    (DPAD_UP, KEY_DPAD_UP),
    (DPAD_DOWN, KEY_DPAD_DOWN),
    (DPAD_LEFT, KEY_DPAD_LEFT),
    (DPAD_RIGHT, KEY_DPAD_RIGHT),
    (START, KEY_START),
    (BACK, KEY_BACK),
    (LEFT_THUMB, KEY_LEFT_THUMB),
    (RIGHT_THUMB, KEY_RIGHT_THUMB),
    (LEFT_SHOULDER, KEY_LEFT_SHOULDER),
    (RIGHT_SHOULDER, KEY_RIGHT_SHOULDER),
    (GUIDE, KEY_GUIDE),
    (A, KEY_A),
    (B, KEY_B),
    (X, KEY_X),
    (Y, KEY_Y),
];

/// XINPUT_GAMEPAD
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Debug)]
struct Gamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_x: i16,
    left_y: i16,
    right_x: i16,
    right_y: i16,
}
/// XINPUT_STATE
#[repr(C)]
struct State {
    packet: u32,
    gamepad: Gamepad,
}
/// XINPUT_VIBRATION
#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
struct Vibration {
    left: u16,
    right: u16,
}
narrow::same!(Vibration);
/// XINPUT_CAPABILITIES
#[repr(C)]
struct Capabilities {
    kind: u8,
    subtype: u8,
    flags: u16,
    gamepad: Gamepad,
    vibration: Vibration,
}
/// XINPUT_KEYSTROKE
#[repr(C)]
#[derive(Clone, Copy)]
struct Keystroke {
    key: u16,
    unicode: u16,
    flags: u32,
    user: u8,
    hid: u8,
    reserved: u16,
}
const _: () = {
    assert!(size_of::<Gamepad>() == 12);
    assert!(size_of::<State>() == 16);
    assert!(size_of::<Capabilities>() == 20);
    assert!(size_of::<Keystroke>() == 12);
};

impl Gamepad {
    const ZERO: Gamepad =
        Gamepad { buttons: 0, left_trigger: 0, right_trigger: 0, left_x: 0, left_y: 0, right_x: 0, right_y: 0 };
}

/// What one controller reports, in the units of macOS: sticks from -1 to 1, triggers from 0 to 1.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Values {
    left_x: f32,
    left_y: f32,
    right_x: f32,
    right_y: f32,
    left_trigger: f32,
    right_trigger: f32,
    /// The buttons that are held, as bits of XINPUT_GAMEPAD.
    held: u16,
}
impl Values {
    fn gamepad(self) -> Gamepad {
        Gamepad {
            buttons: self.held,
            left_trigger: trigger(self.left_trigger),
            right_trigger: trigger(self.right_trigger),
            left_x: thumb(self.left_x),
            left_y: thumb(self.left_y),
            right_x: thumb(self.right_x),
            right_y: thumb(self.right_y),
        }
    }
}
/// A stick goes from -32768 to 32767, as XInput tells programs.
fn thumb(value: f32) -> i16 {
    if !value.is_finite() {
        return 0;
    }
    let value = value.clamp(-1.0, 1.0);
    if value >= 0.0 { (value * 32767.0).round() as i16 } else { (value * 32768.0).round() as i16 }
}
fn trigger(value: f32) -> u8 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}
/// The directional pad of macOS can be a stick: a value past half its way presses a direction.
fn from_dpad(x: f32, y: f32) -> u16 {
    let mut bits = 0;
    if y > 0.5 {
        bits |= DPAD_UP;
    }
    if y < -0.5 {
        bits |= DPAD_DOWN;
    }
    if x < -0.5 {
        bits |= DPAD_LEFT;
    }
    if x > 0.5 {
        bits |= DPAD_RIGHT;
    }
    bits
}

// --- Reading the controllers ---

#[link(name = "GameController", kind = "framework")]
#[link(name = "CoreHaptics", kind = "framework")]
extern "C" {
    /// Names in CoreHaptics and GameController, each a string.
    static GCHapticsLocalityDefault: Id;
    static CHHapticEventTypeHapticContinuous: Id;
    static CHHapticEventParameterIDHapticIntensity: Id;
    static CHHapticDynamicParameterIDHapticIntensityControl: Id;
}

/// Sends no error: these calls have nothing to tell us.
fn no_error() -> *mut c_void {
    std::ptr::null_mut()
}

/// The controllers that macOS reports, or the one a test has put in its place.
fn poll() -> Vec<(Option<Obj>, Values)> {
    match fake() {
        Some(Some(values)) => return vec![(None, values)],
        Some(None) => return Vec::new(),
        None => {}
    }
    unsafe {
        let _pool = Pool::new();
        let list = msg!(metal::class(c"GCController"), "controllers"; Id);
        if list.is_null() {
            return Vec::new();
        }
        let count: usize = msg!(list, "count"; usize);
        (0..count)
            .filter_map(|i| {
                let controller = msg!(list, "objectAtIndex:", i => usize; Id);
                // The autoreleased array may be the last owner after a disconnect.
                Some((Some(Obj::retain(controller)?), read(controller)?))
            })
            .collect()
    }
}
unsafe fn value_of(element: Id) -> f32 {
    if element.is_null() { 0.0 } else { msg!(element, "value"; f32) }
}
unsafe fn is_pressed(element: Id) -> bool {
    if element.is_null() { false } else { msg!(element, "isPressed"; bool) }
}
unsafe fn stick(dpad: Id) -> (f32, f32) {
    if dpad.is_null() {
        return (0.0, 0.0);
    }
    (value_of(msg!(dpad, "xAxis"; Id)), value_of(msg!(dpad, "yAxis"; Id)))
}
/// Only a controller with an extended gamepad profile suits XInput: it has both sticks and both
/// triggers. Everything else, such as remotes, is ignored.
unsafe fn read(controller: Id) -> Option<Values> {
    let pad = msg!(controller, "extendedGamepad"; Id);
    if pad.is_null() {
        return None;
    }
    let (left_x, left_y) = stick(msg!(pad, "leftThumbstick"; Id));
    let (right_x, right_y) = stick(msg!(pad, "rightThumbstick"; Id));
    let dpad = msg!(pad, "dpad"; Id);
    let (dpad_x, dpad_y) = stick(dpad);
    let mut held = from_dpad(dpad_x, dpad_y);
    let mut hold = |name: Id, bit: u16| {
        if is_pressed(name) {
            held |= bit;
        }
    };
    hold(msg!(pad, "buttonA"; Id), A);
    hold(msg!(pad, "buttonB"; Id), B);
    hold(msg!(pad, "buttonX"; Id), X);
    hold(msg!(pad, "buttonY"; Id), Y);
    hold(msg!(pad, "leftShoulder"; Id), LEFT_SHOULDER);
    hold(msg!(pad, "rightShoulder"; Id), RIGHT_SHOULDER);
    hold(msg!(pad, "buttonMenu"; Id), START);
    hold(msg!(pad, "buttonOptions"; Id), BACK);
    hold(msg!(pad, "leftThumbstickButton"; Id), LEFT_THUMB);
    hold(msg!(pad, "rightThumbstickButton"; Id), RIGHT_THUMB);
    hold(msg!(pad, "buttonHome"; Id), GUIDE);
    if !dpad.is_null() {
        hold(msg!(dpad, "up"; Id), DPAD_UP);
        hold(msg!(dpad, "down"; Id), DPAD_DOWN);
        hold(msg!(dpad, "left"; Id), DPAD_LEFT);
        hold(msg!(dpad, "right"; Id), DPAD_RIGHT);
    }
    Some(Values {
        left_x,
        left_y,
        right_x,
        right_y,
        left_trigger: value_of(msg!(pad, "leftTrigger"; Id)),
        right_trigger: value_of(msg!(pad, "rightTrigger"; Id)),
        held,
    })
}

/// A controller that a test describes, such as `lx=0.5,ly=-1,lt=1,held=0x1000`.
/// None means that nothing is set, so real controllers are in charge.
fn fake() -> Option<Option<Values>> {
    let given = std::env::var("SUTTUNG_FAKE_GAMEPAD").ok()?;
    let text = match given.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path).unwrap_or_default(),
        None => given,
    };
    Some(parse_fake(&text))
}
fn parse_fake(text: &str) -> Option<Values> {
    let pairs: Vec<&str> = text.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    if pairs.is_empty() {
        return None;
    }
    let mut values = Values::default();
    for pair in pairs {
        let (key, value) = pair.split_once('=')?;
        let number = |value: &str| -> Option<f32> { value.trim().parse().ok() };
        match key.trim() {
            "lx" => values.left_x = number(value)?,
            "ly" => values.left_y = number(value)?,
            "rx" => values.right_x = number(value)?,
            "ry" => values.right_y = number(value)?,
            "lt" => values.left_trigger = number(value)?,
            "rt" => values.right_trigger = number(value)?,
            "held" => values.held = parse_bits(value.trim())?,
            _ => return None,
        }
    }
    Some(values)
}
/// A number of buttons, either in decimal or with `0x`.
fn parse_bits(text: &str) -> Option<u16> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u16::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

// --- Vibration ---

/// A pattern that plays for ever, with a strength that can change while it plays.
struct Haptic {
    /// Kept alive, since the player belongs to the engine.
    _engine: Obj,
    player: Obj,
    is_playing: bool,
}
/// Makes the engine and the player of a controller. None if the controller has no haptics.
unsafe fn make_haptic(controller: Id) -> Option<Haptic> {
    let _pool = Pool::new();
    let haptics = msg!(controller, "haptics"; Id);
    if haptics.is_null() {
        return None;
    }
    let engine = msg!(haptics, "createEngineWithLocality:", GCHapticsLocalityDefault => Id; Id);
    let engine = Obj::owned(engine)?;
    // Only vibration: no audio session is needed, and the engine must not stop while the game
    // does not change its speed.
    msg!(engine.0, "setPlaysHapticsOnly:", true => bool; ());
    msg!(engine.0, "setAutoShutdownEnabled:", false => bool; ());
    if !msg!(engine.0, "startAndReturnError:", no_error() => *mut c_void; bool) {
        return None;
    }
    let parameter = msg!(msg!(metal::class(c"CHHapticEventParameter"), "alloc"; Id),
        "initWithParameterID:value:", CHHapticEventParameterIDHapticIntensity => Id, 1.0f32 => f32; Id);
    let parameter = Obj::owned(parameter)?;
    let parameters = msg!(metal::class(c"NSArray"), "arrayWithObject:", parameter.0 => Id; Id);
    let event = msg!(msg!(metal::class(c"CHHapticEvent"), "alloc"; Id),
        "initWithEventType:parameters:relativeTime:duration:",
        CHHapticEventTypeHapticContinuous => Id, parameters => Id, 0.0f64 => f64, 1.0f64 => f64; Id);
    let event = Obj::owned(event)?;
    let events = msg!(metal::class(c"NSArray"), "arrayWithObject:", event.0 => Id; Id);
    let empty = msg!(metal::class(c"NSArray"), "array"; Id);
    let pattern = msg!(msg!(metal::class(c"CHHapticPattern"), "alloc"; Id),
        "initWithEvents:parameters:error:", events => Id, empty => Id, no_error() => *mut c_void; Id);
    let pattern = Obj::owned(pattern)?;
    let player = msg!(engine.0, "createAdvancedPlayerWithPattern:error:", pattern.0 => Id, no_error() => *mut c_void; Id);
    let player = Obj::owned(player)?;
    msg!(player.0, "setLoopEnabled:", true => bool; ());
    Some(Haptic { _engine: engine, player, is_playing: false })
}
/// Changes the strength of a vibration that has started.
unsafe fn set_strength(haptic: &Haptic, strength: f32) {
    if !haptic.is_playing {
        return;
    }
    let _pool = Pool::new();
    let parameter = msg!(msg!(metal::class(c"CHHapticDynamicParameter"), "alloc"; Id),
        "initWithParameterID:value:relativeTime:", CHHapticDynamicParameterIDHapticIntensityControl => Id,
        strength => f32, 0.0f64 => f64; Id);
    let Some(parameter) = Obj::owned(parameter) else { return };
    let list = msg!(metal::class(c"NSArray"), "arrayWithObject:", parameter.0 => Id; Id);
    msg!(haptic.player.0, "sendParameters:atTime:error:", list => Id, 0.0f64 => f64, no_error() => *mut c_void; bool);
}
unsafe fn start(haptic: &mut Haptic) {
    haptic.is_playing =
        msg!(haptic.player.0, "startAtTime:error:", 0.0f64 => f64, no_error() => *mut c_void; bool);
}
unsafe fn stop(haptic: &mut Haptic) {
    if haptic.is_playing {
        msg!(haptic.player.0, "stopAtTime:error:", 0.0f64 => f64, no_error() => *mut c_void; bool);
        haptic.is_playing = false;
    }
}
/// Sends the speeds of the two motors to the controller. The haptic engine knows only one
/// strength, so the stronger motor decides it.
fn vibrate(slot: &mut Slot, motors: Vibration) {
    let strength = motors.left.max(motors.right) as f32 / 65535.0;
    if strength == 0.0 {
        if let Some(haptic) = slot.haptic.as_mut() {
            let _pool = Pool::new();
            unsafe { stop(haptic) };
        }
        return;
    }
    let Some(controller) = slot.controller.as_ref().map(|c| c.0) else { return };
    if slot.haptic.is_none() {
        // Starting an engine takes time the first time.
        let _blocking = crate::thread::Blocking::enter();
        slot.haptic = unsafe { make_haptic(controller) };
        if slot.haptic.is_none() {
            gunnlod::once("this controller cannot vibrate".into());
            return;
        }
    }
    let haptic = slot.haptic.as_mut().unwrap();
    unsafe {
        if !haptic.is_playing {
            let _pool = Pool::new();
            start(haptic);
        }
        set_strength(haptic, strength);
    }
}

// --- The four slots of XInput ---

struct Slot {
    /// The controller that is here, kept alive so that its number stays the same.
    controller: Option<Obj>,
    connected: bool,
    gamepad: Gamepad,
    packet: u32,
    queue: VecDeque<Keystroke>,
    vibration: Vibration,
    haptic: Option<Haptic>,
}
impl Slot {
    const fn new() -> Slot {
        Slot {
            controller: None,
            connected: false,
            gamepad: Gamepad::ZERO,
            packet: 0,
            queue: VecDeque::new(),
            vibration: Vibration { left: 0, right: 0 },
            haptic: None,
        }
    }
    /// The program sees at most this many keystrokes that it has not taken yet.
    fn push(&mut self, keystroke: Keystroke) {
        const MOST: usize = 64;
        if self.queue.len() == MOST {
            self.queue.pop_front();
        }
        self.queue.push_back(keystroke);
    }
    /// Turns what changed since the last call into keystrokes.
    fn keep_keystrokes(&mut self, new: Gamepad, user: u8) {
        const DOWN: u32 = 1;
        const UP: u32 = 2;
        /// XINPUT_GAMEPAD_TRIGGER_THRESHOLD
        const TRIGGER: u8 = 30;
        /// XINPUT_GAMEPAD_LEFT_THUMB_DEADZONE and XINPUT_GAMEPAD_RIGHT_THUMB_DEADZONE
        const LEFT_DEADZONE: f64 = 7849.0;
        const RIGHT_DEADZONE: f64 = 8689.0;
        let old = self.gamepad;
        let mut events: Vec<(u16, u32)> = Vec::new();
        let changed = old.buttons ^ new.buttons;
        for (bit, key) in BUTTON_KEYS {
            if changed & bit != 0 {
                events.push((key, if new.buttons & bit != 0 { DOWN } else { UP }));
            }
        }
        let crossing = |was: bool, is: bool, key: u16, events: &mut Vec<(u16, u32)>| {
            if was != is {
                events.push((key, if is { DOWN } else { UP }));
            }
        };
        crossing(old.left_trigger > TRIGGER, new.left_trigger > TRIGGER, KEY_LEFT_TRIGGER, &mut events);
        crossing(old.right_trigger > TRIGGER, new.right_trigger > TRIGGER, KEY_RIGHT_TRIGGER, &mut events);
        let outside = |x: i16, y: i16, deadzone: f64| {
            let (x, y) = (f64::from(x), f64::from(y));
            x * x + y * y > deadzone * deadzone
        };
        crossing(
            outside(old.left_x, old.left_y, LEFT_DEADZONE),
            outside(new.left_x, new.left_y, LEFT_DEADZONE),
            KEY_LEFT_THUMB,
            &mut events,
        );
        crossing(
            outside(old.right_x, old.right_y, RIGHT_DEADZONE),
            outside(new.right_x, new.right_y, RIGHT_DEADZONE),
            KEY_RIGHT_THUMB,
            &mut events,
        );
        for (key, flags) in events {
            self.push(Keystroke { key, unicode: 0, flags, user, hid: 0, reserved: 0 });
        }
    }
}
static SLOTS: Mutex<[Slot; 4]> =
    Mutex::new([Slot::new(), Slot::new(), Slot::new(), Slot::new()]);
/// XInputEnable turns the controllers off without losing them.
static ENABLED: AtomicBool = AtomicBool::new(true);

/// Reads the controllers and brings the four slots up to date.
fn sample() -> MutexGuard<'static, [Slot; 4]> {
    let mut slots = SLOTS.lock().unwrap();
    let found = poll();
    let enabled = ENABLED.load(SeqCst);
    let _pool = Pool::new();
    for (index, slot) in slots.iter_mut().enumerate() {
        let seen = found.get(index).map(|(controller, values)| {
            (controller.as_ref().map_or(std::ptr::null_mut(), |c| c.0), *values)
        });
        let controller = seen.map_or(std::ptr::null_mut(), |(controller, _)| controller);
        let is_new = slot.controller.as_ref().map_or(!controller.is_null(), |old| old.0 != controller);
        if is_new {
            slot.haptic = None;
            slot.vibration = Vibration { left: 0, right: 0 };
            slot.queue.clear();
            slot.gamepad = Gamepad::ZERO;
            slot.connected = false;
            slot.controller = if controller.is_null() { None } else { Obj::retain(controller) };
            // The lights of the controller show which player it is. The numbers differ by one:
            // XInput starts at 0, macOS at GCControllerPlayerIndex1.
            if !controller.is_null() {
                msg!(controller, "setPlayerIndex:", index as isize => isize; ());
            }
        }
        let Some((_, values)) = seen else {
            slot.connected = false;
            slot.gamepad = Gamepad::ZERO;
            slot.queue.clear();
            continue;
        };
        let was_connected = slot.connected;
        slot.connected = true;
        if !enabled {
            slot.gamepad = Gamepad::ZERO;
            slot.queue.clear();
            continue;
        }
        let new = values.gamepad();
        if new != slot.gamepad {
            if was_connected {
                slot.keep_keystrokes(new, index as u8);
            }
            slot.gamepad = new;
            slot.packet = slot.packet.wrapping_add(1);
        }
    }
    slots
}

// --- Battery ---

/// The kind and the amount of the battery, as XInput reports them.
unsafe fn battery_of(controller: Id) -> (u8, u8) {
    const WIRED: u8 = 1;
    const ALKALINE: u8 = 2;
    const NIMH: u8 = 3;
    const LOW: u8 = 1;
    const MEDIUM: u8 = 2;
    const FULL: u8 = 3;
    if controller.is_null() {
        return (WIRED, FULL);
    }
    let _pool = Pool::new();
    let battery = msg!(controller, "battery"; Id);
    if battery.is_null() {
        return (WIRED, FULL);
    }
    let state: isize = msg!(battery, "batteryState"; isize);
    let charge: f32 = msg!(battery, "batteryLevel"; f32);
    let level = if charge >= 0.9 {
        FULL
    } else if charge >= 0.4 {
        MEDIUM
    } else if charge >= 0.1 {
        LOW
    } else {
        0
    };
    match state {
        // macOS does not know: usually a controller on a cable.
        -1 => (WIRED, FULL),
        // Discharging are the usual batteries that are put in.
        0 => (ALKALINE, level),
        // Charging and full are batteries that were built in.
        _ => (NIMH, level),
    }
}

// --- Functions of XInput ---

/// Whether a controller can vibrate. The controller of a test never does.
fn can_vibrate(controller: Id) -> bool {
    if controller.is_null() {
        return false;
    }
    let _pool = Pool::new();
    !msg!(controller, "haptics"; Id).is_null()
}

/// What a controller does at the moment. The sticks are left and right, each with x and y.
pub struct Pad {
    pub buttons: u16,
    pub triggers: [u8; 2],
    pub sticks: [i16; 4],
}
pub fn pad(user: u32) -> Option<Pad> {
    let slots = sample();
    let slot = slots.get(user as usize).filter(|s| s.connected)?;
    let pad = slot.gamepad;
    let (triggers, sticks) = ([pad.left_trigger, pad.right_trigger], [pad.left_x, pad.left_y, pad.right_x, pad.right_y]);
    Some(Pad { buttons: pad.buttons & !GUIDE, triggers, sticks })
}

fn get_state(user: u32, out: *mut u8, has_guide: bool) -> u32 {
    if user >= 4 || out.is_null() {
        return ERROR_BAD_ARGUMENTS;
    }
    if !ENABLED.load(SeqCst) {
        // A disabled controller reports nothing and does not say that it is missing.
        unsafe { std::ptr::write_bytes(out, 0, size_of::<State>()) };
        return ERROR_SUCCESS;
    }
    let slots = sample();
    let slot = &slots[user as usize];
    if !slot.connected {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    let mut gamepad = slot.gamepad;
    if !has_guide {
        gamepad.buttons &= !GUIDE;
    }
    let state = State { packet: slot.packet, gamepad };
    unsafe { std::ptr::write_unaligned(out as *mut State, state) };
    ERROR_SUCCESS
}
unsafe extern "win64" fn XInputGetState(user: u32, out: *mut u8) -> u32 {
    get_state(user, out, false)
}
/// Ordinal 100 of XInput: the same state, with the guide button.
unsafe extern "win64" fn XInputGetStateEx(user: u32, out: *mut u8) -> u32 {
    get_state(user, out, true)
}
unsafe extern "win64" fn XInputSetState(user: u32, vibration: *const Vibration) -> u32 {
    if user >= 4 || vibration.is_null() {
        return ERROR_BAD_ARGUMENTS;
    }
    let mut slots = sample();
    let slot = &mut slots[user as usize];
    if !slot.connected {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    let wanted = if ENABLED.load(SeqCst) { vibration.read_unaligned() } else { Vibration { left: 0, right: 0 } };
    if slot.vibration != wanted {
        slot.vibration = wanted;
        vibrate(slot, wanted);
    }
    ERROR_SUCCESS
}
unsafe extern "win64" fn XInputGetCapabilities(user: u32, _flags: u32, out: *mut u8) -> u32 {
    /// XINPUT_DEVTYPE_GAMEPAD and XINPUT_DEVSUBTYPE_GAMEPAD.
    const GAMEPAD: u8 = 1;
    /// XINPUT_CAPS_FFB_SUPPORTED.
    const FORCE_FEEDBACK: u16 = 1;
    /// Every button except the guide button.
    const EVERY_BUTTON: u16 = 0xF3FF;
    /// What Windows tells programs about the range of the sticks: -64.
    const AXIS: i16 = -64;
    if user >= 4 || out.is_null() {
        return ERROR_BAD_ARGUMENTS;
    }
    let slots = sample();
    let slot = &slots[user as usize];
    if !slot.connected {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    let controller = slot.controller.as_ref().map_or(std::ptr::null_mut(), |c| c.0);
    let haptic = can_vibrate(controller);
    let caps = Capabilities {
        kind: GAMEPAD,
        subtype: GAMEPAD,
        flags: if haptic { FORCE_FEEDBACK } else { 0 },
        gamepad: Gamepad {
            buttons: EVERY_BUTTON,
            left_trigger: 0xff,
            right_trigger: 0xff,
            left_x: AXIS,
            left_y: AXIS,
            right_x: AXIS,
            right_y: AXIS,
        },
        vibration: if haptic { Vibration { left: 0xffff, right: 0xffff } } else { Vibration { left: 0, right: 0 } },
    };
    std::ptr::write_unaligned(out as *mut Capabilities, caps);
    ERROR_SUCCESS
}
unsafe extern "win64" fn XInputGetBatteryInformation(user: u32, device: u8, out: *mut u8) -> u32 {
    /// BATTERY_DEVTYPE_GAMEPAD is the only kind of device that XInput has.
    const GAMEPAD: u8 = 0;
    if user >= 4 || device != GAMEPAD || out.is_null() {
        return ERROR_BAD_ARGUMENTS;
    }
    let slots = sample();
    let slot = &slots[user as usize];
    if !slot.connected {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    let controller = slot.controller.as_ref().map_or(std::ptr::null_mut(), |c| c.0);
    let (kind, level) = battery_of(controller);
    out.write(kind);
    out.add(1).write(level);
    ERROR_SUCCESS
}
unsafe extern "win64" fn XInputGetKeystroke(user: u32, reserved: u32, out: *mut u8) -> u32 {
    /// XUSER_INDEX_ANY: any of the four.
    const ANY: u32 = 0xff;
    if reserved != 0 || out.is_null() || (user != ANY && user >= 4) {
        return ERROR_BAD_ARGUMENTS;
    }
    if !ENABLED.load(SeqCst) {
        return ERROR_EMPTY;
    }
    let mut slots = sample();
    let found = if user == ANY {
        slots.iter_mut().enumerate().find_map(|(index, slot)| slot.queue.pop_front().map(|k| (index, k)))
    } else {
        let slot = &mut slots[user as usize];
        if !slot.connected {
            return ERROR_DEVICE_NOT_CONNECTED;
        }
        slot.queue.pop_front().map(|k| (user as usize, k))
    };
    let Some((index, mut keystroke)) = found else { return ERROR_EMPTY };
    keystroke.user = index as u8;
    std::ptr::write_unaligned(out as *mut Keystroke, keystroke);
    ERROR_SUCCESS
}
unsafe extern "win64" fn XInputEnable(enable: Bool) {
    ENABLED.store(enable != 0, SeqCst);
    if !ENABLED.load(SeqCst) {
        let mut slots = SLOTS.lock().unwrap();
        for slot in slots.iter_mut() {
            slot.queue.clear();
            slot.gamepad = Gamepad::ZERO;
            slot.vibration = Vibration { left: 0, right: 0 };
            if let Some(haptic) = slot.haptic.as_mut() {
                let _pool = Pool::new();
                stop(haptic);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sticks_cover_the_whole_range() {
        assert_eq!(thumb(0.0), 0);
        assert_eq!(thumb(1.0), 32767);
        assert_eq!(thumb(-1.0), -32768);
        assert_eq!(thumb(0.5), 16384);
        assert_eq!(thumb(-0.5), -16384);
        // A stick that claims more than it can is cut off.
        assert_eq!(thumb(2.0), 32767);
        assert_eq!(thumb(-2.0), -32768);
        assert_eq!(thumb(f32::NAN), 0);
    }

    #[test]
    fn triggers_cover_the_whole_range() {
        assert_eq!(trigger(0.0), 0);
        assert_eq!(trigger(1.0), 255);
        assert_eq!(trigger(0.5), 128);
        assert_eq!(trigger(-1.0), 0);
        assert_eq!(trigger(3.0), 255);
        assert_eq!(trigger(f32::NAN), 0);
    }

    #[test]
    fn dpad_takes_a_direction_past_half() {
        assert_eq!(from_dpad(0.0, 1.0), DPAD_UP);
        assert_eq!(from_dpad(0.0, -0.8), DPAD_DOWN);
        assert_eq!(from_dpad(-1.0, 0.0), DPAD_LEFT);
        assert_eq!(from_dpad(0.6, 0.0), DPAD_RIGHT);
        assert_eq!(from_dpad(0.4, 0.4), 0);
        assert_eq!(from_dpad(1.0, -1.0), DPAD_DOWN | DPAD_RIGHT);
    }

    #[test]
    fn fake_text_becomes_values() {
        let values = parse_fake("lx=-1, ly=0.5, rt=1, held=0x1000").unwrap();
        assert_eq!(values.left_x, -1.0);
        assert_eq!(values.left_y, 0.5);
        assert_eq!(values.right_trigger, 1.0);
        assert_eq!(values.held, A);
        let pad = values.gamepad();
        assert_eq!(pad.left_x, -32768);
        assert_eq!(pad.left_y, 16384);
        assert_eq!(pad.right_trigger, 255);
        assert_eq!(pad.buttons, A);
    }

    #[test]
    fn fake_text_with_unknown_names_is_no_controller() {
        assert!(parse_fake("").is_none());
        assert!(parse_fake("  ").is_none());
        assert!(parse_fake("lx=1,nonsense=2").is_none());
        assert!(parse_fake("held=0xzz").is_none());
    }

    #[test]
    fn changes_become_keystrokes() {
        let mut slot = Slot::new();
        let first = Gamepad { buttons: A, ..Gamepad::ZERO };
        slot.gamepad = first;
        let second = Gamepad { buttons: A | B | DPAD_UP, left_trigger: 200, ..Gamepad::ZERO };
        slot.keep_keystrokes(second, 1);
        let keys: Vec<(u16, u32, u8)> = slot.queue.iter().map(|k| (k.key, k.flags, k.user)).collect();
        assert!(keys.contains(&(KEY_B, 1, 1)));
        assert!(keys.contains(&(KEY_DPAD_UP, 1, 1)));
        assert!(keys.contains(&(KEY_LEFT_TRIGGER, 1, 1)));
        // A button that stays held says nothing.
        assert!(!keys.iter().any(|k| k.0 == KEY_A));
        slot.gamepad = second;
        slot.keep_keystrokes(Gamepad { buttons: DPAD_UP, left_trigger: 10, ..Gamepad::ZERO }, 1);
        let released: Vec<(u16, u32)> = slot.queue.iter().skip(keys.len()).map(|k| (k.key, k.flags)).collect();
        assert!(released.contains(&(KEY_B, 2)));
        assert!(released.contains(&(KEY_A, 2)));
        assert!(released.contains(&(KEY_LEFT_TRIGGER, 2)));
    }

    #[test]
    fn sticks_become_keystrokes_only_past_their_deadzone() {
        let mut slot = Slot::new();
        // Inside the left deadzone of 7849.
        let inside = Gamepad { left_x: 5000, left_y: 5000, ..Gamepad::ZERO };
        slot.keep_keystrokes(inside, 0);
        assert!(slot.queue.is_empty());
        // Pushing up past it.
        slot.gamepad = inside;
        let up = Gamepad { left_x: 0, left_y: 20000, ..Gamepad::ZERO };
        slot.keep_keystrokes(up, 0);
        assert_eq!(slot.queue.len(), 1);
        assert_eq!(slot.queue[0].key, KEY_LEFT_THUMB);
        assert_eq!(slot.queue[0].flags, 1);
    }
}
