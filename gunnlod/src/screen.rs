//! Where frames go: the layer of a window, which has a few pictures that the screen takes in turn.
//!
//! Every frame that a program draws is given to the screen. With an interval in `Present`, that happens between two
//! pictures of the screen, and at once without one. If all pictures of the layer are taken, the program waits.
use crate::metal::{self, Id, Obj, Pool};
use std::ffi::c_void;
use std::sync::Mutex;

/// What becomes of each value of red, green and blue. Programs call it gamma, and make dark places brighter with it.
pub type Ramp = [[u16; 256]; 3];
/// The same in the order that the shader reads.
pub type RampForShader = Box<[[u16; 4]; 256]>;
/// Each part of a colour stays as it is.
pub fn usual_ramp() -> Ramp {
    [std::array::from_fn(|i| i as u16 * 0x101); 3]
}
/// On Windows it belongs to the whole screen. Here only the window that fills the screen gets it, by its handle.
static RAMPS: Mutex<Vec<(usize, Ramp)>> = Mutex::new(Vec::new());
pub fn set_ramp(window: usize, ramp: Option<&Ramp>) {
    let mut all = RAMPS.lock().unwrap();
    all.retain(|(w, _)| *w != window);
    if let Some(ramp) = ramp.filter(|r| **r != usual_ramp()) {
        all.push((window, *ramp));
    }
}
fn ramp_of(window: usize) -> Option<RampForShader> {
    let all = RAMPS.lock().unwrap();
    all.iter().find(|(w, _)| *w == window).map(|(_, ramp)| for_shader(ramp))
}
pub fn for_shader([red, green, blue]: &Ramp) -> RampForShader {
    Box::new(std::array::from_fn(|i| [red[i], green[i], blue[i], 0]))
}

pub struct Screen {
    pub layer: Obj,
    pub window: usize,
}
pub struct Frame {
    pub picture: Obj,
    pub cursor: Option<crate::Cursor>,
    pub ramp: Option<RampForShader>,
}
/// Waits until the screen has given a picture back.
fn take(layer: &Obj) -> Option<Obj> {
    let _pool = Pool::new();
    let picture = Obj::retain(msg!(layer.0, "nextDrawable"; Id))?;
    if crate::hud::is_on() || crate::reports_times() {
        tell_when_shown(&picture);
    }
    Some(picture)
}
/// Lets the numbers know when a picture gets to the screen.
fn tell_when_shown(picture: &Obj) {
    /// A block of Objective-C that remembers nothing.
    #[repr(C)]
    struct Block {
        class: *const c_void,
        flags: i32,
        reserved: i32,
        function: extern "C" fn(*const Block, Id),
        description: *const [usize; 2],
    }
    extern "C" {
        static _NSConcreteStackBlock: c_void;
    }
    extern "C" fn shown(_: *const Block, picture: Id) {
        // It is 0 if the screen has left it out.
        let time = msg!(picture, "presentedTime"; f64);
        if time > 0.0 {
            crate::hud::shown();
        }
    }
    static DESCRIPTION: [usize; 2] = [0, size_of::<Block>()];
    let class = std::ptr::addr_of!(_NSConcreteStackBlock);
    let block = Block { class, flags: 0, reserved: 0, function: shown, description: &DESCRIPTION };
    msg!(picture.0, "addPresentedHandler:", &block => *const Block; ());
}
impl Screen {
    /// The next picture to draw.
    pub fn next(&self, width: u32, height: u32, interval: u32) -> Option<Frame> {
        let layer = self.layer.0;
        let size = metal::LayerSize { width: width as f64, height: height as f64 };
        if msg!(layer, "drawableSize"; metal::LayerSize) != size {
            msg!(layer, "setDrawableSize:", size => metal::LayerSize; ());
        }
        if msg!(layer, "displaySyncEnabled"; bool) != (interval != 0) {
            msg!(layer, "setDisplaySyncEnabled:", interval != 0 => bool; ());
        }
        let mut picture = None;
        crate::timed("waiting for the screen", || {
            (crate::HOST.get().unwrap().blocking)(&mut || picture = take(&self.layer))
        });
        // Read the position after the wait, before taking the device lock.
        let picture = picture?;
        let can_draw = interval == 0 && crate::hud::CAN_DRAW_POINTER.load(std::sync::atomic::Ordering::Relaxed);
        let cursor = (crate::HOST.get().unwrap().cursor)(self.window, layer as usize, can_draw);
        Some(Frame { picture, cursor, ramp: ramp_of(self.window) })
    }
}
