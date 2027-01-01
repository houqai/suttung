//! Sounds with a place, and the one who hears them.
use super::buffer::Buffer;
use super::mixer::{self, factor, with_mixer};
use super::{DSERR_CONTROLUNAVAIL, DSERR_INVALIDPARAM};
use gunnlod::com::{Hresult, This, S_OK};

type Vector = [f32; 3];
fn dot(a: Vector, b: Vector) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: Vector, b: Vector) -> Vector {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn minus(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scaled(a: Vector, by: f32) -> Vector {
    a.map(|v| v * by)
}
fn unit(a: Vector) -> Vector {
    let len = dot(a, a).sqrt();
    if len > 1e-6 { scaled(a, 1.0 / len) } else { [0.0; 3] }
}

/// DS3DLISTENER.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct ListenerValues {
    size: u32,
    position: Vector,
    velocity: Vector,
    front: Vector,
    top: Vector,
    distance_factor: f32,
    rolloff_factor: f32,
    doppler_factor: f32,
}
/// DS3DBUFFER.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SourceValues {
    size: u32,
    position: Vector,
    velocity: Vector,
    /// In degrees: in the inner cone it is loud, outside of the other one it has another volume.
    cone: [u32; 2],
    orientation: Vector,
    outside_volume: i32,
    nearest: f32,
    farthest: f32,
    mode: u32,
}
narrow::same!(ListenerValues, SourceValues);
const HEAD_RELATIVE: u32 = 1;
const DISABLED: u32 = 2;

/// The program can collect changes, which then all start to count at the same moment.
pub struct Listener {
    now: ListenerValues,
    next: ListenerValues,
}
impl Listener {
    pub const fn new() -> Listener {
        const START: ListenerValues = ListenerValues {
            size: size_of::<ListenerValues>() as u32,
            position: [0.0; 3],
            velocity: [0.0; 3],
            front: [0.0, 0.0, 1.0],
            top: [0.0, 1.0, 0.0],
            distance_factor: 1.0,
            rolloff_factor: 1.0,
            doppler_factor: 1.0,
        };
        Listener { now: START, next: START }
    }
}
#[derive(Clone)]
pub struct Source {
    now: SourceValues,
    next: SourceValues,
    is_silent_far_away: bool,
}
impl Source {
    pub fn new(is_silent_far_away: bool) -> Source {
        let start = SourceValues {
            size: size_of::<SourceValues>() as u32,
            position: [0.0; 3],
            velocity: [0.0; 3],
            cone: [360; 2],
            orientation: [0.0, 0.0, 1.0],
            outside_volume: 0,
            nearest: 1.0,
            farthest: 1e9,
            mode: 0,
        };
        Source { now: start, next: start, is_silent_far_away }
    }
    /// The loudness of both sides, and the change of the pitch.
    pub fn heard_by(&self, listener: &Listener) -> ([f32; 2], f32) {
        let (s, l) = (&self.now, &listener.now);
        if s.mode == DISABLED {
            return ([1.0; 2], 1.0);
        }
        // From the listener to the source.
        let way = if s.mode == HEAD_RELATIVE { s.position } else { minus(s.position, l.position) };
        let distance = dot(way, way).sqrt();
        if self.is_silent_far_away && distance > s.farthest {
            return ([0.0; 2], 1.0);
        }
        let within = distance.clamp(s.nearest, s.farthest.max(s.nearest));
        let mut loudness = s.nearest / (s.nearest + l.rolloff_factor * (within - s.nearest)).max(1e-6);
        let direction = unit(way);

        let angle = 2.0 * dot(unit(s.orientation), scaled(direction, -1.0)).clamp(-1.0, 1.0).acos().to_degrees();
        let [inner, outer] = s.cone.map(|a| a as f32);
        if angle > inner && inner < 360.0 {
            let part = if outer > inner { ((angle - inner) / (outer - inner)).min(1.0) } else { 1.0 };
            loudness *= factor((s.outside_volume as f32 * part) as i32);
        }

        let right = if s.mode == HEAD_RELATIVE { [1.0, 0.0, 0.0] } else { unit(cross(l.top, l.front)) };
        // The other ear still hears something.
        let side = 0.85 * dot(direction, right);
        let sides = [loudness * (1.0 - side).min(1.0), loudness * (1.0 + side).min(1.0)];

        const SPEED_OF_SOUND: f32 = 343.0;
        let meters = l.distance_factor * l.doppler_factor;
        let listener_speed = if s.mode == HEAD_RELATIVE { 0.0 } else { dot(l.velocity, direction) * meters };
        let source_speed = dot(s.velocity, direction) * meters;
        let pitch = (SPEED_OF_SOUND + listener_speed) / (SPEED_OF_SOUND + source_speed).max(1.0);
        (sides, pitch.clamp(0.25, 4.0))
    }
}

