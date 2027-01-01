//! Brings the primary surface to the window of the program.
//!
//! `Flip` shows a frame at once. Programs can also write to the primary surface whenever they like, and change its
//! palette. So a thread looks up to 60 times in a second whether there is something new.
use super::pixels::{self, Layer, Picture};
use super::small::{client_area, usual};
use super::surface::{Newest, Surface};
use crate::com::*;
use crate::context::Region;
use crate::d3d9::blit;
use crate::d3d9::formats::X8R8G8B8;
use crate::d3d9::resource::{kind, lock, usage, Texture, TextureDesc, DEFAULT};
use crate::dxgi::{self, Chain};
use crate::metal::Pool;
use crate::HOST;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Stage {
    primary: Mutex<Option<Ref<Surface>>>,
    /// The program has written to the primary surface since it was shown.
    is_dirty: AtomicBool,
    /// The version of the palette that was shown.
    palette: AtomicU32,
    /// From the one at the back to the one in front.
    overlays: Mutex<Vec<Overlay>>,
    shown: Mutex<Shown>,
}
/// A surface that lies over the primary one and never changes it.
#[derive(Clone)]
pub struct Overlay {
    pub surface: Ref<Surface>,
    pub layer: Layer,
    pub is_visible: bool,
}
/// Where `UpdateOverlayZOrder` puts an overlay.
pub enum Order {
    Front,
    Back,
    Forward,
    Backward,
    Above(Ref<Surface>),
    Below(Ref<Surface>),
}
#[derive(Default)]
struct Shown {
    /// The window, and the connection to it.
    chain: Option<(usize, Ref<Chain>)>,
    /// What is shown if it is not a texture already.
    picture: Option<Ref<Texture>>,
    last: Option<Instant>,
}
/// The time between two pictures of the screen.
fn interval() -> Duration {
    let (_, _, rate) = (HOST.get().unwrap().screen)();
    Duration::from_secs(1) / rate.clamp(30, 240)
}
/// Waits for the moment when the screen begins its next picture.
pub fn wait_for_screen() {
    static START: OnceLock<Instant> = OnceLock::new();
    let (each, passed) = (interval().as_nanos(), START.get_or_init(Instant::now).elapsed().as_nanos());
    std::thread::sleep(Duration::from_nanos((each - passed % each) as u64));
}
impl Stage {
    pub fn primary(&self) -> Option<Ref<Surface>> {
        self.primary.lock().unwrap().clone()
    }
    pub fn set_primary(self: &Arc<Stage>, surface: Ref<Surface>) {
        *self.primary.lock().unwrap() = Some(surface);
        let stage = self.clone();
        std::thread::spawn(move || {
            let surface = stage.primary();
            while stage.primary() == surface && surface.is_some() {
                std::thread::sleep(Duration::from_millis(16));
                stage.look();
            }
        });
    }
    pub fn remove_primary(&self) {
        let old = self.primary.lock().unwrap().take();
        drop(old);
    }

    // --- Overlays ---

