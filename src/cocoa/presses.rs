//! Lets a short press of a key or a button last at least as long as a frame.
//!
//! Many games look once per frame which keys and buttons are held. A tap on a trackpad only takes a
//! few milliseconds, so if frames take longer, the game would often miss it. Then the release is
//! reported a little later than it happens.
use crate::user32::input::{Button, Event};
use crate::user32::Hwnd;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum What {
    Key(u8),
    Button(Button),
}
struct Press {
    what: What,
    since: Instant,
    /// The release that is not reported yet.
    release: Option<(Hwnd, Event)>,
}
pub struct Presses {
    all: Vec<Press>,
    /// Where the mouse was last.
    at: Option<(i32, i32)>,
}
/// When to ask for a release with `due`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Later {
    pub wait: Duration,
    what: What,
    since: Instant,
}

impl Presses {
    pub const fn new() -> Presses {
        Presses { all: Vec::new(), at: None }
    }
    /// Takes what macOS reports. Returns what the program gets now.
    pub fn take(&mut self, hwnd: Hwnd, event: Event, now: Instant, least: Duration) -> (Vec<(Hwnd, Event)>, Option<Later>) {
        if let Event::Move { x, y, .. } | Event::Button { x, y, .. } | Event::Wheel { x, y, .. } = event {
            self.at = Some((x, y));
        }
        let mut out = Vec::new();
        let (what, down) = match &event {
            Event::Key { repeated: true, .. } => return (vec![(hwnd, event)], None),
            Event::Key { key, down, .. } => (What::Key(key.code), *down),
            Event::Button { button, down, .. } => (What::Button(*button), *down),
            Event::Active(false) | Event::Close => {
                // Nothing may be left over for a window that is no longer in front.
                let releases: Vec<_> = self.all.drain(..).filter_map(|p| p.release).collect();
                out.extend(releases.into_iter().map(|r| self.with_place(r)));
                out.push((hwnd, event));
                return (out, None);
            }
            _ => return (vec![(hwnd, event)], None),
        };
        let old = self.all.iter().position(|p| p.what == what).map(|i| self.all.swap_remove(i));
        if down {
            // Pressed again before the release was reported.
            out.extend(old.and_then(|p| p.release).map(|r| self.with_place(r)));
            self.all.push(Press { what, since: now, release: None });
        } else if let Some(press) = old.filter(|p| now - p.since < least) {
            let later = Later { wait: least - (now - press.since), what, since: press.since };
            self.all.push(Press { release: Some((hwnd, event)), ..press });
            return (out, Some(later));
        }
        out.push((hwnd, event));
        (out, None)
    }
    /// The release that has waited, unless it was reported in the meantime.
    pub fn due(&mut self, later: Later) -> Option<(Hwnd, Event)> {
        let is_it = |p: &Press| p.what == later.what && p.since == later.since && p.release.is_some();
        let i = self.all.iter().position(is_it)?;
        let release = self.all.swap_remove(i).release?;
        Some(self.with_place(release))
    }
    /// The mouse may have moved while the release waited. It must not jump back.
    fn with_place(&self, (hwnd, mut event): (Hwnd, Event)) -> (Hwnd, Event) {
        if let (Event::Button { x, y, .. }, Some(at)) = (&mut event, self.at) {
            (*x, *y) = at;
        }
        (hwnd, event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(70);

    fn click(down: bool) -> Event {
        Event::Button { x: 1, y: 2, button: Button::Left, down }
    }
    fn is_down(event: &Event) -> Option<bool> {
        if let Event::Button { down, .. } = event { Some(*down) } else { None }
    }
    #[test]
    fn short_presses_last_for_a_frame() {
        let mut presses = Presses::new();
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        assert_eq!(presses.take(7, click(true), start, FRAME).0.len(), 1);
        let (now, later) = presses.take(7, click(false), after(10), FRAME);
        assert!(now.is_empty());
        assert_eq!(later.unwrap().wait, Duration::from_millis(60));
        // The mouse moves on.
        let movement = Event::Move { x: 5, y: 6, dx: 4.0, dy: 4.0, injected: false };
        assert_eq!(presses.take(7, movement, after(20), FRAME).0.len(), 1);
        let (hwnd, event) = presses.due(later.unwrap()).unwrap();
        assert!(hwnd == 7 && matches!(event, Event::Button { x: 5, y: 6, down: false, .. }));
        assert!(presses.due(later.unwrap()).is_none());
    }
    #[test]
    fn long_and_double_presses() {
        let mut presses = Presses::new();
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        presses.take(7, click(true), start, FRAME);
        let (now, later) = presses.take(7, click(false), after(80), FRAME);
        assert!(now.len() == 1 && later.is_none());

        // The second press brings the first release along.
        presses.take(7, click(true), after(100), FRAME);
        let later = presses.take(7, click(false), after(110), FRAME).1.unwrap();
        let now = presses.take(7, click(true), after(120), FRAME).0;
        assert_eq!(now.iter().map(|(_, e)| is_down(e)).collect::<Vec<_>>(), [Some(false), Some(true)]);
        assert!(presses.due(later).is_none());

        // So does another program that comes to the front.
        assert!(presses.take(7, click(false), after(130), FRAME).1.is_some());
        let now = presses.take(7, Event::Active(false), after(140), FRAME).0;
        assert!(is_down(&now[0].1) == Some(false) && matches!(now[1].1, Event::Active(false)));
    }
}