// --- Methods. Some have the same name and parameters for the listener and for sources. ---

const DEFERRED: u32 = 1;
fn listener(apply: u32, change: impl Fn(&mut ListenerValues)) -> Hresult {
    with_mixer(|m| {
        change(&mut m.listener.next);
        if apply & DEFERRED == 0 {
            change(&mut m.listener.now);
        }
    });
    S_OK
}
fn source(this: This<Buffer>, apply: u32, change: impl Fn(&mut SourceValues)) -> Hresult {
    let done = mixer::with(this.voice, |v| {
        let source = v.source.as_mut()?;
        change(&mut source.next);
        if apply & DEFERRED == 0 {
            change(&mut source.now);
        }
        Some(())
    });
    if done.flatten().is_some() { S_OK } else { DSERR_CONTROLUNAVAIL }
}
unsafe fn give<T>(out: *mut T, value: T) -> Hresult {
    if out.is_null() {
        return DSERR_INVALIDPARAM;
    }
    out.write(value);
    S_OK
}
unsafe fn from_listener<T>(out: *mut T, read: impl Fn(&ListenerValues) -> T) -> Hresult {
    give(out, with_mixer(|m| read(&m.listener.next)))
}
unsafe fn from_source<T>(this: This<Buffer>, out: *mut T, read: impl Fn(&SourceValues) -> T) -> Hresult {
    match mixer::with(this.voice, |v| v.source.as_ref().map(|s| read(&s.next))).flatten() {
        Some(value) => give(out, value),
        None => DSERR_CONTROLUNAVAIL,
    }
}

pub unsafe extern "win64" fn GetPosition(this: This<Buffer>, out: *mut Vector) -> Hresult {
    if this.is_primary() { from_listener(out, |l| l.position) } else { from_source(this, out, |s| s.position) }
}
pub unsafe extern "win64" fn GetVelocity(this: This<Buffer>, out: *mut Vector) -> Hresult {
    if this.is_primary() { from_listener(out, |l| l.velocity) } else { from_source(this, out, |s| s.velocity) }
}
pub unsafe extern "win64" fn SetPosition(this: This<Buffer>, x: f32, y: f32, z: f32, apply: u32) -> Hresult {
    if this.is_primary() {
        return listener(apply, |l| l.position = [x, y, z]);
    }
    source(this, apply, |s| s.position = [x, y, z])
}
pub unsafe extern "win64" fn SetVelocity(this: This<Buffer>, x: f32, y: f32, z: f32, apply: u32) -> Hresult {
    if this.is_primary() {
        return listener(apply, |l| l.velocity = [x, y, z]);
    }
    source(this, apply, |s| s.velocity = [x, y, z])
}

pub unsafe extern "win64" fn GetListener(_this: This<Buffer>, out: *mut ListenerValues) -> Hresult {
    from_listener(out, |l| *l)
}
pub unsafe extern "win64" fn GetDistanceFactor(_this: This<Buffer>, out: *mut f32) -> Hresult {
    from_listener(out, |l| l.distance_factor)
}
pub unsafe extern "win64" fn GetDopplerFactor(_this: This<Buffer>, out: *mut f32) -> Hresult {
    from_listener(out, |l| l.doppler_factor)
}
pub unsafe extern "win64" fn GetRolloffFactor(_this: This<Buffer>, out: *mut f32) -> Hresult {
    from_listener(out, |l| l.rolloff_factor)
}
pub unsafe extern "win64" fn GetOrientation(_this: This<Buffer>, front: *mut Vector, top: *mut Vector) -> Hresult {
    from_listener(front, |l| l.front) | from_listener(top, |l| l.top)
}
pub unsafe extern "win64" fn SetListener(_this: This<Buffer>, values: *const ListenerValues, apply: u32) -> Hresult {
    if values.is_null() || (*values).size != size_of::<ListenerValues>() as u32 {
        return DSERR_INVALIDPARAM;
    }
    listener(apply, |l| *l = *values)
}
pub unsafe extern "win64" fn SetDistanceFactor(_this: This<Buffer>, factor: f32, apply: u32) -> Hresult {
    listener(apply, |l| l.distance_factor = factor)
}
pub unsafe extern "win64" fn SetDopplerFactor(_this: This<Buffer>, factor: f32, apply: u32) -> Hresult {
    listener(apply, |l| l.doppler_factor = factor)
}
pub unsafe extern "win64" fn SetRolloffFactor(_this: This<Buffer>, factor: f32, apply: u32) -> Hresult {
    listener(apply, |l| l.rolloff_factor = factor)
}
pub unsafe extern "win64" fn SetOrientation(
    _this: This<Buffer>, front_x: f32, front_y: f32, front_z: f32, top_x: f32, top_y: f32, top_z: f32, apply: u32,
) -> Hresult {
    listener(apply, |l| (l.front, l.top) = ([front_x, front_y, front_z], [top_x, top_y, top_z]))
}
/// Also counts for all sources.
pub unsafe extern "win64" fn CommitDeferredSettings(_this: This<Buffer>) -> Hresult {
    with_mixer(|m| {
        m.listener.now = m.listener.next;
        for source in m.sources() {
            source.now = source.next;
        }
    });
    S_OK
}