    pub fn overlays(&self) -> Vec<Overlay> {
        self.overlays.lock().unwrap().clone()
    }
    pub fn overlay(&self, surface: &Ref<Surface>) -> Option<Overlay> {
        self.overlays.lock().unwrap().iter().find(|o| o.surface == *surface).cloned()
    }
    /// A new one lies in front of all others.
    pub fn set_overlay(&self, new: Overlay) {
        let old = {
            let mut all = self.overlays.lock().unwrap();
            match all.iter_mut().find(|o| o.surface == new.surface) {
                Some(place) => Some(std::mem::replace(place, new)),
                None => {
                    all.push(new);
                    None
                }
            }
        };
        drop(old);
        self.overlay_changed();
    }
    pub fn remove_overlay(&self, surface: &Ref<Surface>) {
        // Letting go of a surface may end up here again, so that must happen without the lock.
        let old: Vec<Overlay> = self.overlays.lock().unwrap().extract_if(.., |o| o.surface == *surface).collect();
        if !old.is_empty() {
            self.overlay_changed();
        }
    }
    /// Returns false if one of the surfaces is no overlay that the program has shown.
    pub fn order_overlay(&self, surface: &Ref<Surface>, order: Order) -> bool {
        let is_done = {
            let mut all = self.overlays.lock().unwrap();
            let Some(from) = all.iter().position(|o| o.surface == *surface) else { return false };
            let overlay = all.remove(from);
            let place = |other: &Ref<Surface>| all.iter().position(|o| o.surface == *other);
            let to = match &order {
                Order::Front => Some(all.len()),
                Order::Back => Some(0),
                Order::Forward => Some((from + 1).min(all.len())),
                Order::Backward => Some(from.saturating_sub(1)),
                Order::Above(other) => place(other).map(|i| i + 1),
                Order::Below(other) => place(other),
            };
            all.insert(to.unwrap_or(from), overlay);
            to.is_some()
        };
        self.overlay_changed();
        is_done
    }
    /// The thread shows it with the next picture of the screen.
    pub fn overlay_changed(&self) {
        self.is_dirty.store(true, SeqCst);
    }
    fn look(&self) {
        let Some(primary) = self.primary() else { return };
        let palette = primary.palette().map_or(0, |p| p.version());
        if self.is_dirty.load(SeqCst) || self.palette.load(SeqCst) != palette {
            self.show(0);
        }
    }
    /// The program has changed a part of the primary surface.
    pub fn changed(&self, part: [i32; 4]) {
        self.is_dirty.store(true, SeqCst);
        let Some(primary) = self.primary() else { return };
        // A copy that fills all of the window is a frame. Others follow together.
        let is_frame = pixels::cut(part, primary.shown_area()) == primary.shown_area();
        let is_early = self.shown.lock().unwrap().last.is_some_and(|last| last.elapsed() < interval() * 9 / 10);
        if is_frame && !is_early {
            self.show(0);
        }
    }
    /// Shows the primary surface, and waits for so many pictures of the screen.
    pub fn show(&self, wait: u32) {
        let Some(primary) = self.primary() else { return };
        let mut shown = self.shown.lock().unwrap();
        self.is_dirty.store(false, SeqCst);
        self.palette.store(primary.palette().map_or(0, |p| p.version()), SeqCst);
        shown.last = Some(Instant::now());
        let window = primary.window();
        if window != 0 {
            let _pool = Pool::new();
            let _qos = crate::host_qos();
            self.give(&primary, window, &mut shown, wait);
        }
        drop(shown);
        // Without a window on the screen, nothing else holds the program back.
        if wait > 0 && (window == 0 || (HOST.get().unwrap().hidden)()) {
            wait_for_screen();
        }
    }
    fn give(&self, primary: &Ref<Surface>, window: usize, shown: &mut Shown, wait: u32) -> Option<()> {
        let device = primary.owner.engine()?;
        let whole = [0, 0, primary.width as i32, primary.height as i32];
        let area = pixels::cut(primary.shown_area(), whole);
        if pixels::is_empty(area) {
            return None;
        }
        let (width, height) = ((area[2] - area[0]) as u32, (area[3] - area[1]) as u32);
        if shown.chain.as_ref().is_none_or(|(w, _)| *w != window) {
            shown.chain = None;
            shown.chain = Some((window, dxgi::new_plain_chain(&device.eleven, window).ok()?));
        }
        let chain = shown.chain.as_ref()?.1.clone();
        let overlays: Vec<Overlay> = self.overlays().into_iter().filter(|o| o.is_visible).collect();
        // Overlays are put together in memory, where their keys can be compared with the pixels below.
        let is_texture = primary.newest() == Newest::Texture && overlays.is_empty();
        if is_texture && area == whole {
            chain.show(&primary.for_drawing()?.texture.ready(None)?, wait);
            return Some(());
        }
        if shown.picture.as_ref().is_none_or(|p| p.size(0)[..2] != [width, height]) {
            let desc = TextureDesc {
                kind: kind::SURFACE, width, height, depth: 1, levels: 1, usage: usage::RENDER_TARGET, format: X8R8G8B8,
                pool: DEFAULT, samples: 1,
            };
            shown.picture = Some(Texture::new(&device, desc).ok()?);
        }
        let picture = shown.picture.as_ref()?;
        if is_texture {
            let from = primary.for_drawing()?;
            let [left, top, right, bottom] = area.map(|n| n as u32);
            let part = Region { left, top, front: 0, right, bottom, back: 1 };
            blit::stretch(&device, &from.texture, from.sub, Some(part), picture, 0, None, false);
        } else {
            let palette = primary.palette().map_or_else(usual, |p| p.entries());
            let from: Picture = primary.in_memory(true);
            let to = picture.lock(0, None, lock::DISCARD).ok()?;
            for y in 0..height as usize {
                unsafe {
                    let row = std::slice::from_raw_parts_mut((to.at + y * to.row as usize) as *mut u32, width as usize);
                    from.colors(area[0] as usize, area[1] as usize + y, &palette, row);
                }
            }
            let shown = Picture { at: to.at, row: to.row as usize, width, height, format: X8R8G8B8 };
            for Overlay { surface, layer, .. } in &overlays {
                unsafe { pixels::draw_over(&surface.in_memory(true), &surface.colors(), layer, &from, area, &shown) };
            }
            picture.unlock(0);
        }
        chain.show(&picture.ready(None)?, wait);
        Some(())
    }
}
impl Surface {
    /// The window that shows the primary surface.
    fn window(&self) -> usize {
        match self.clipper().map_or(0, |c| c.window()) {
            0 => self.owner.window(),
            window => window,
        }
    }
    /// The part of the primary surface that can be seen. It stands for the whole screen.
    fn shown_area(&self) -> [i32; 4] {
        if self.owner.is_fullscreen() {
            [0, 0, self.width as i32, self.height as i32]
        } else {
            client_area(self.window())
        }
    }
}
