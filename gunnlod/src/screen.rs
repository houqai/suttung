//! Where frames go: the layer of a window, which has a few pictures that the screen takes in turn.
//!
//! macOS may give them back at the rate of the screen only, for example while the cursor moves. With an interval
//! in `Present`, the program waits for that. Without one it must go on at its own speed, so a thread of ours
//! waits instead: a frame is shown if a picture is there, and otherwise a later frame is, as on Windows.
use crate::metal::{self, Id, Obj, Pool};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Next {
    /// The thread shall get one.
    is_wanted: bool,
    ready: Option<Obj>,
    has_thread: bool,
    /// When a frame was shown.
    last: Option<Instant>,
    is_closed: bool,
}
pub struct Screen {
    pub layer: Obj,
    next: Arc<(Mutex<Next>, Condvar)>,
}
impl Drop for Screen {
    fn drop(&mut self) {
        self.next.0.lock().unwrap().is_closed = true;
        self.next.1.notify_all();
    }
}
/// Waits until the screen has given a picture back.
fn take(layer: &Obj) -> Option<Obj> {
    let _pool = Pool::new();
    Obj::retain(msg!(layer.0, "nextDrawable"; Id))
}
fn take_for_program(layer: &Obj, next: &(Mutex<Next>, Condvar)) {
    loop {
        let mut state = next.1.wait_while(next.0.lock().unwrap(), |n| !n.is_wanted && !n.is_closed).unwrap();
        if state.is_closed {
            return;
        }
        drop(state);
        let picture = take(layer);
        state = next.0.lock().unwrap();
        state.is_wanted = false;
        state.ready = picture;
        next.1.notify_all();
    }
}
impl Screen {
    pub fn new(layer: Obj) -> Screen {
        Screen { layer, next: Arc::default() }
    }
    /// The next picture to draw, or None if this frame is not shown.
    pub fn next(&self, width: u32, height: u32, interval: u32) -> Option<Obj> {
        let layer = self.layer.0;
        let size = metal::LayerSize { width: width as f64, height: height as f64 };
        if msg!(layer, "drawableSize"; metal::LayerSize) != size {
            msg!(layer, "setDrawableSize:", size => metal::LayerSize; ());
        }
        if msg!(layer, "displaySyncEnabled"; bool) != (interval != 0) {
            msg!(layer, "setDisplaySyncEnabled:", interval != 0 => bool; ());
        }
        if interval == 0 {
            // Programs that seldom draw may not have a later frame.
            const SELDOM: Duration = Duration::from_millis(40);
            let mut state = self.next.0.lock().unwrap();
            let mut ready = state.ready.take();
            if ready.is_none() && state.last.is_none_or(|t| t.elapsed() > SELDOM) {
                drop(state);
                ready = self.wait();
                state = self.next.0.lock().unwrap();
            }
            if ready.is_some() {
                state.last = Some(Instant::now());
            }
            if !state.is_wanted {
                state.is_wanted = true;
                if !std::mem::replace(&mut state.has_thread, true) {
                    let (layer, next) = (self.layer.clone(), self.next.clone());
                    std::thread::spawn(move || take_for_program(&layer, &next));
                }
                self.next.1.notify_all();
            }
            return ready;
        }
        self.wait()
    }
    fn wait(&self) -> Option<Obj> {
        // The thread may still have one from before.
        const LONGEST: Duration = Duration::from_secs(1);
        let mut picture = None;
        crate::timed("waiting for the screen", || {
            (crate::HOST.get().unwrap().blocking)(&mut || {
                let state = self.next.0.lock().unwrap();
                let ready = self.next.1.wait_timeout_while(state, LONGEST, |n| n.is_wanted).unwrap().0.ready.take();
                picture = ready.or_else(|| take(&self.layer));
            })
        });
        picture
    }
}