pub unsafe extern "win64" fn GetSource(this: This<Buffer>, out: *mut SourceValues) -> Hresult {
    from_source(this, out, |s| *s)
}
pub unsafe extern "win64" fn GetConeAngles(this: This<Buffer>, inner: *mut u32, outer: *mut u32) -> Hresult {
    from_source(this, inner, |s| s.cone[0]) | from_source(this, outer, |s| s.cone[1])
}
pub unsafe extern "win64" fn GetConeOrientation(this: This<Buffer>, out: *mut Vector) -> Hresult {
    from_source(this, out, |s| s.orientation)
}
pub unsafe extern "win64" fn GetConeOutsideVolume(this: This<Buffer>, out: *mut i32) -> Hresult {
    from_source(this, out, |s| s.outside_volume)
}
pub unsafe extern "win64" fn GetMaxDistance(this: This<Buffer>, out: *mut f32) -> Hresult {
    from_source(this, out, |s| s.farthest)
}
pub unsafe extern "win64" fn GetMinDistance(this: This<Buffer>, out: *mut f32) -> Hresult {
    from_source(this, out, |s| s.nearest)
}
pub unsafe extern "win64" fn GetMode(this: This<Buffer>, out: *mut u32) -> Hresult {
    from_source(this, out, |s| s.mode)
}
pub unsafe extern "win64" fn SetSource(this: This<Buffer>, values: *const SourceValues, apply: u32) -> Hresult {
    if values.is_null() || (*values).size != size_of::<SourceValues>() as u32 {
        return DSERR_INVALIDPARAM;
    }
    source(this, apply, |s| *s = *values)
}
pub unsafe extern "win64" fn SetConeAngles(this: This<Buffer>, inner: u32, outer: u32, apply: u32) -> Hresult {
    source(this, apply, |s| s.cone = [inner, outer])
}
pub unsafe extern "win64" fn SetConeOrientation(this: This<Buffer>, x: f32, y: f32, z: f32, apply: u32) -> Hresult {
    source(this, apply, |s| s.orientation = [x, y, z])
}
pub unsafe extern "win64" fn SetConeOutsideVolume(this: This<Buffer>, volume: i32, apply: u32) -> Hresult {
    source(this, apply, |s| s.outside_volume = volume)
}
pub unsafe extern "win64" fn SetMaxDistance(this: This<Buffer>, distance: f32, apply: u32) -> Hresult {
    source(this, apply, |s| s.farthest = distance)
}
pub unsafe extern "win64" fn SetMinDistance(this: This<Buffer>, distance: f32, apply: u32) -> Hresult {
    source(this, apply, |s| s.nearest = distance)
}
pub unsafe extern "win64" fn SetMode(this: This<Buffer>, mode: u32, apply: u32) -> Hresult {
    if mode > DISABLED {
        return DSERR_INVALIDPARAM;
    }
    source(this, apply, |s| s.mode = mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_side_and_speed() {
        let listener = Listener::new();
        let mut source = Source::new(true);
        assert_eq!(source.heard_by(&listener), ([1.0; 2], 1.0));
        source.now.position = [4.0, 0.0, 0.0];
        let (sides, _) = source.heard_by(&listener);
        assert!((sides[1] - 0.25).abs() < 1e-5 && sides[0] < 0.1, "{sides:?}");
        source.now.velocity = [-34.3, 0.0, 0.0];
        assert!((source.heard_by(&listener).1 - 1.0 / 0.9).abs() < 1e-4);
        source.now.farthest = 3.0;
        assert_eq!(source.heard_by(&listener).0, [0.0; 2]);
        source.now.mode = DISABLED;
        assert_eq!(source.heard_by(&listener).0, [1.0; 2]);
    }
}
