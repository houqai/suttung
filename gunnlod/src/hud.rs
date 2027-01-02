//! Numbers about the running program in a corner of its picture: how fast frames come, and what
//! they cost. Frames are always counted, so that the numbers are there as soon as it is shown.
//!
//! FPS and the graph measure the game at Present. Metal reports separately which pictures it showed.
use crate::metal::{self, Id, Obj};
use crate::once;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

static IS_ON: LazyLock<AtomicBool> = LazyLock::new(|| AtomicBool::new(std::env::var_os("GUNNLOD_HUD").is_some()));
static DRAWS: AtomicU64 = AtomicU64::new(0);
static PASSES: AtomicU64 = AtomicU64::new(0);
static COMMANDS: AtomicU64 = AtomicU64::new(0);
/// Nanoseconds that threads have waited for the graphics card.
static WAITED: AtomicU64 = AtomicU64::new(0);
/// The sizes of the pictures that are drawn to, and how many draw commands each got.
static SIZES: Mutex<Vec<((u32, u32), u64)>> = Mutex::new(Vec::new());
/// The size of the last pass, and the number of draw commands before it.
static PASS: Mutex<(Option<(u32, u32)>, u64)> = Mutex::new((None, 0));
static STATE: Mutex<State> = Mutex::new(State::new());

/// How many frames the slowest ones are looked for in: about a minute.
const KEPT: usize = 4000;
/// Longer pauses are loading, or a window that nobody sees.
const PAUSE: Duration = Duration::from_secs(1);
/// How often the text changes.
const PERIOD: Duration = Duration::from_millis(500);
/// The frames in the diagram.
const BARS: usize = 90;

type Color = [f32; 4];
const WHITE: Color = [1.0, 1.0, 1.0, 1.0];
const GREEN: Color = [0.3, 0.8, 0.32, 1.0];
const BLUE: Color = [0.1, 0.55, 1.0, 1.0];
const ORANGE: Color = [1.0, 0.62, 0.1, 1.0];
const RED: Color = [1.0, 0.35, 0.3, 1.0];
const GRID: Color = [1.0, 1.0, 1.0, 0.3];
const BACKGROUND: Color = [0.07, 0.08, 0.075, 0.85];

struct State {
    /// When the program drew a frame, and how many milliseconds it took.
    last: Option<Instant>,
    drawn: f32,
    /// Milliseconds between calls to Present, including any waits for a drawable or the GPU.
    times: VecDeque<f32>,
    /// Commands that the graphics card may still be working on.
    watched: VecDeque<Obj>,
    /// When it worked, in seconds.
    busy: Vec<(f64, f64)>,
    busy_until: f64,
    period: Option<Period>,
    numbers: Numbers,
    pipeline: Vec<(usize, u32, Option<Obj>)>,
    letters: Option<Letters>,
}
/// What the counters were when the text changed last.
struct Period {
    start: Instant,
    frames: u32,
    shown: u32,
    draws: u64,
    cpu: f64,
}
/// What is shown. Nothing is there before the first period is over, or if the system does not tell.
struct Numbers {
    fps: Option<f32>,
    /// Frames per second for the slowest 1% of the frames.
    low: Option<f32>,
    /// How busy both are, from 0 to 1.
    graphics: Option<f32>,
    processor: Option<f32>,
    /// Degrees Celsius of the processor and of the graphics card.
    heat: (Option<f32>, Option<f32>),
    memory: u64,
}

pub fn is_on() -> bool {
    IS_ON.load(Relaxed)
}
/// Shows it or takes it away. Returns whether it is there now.
pub fn toggle_hud() -> bool {
    !IS_ON.fetch_xor(true, Relaxed)
}
pub fn count_draw() {
    DRAWS.fetch_add(1, Relaxed);
}
pub fn draws() -> u32 {
    DRAWS.load(Relaxed) as u32
}
/// With the size of what it draws to, except for shadows and the like.
pub fn count_pass(size: Option<(u32, u32)>) {
    PASSES.fetch_add(1, Relaxed);
    if !is_on() && !crate::reports_times() {
        return;
    }
    let draws = DRAWS.load(Relaxed);
    let (last, before) = std::mem::replace(&mut *PASS.lock().unwrap(), (size, draws));
    let Some(last) = last else { return };
    let mut sizes = SIZES.lock().unwrap();
    match sizes.iter_mut().find(|(s, _)| *s == last) {
        Some((_, count)) => *count += draws.saturating_sub(before),
        None => sizes.push((last, draws.saturating_sub(before))),
    }
}
/// The size that most is drawn in. Programs may stretch that to the size of the window.
fn scene() -> Option<(u32, u32)> {
    std::mem::take(&mut *SIZES.lock().unwrap()).into_iter().max_by_key(|(_, count)| *count).map(|(size, _)| size)
}
/// Metal can combine several frames into a single update. This must not change the game's frame times.
pub fn shown() {
    if let Some(period) = &mut state().period {
        period.shown += 1;
    }
}
pub fn count_wait(time: Duration) {
    WAITED.fetch_add(time.as_nanos() as u64, Relaxed);
}
/// For commands that are about to be sent off, to learn how long they take.
pub fn watch(commands: Id) {
    const MOST: usize = 256;
    COMMANDS.fetch_add(1, Relaxed);
    if is_on() || crate::reports_times() {
        let mut state = state();
        if state.watched.len() < MOST {
            state.watched.extend(Obj::retain(commands));
        }
    }
}
fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}
/// Called for each frame.
pub fn frame() {
    let mut state = state();
    let now = Instant::now();
    if let Some(time) = state.last.replace(now).map(|last| now - last).filter(|t| *t < PAUSE) {
        state.drawn = time.as_secs_f32() * 1000.0;
        state.note(time.as_secs_f32() * 1000.0);
    }
    if let Some(period) = &mut state.period {
        period.frames += 1;
    }
    if crate::reports_times() && !is_on() {
        state.report();
    } else if !is_on() {
        state.watched.clear();
        state.period = None;
    }
}
/// How long the program took for the last frame, or nothing if no frames come.
pub fn frame_time() -> Duration {
    let state = state();
    let comes = state.last.is_some_and(|last| last.elapsed() < PAUSE);
    if comes { Duration::from_secs_f32(state.drawn / 1000.0) } else { Duration::ZERO }
}
/// The time until now does not belong to a frame.
pub fn skip_time() {
    state().last = Some(Instant::now());
}

/// Frames per second for the slowest frames: one of `part`. They are taken together, so that one
/// long frame counts more than a few that are slightly late.
fn low(sorted: &[f32], part: usize) -> Option<f32> {
    let count = sorted.len() / part;
    let slowest = &sorted[sorted.len() - count..];
    (count > 0).then(|| 1000.0 * count as f32 / slowest.iter().sum::<f32>())
}
/// The seconds that intervals cover, without counting any time twice.
fn covered(intervals: &mut Vec<(f64, f64)>, until: &mut f64) -> f64 {
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut sum = 0.0;
    for (start, end) in intervals.drain(..) {
        sum += (end - start.max(*until)).max(0.0);
        *until = until.max(end);
    }
    sum
}

impl Numbers {
    const NONE: Numbers = Numbers { fps: None, low: None, graphics: None, processor: None, heat: (None, None), memory: 0 };
}
impl State {
    const fn new() -> State {
        State {
            last: None, drawn: 0.0, times: VecDeque::new(), watched: VecDeque::new(), busy: Vec::new(), busy_until: 0.0,
            period: None, numbers: Numbers::NONE, pipeline: Vec::new(), letters: None,
        }
    }
    fn note(&mut self, ms: f32) {
        if self.times.len() == KEPT {
            self.times.pop_front();
        }
        self.times.push_back(ms);
    }
    fn look_at_commands(&mut self) {
        const COMPLETED: usize = 4;
        let busy = &mut self.busy;
        self.watched.retain(|c| {
            let status = msg!(c.0, "status"; usize);
            if status == COMPLETED {
                busy.push((msg!(c.0, "GPUStartTime"; f64), msg!(c.0, "GPUEndTime"; f64)));
            }
            status < COMPLETED
        });
    }
    /// Writes the text anew if it is time for that.
    fn update(&mut self, now: Instant) {
        self.look_at_commands();
        if self.period.as_ref().is_some_and(|p| now - p.start < PERIOD) {
            return;
        }
        let next = Period { start: now, frames: 0, shown: 0, draws: DRAWS.load(Relaxed), cpu: processor_seconds() };
        let gpu = covered(&mut self.busy, &mut self.busy_until);
        let last = self.period.replace(next);

        let mut sorted: Vec<f32> = self.times.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);
        crate::heat::start();
        self.numbers = Numbers { low: low(&sorted, 100), heat: crate::heat::degrees(), memory: memory(), ..Numbers::NONE };
        // The first text has no period yet.
        if let Some(p) = last.filter(|p| p.frames > 0) {
            let seconds = (now - p.start).as_secs_f64();
            let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
            self.numbers.fps = Some((f64::from(p.frames) / seconds) as f32);
            self.numbers.graphics = Some((gpu / seconds).min(1.0) as f32);
            self.numbers.processor = Some(((processor_seconds() - p.cpu) / seconds / cores).clamp(0.0, 1.0) as f32);
        }
    }

    /// For looking into problems: prints once a second what frames cost.
    fn report(&mut self) {
        self.look_at_commands();
        let now = Instant::now();
        if self.period.as_ref().is_some_and(|p| now - p.start < Duration::from_secs(1)) {
            return;
        }
        let next = Period { start: now, frames: 0, shown: 0, draws: DRAWS.load(Relaxed), cpu: processor_seconds() };
        let gpu = covered(&mut self.busy, &mut self.busy_until);
        let (passes, commands) = (PASSES.swap(0, Relaxed), COMMANDS.swap(0, Relaxed));
        let waited = WAITED.swap(0, Relaxed);
        let Some(last) = self.period.replace(next).filter(|p| p.frames > 0) else { return };
        let (seconds, frames) = ((now - last.start).as_secs_f64(), f64::from(last.frames));
        eprintln!(
            "gunnlod: {:.1} fps, {:.1} on the screen, drawn in {:?}; each frame: {:.1} ms, GPU {:.1} ms, waiting {:.1} ms, CPU {:.1} ms, {:.0} draws, {:.1} passes, {:.1} command buffers",
            frames / seconds,
            f64::from(last.shown) / seconds,
            scene().unwrap_or_default(),
            seconds * 1000.0 / frames,
            gpu * 1000.0 / frames,
            waited as f64 / 1e6 / frames,
            (processor_seconds() - last.cpu) * 1000.0 / frames,
            (DRAWS.load(Relaxed) - last.draws) as f64 / frames,
            passes as f64 / frames,
            commands as f64 / frames,
        );
    }

    /// Everything as rectangles: names on the left, values on the right, and a graph below, like the overlay of Metal.
    fn quads(&self, letters: &Letters) -> Vec<Quad> {
        const COLUMNS: usize = 19;
        const PARTS: usize = 7;
        let (w, h) = (letters.width as f32, letters.height as f32);
        let margin = (h * 0.7).round();
        let inside = (h * 0.4).round();
        let inner = w * COLUMNS as f32;
        let (left, right) = (margin + inside, margin + inside + inner);
        let numbers = &self.numbers;
        let number = |value: Option<f32>, unit: &str| value.map_or("-".into(), |v| format!("{v:.0}{unit}"));
        let mut quads = vec![Quad::solid([0.0; 4], (h * 0.3).round(), BACKGROUND)];
        let mut y = margin + inside;
        let mut line = |name: &str, middle: &str, value: &str, color: Color| {
            letters.write(&mut quads, name, left, y, WHITE);
            letters.write(&mut quads, middle, left + w * (9 - middle.len()) as f32, y, WHITE);
            letters.write(&mut quads, value, right - w * value.chars().count() as f32, y, color);
            y += h;
        };
        line("FPS", "", &number(numbers.fps, ""), WHITE);
        line("1% Low", "", &number(numbers.low, ""), WHITE);
        for (name, load, heat) in [("GPU", numbers.graphics, numbers.heat.1), ("CPU", numbers.processor, numbers.heat.0)] {
            let color = heat.map_or(WHITE, |h| if h < 85.0 { GREEN } else if h < 100.0 { ORANGE } else { RED });
            line(name, &number(load.map(|l| l * 100.0), "%"), &number(heat, "\u{b0}C"), color);
        }
        line("Memory", "", &format!("{:.2}GB", numbers.memory as f64 / (1u64 << 30) as f64), WHITE);

        // The newest frame is on the right. The top is 50 ms.
        let tallest = (h * 1.8).round();
        let bottom = y + (h * 0.25).round() + tallest;
        for i in 0..=PARTS {
            let x = (left + (inner - 1.0) * i as f32 / PARTS as f32).round();
            quads.push(Quad::solid([x, bottom - tallest, 1.0, tallest], 0.0, GRID));
        }
        let bar = inner / BARS as f32;
        let thick = (h * 0.1).round().max(1.0);
        for (i, ms) in self.times.iter().rev().take(BARS).enumerate() {
            let tall = (ms / 50.0 * tallest).clamp(thick, tallest).round();
            let (from, to) = ((right - bar * (i + 1) as f32).round(), (right - bar * i as f32).round());
            // Usual frames are a line. Slow ones stand out as whole bars.
            let (tall_part, color) = if *ms < 35.0 { (thick, BLUE) } else { (tall, ORANGE) };
            quads.push(Quad::solid([from, bottom - tall, to - from, tall_part], 0.0, color));
        }
        quads[0].place = [margin, margin, inner + inside * 2.0, bottom + inside - margin];
        quads
    }
    fn draw(&mut self, e: Id, width: usize, height: usize, format: usize, color_space: u32) -> Result<(), String> {
        let device = metal::device().ok_or("no graphics card")?;
        self.update(Instant::now());
        let size = (height as f64 / 1080.0 * 19.0).clamp(11.0, 60.0).round();
        if self.letters.as_ref().is_none_or(|l| l.size != size) {
            self.letters = Some(Letters::new(device, size)?);
        }
        let pipeline = match self.pipeline.iter().find(|(f, s, _)| *f == format && *s == color_space) {
            Some((_, _, pipeline)) => pipeline.clone(),
            None => {
                let made = pipeline(device, false, format, color_space).map_err(once).ok();
                self.pipeline.push((format, color_space, made.clone()));
                made
            }
        };
        let Some(pipeline) = pipeline else { return Ok(()) };
        let letters = self.letters.as_ref().ok_or("no letters")?;
        let quads = self.quads(letters);
        let bytes = std::mem::size_of_val(&quads[..]);
        let buffer = msg!(device, "newBufferWithBytes:length:options:", quads.as_ptr() => *const Quad, bytes => usize, 0 => usize; Id);
        let buffer = Obj::owned(buffer).ok_or("no memory")?;
        let screen = [width as f32, height as f32];
        msg!(e, "setRenderPipelineState:", pipeline.0 => Id; ());
        msg!(e, "setVertexBuffer:offset:atIndex:", buffer.0 => Id, 0 => usize, 0 => usize; ());
        msg!(e, "setVertexBytes:length:atIndex:", screen.as_ptr() => *const f32, 8 => usize, 1 => usize; ());
        msg!(e, "setFragmentTexture:atIndex:", letters.texture.0 => Id, 0 => usize; ());
        const TRIANGLE_STRIP: usize = 4;
        msg!(e, "drawPrimitives:vertexStart:vertexCount:instanceCount:", TRIANGLE_STRIP => usize, 0 => usize, 4 => usize,
            quads.len() => usize; ());
        Ok(())
    }
}
/// Draws it over a picture of this size, if it is wanted.
pub fn draw(e: Id, width: usize, height: usize, format: usize, color_space: u32) {
    if is_on() {
        if let Err(problem) = state().draw(e, width, height, format, color_space) {
            once(format!("the numbers cannot be shown: {problem}"));
        }
    }
}

// --- Drawing ---

/// A rectangle in pixels: left, top, width and height. `from` is the same in the texture. If that has no width, the
/// rectangle is filled, and `from` starts with the radius of its corners.
#[repr(C)]
struct Quad {
    place: [f32; 4],
    from: [f32; 4],
    color: Color,
}
impl Quad {
    fn solid(place: [f32; 4], radius: f32, color: Color) -> Quad {
        Quad { place, from: [radius, 0.0, 0.0, 0.0], color }
    }
}
const SOURCE: &str = "\
#include <metal_stdlib>
using namespace metal;
struct Quad { float4 place, from, color; };
struct Out { float4 position [[position]]; float2 from; float4 color [[flat]]; bool is_letter [[flat]];
             float2 middle; float2 half_size [[flat]]; float radius [[flat]]; };
static float3 to_linear(float3 c) {
    c = max(c, 0.0f);
    return select(pow((c + 0.055f) / 1.055f, 2.4f), c / 12.92f, c <= 0.04045f);
}
static float3 to_pq(float3 c) {
    float3 v = pow(to_linear(c) * 0.0203f, float3(0.1593017578125f));
    return pow((0.8359375f + 18.8515625f * v) / (1.0f + 18.6875f * v), float3(78.84375f));
}
vertex Out hud_corner(const device Quad* quads [[buffer(0)]], constant float2& screen [[buffer(1)]],
                      uint i [[vertex_id]], uint n [[instance_id]]) {
    Quad q = quads[n];
    float2 corner(i & 1u, i >> 1u);
    float2 at = (q.place.xy + corner * q.place.zw) / screen;
    return { float4(at.x * 2 - 1, 1 - at.y * 2, 0, 1), q.from.xy + corner * q.from.zw, q.color, q.from.z > 0,
             (corner - 0.5f) * q.place.zw, q.place.zw * 0.5f, q.from.x };
}
fragment float4 hud_color(Out in [[stage_in]], texture2d<float> letters [[texture(0)]]) {
    float a = 1;
    if (in.is_letter) {
        a = letters.read(uint2(in.from)).r;
    } else if (in.radius > 0) {
        float2 past = abs(in.middle) - in.half_size + in.radius;
        a = saturate(in.radius - length(max(past, 0.0f)) + 0.5f);
    }
    float4 c = float4(in.color.rgb, in.color.a * a);
    c.rgb = __TRANSFORM__;
    return c;
}
fragment float4 pointer_color(Out in [[stage_in]], texture2d<float> image [[texture(0)]]) {
    float4 c = image.read(uint2(in.from));
    c.rgb = __TRANSFORM__;
    return c;
}
";
fn pipeline(device: Id, pointer: bool, format: usize, color_space: u32) -> Result<Obj, String> {
    const SOURCE_ALPHA: usize = 4;
    const ONE_MINUS_SOURCE_ALPHA: usize = 5;
    let transform = match color_space {
        crate::context::COLOR_SPACE_HDR10 => "to_pq(c.rgb)",
        crate::context::COLOR_SPACE_SCRGB => "to_linear(c.rgb)",
        _ => "c.rgb",
    };
    let source = SOURCE.replace("__TRANSFORM__", transform);
    let d = metal::new(c"MTLRenderPipelineDescriptor");
    msg!(d.0, "setVertexFunction:", metal::compile(&source, "hud_corner")?.0 => Id; ());
    let function = if pointer { "pointer_color" } else { "hud_color" };
    msg!(d.0, "setFragmentFunction:", metal::compile(&source, function)?.0 => Id; ());
    let c = msg!(msg!(d.0, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
    msg!(c, "setPixelFormat:", format => usize; ());
    msg!(c, "setBlendingEnabled:", true => bool; ());
    // The cursor already has alpha multiplied into its colors.
    let source = if pointer { 1 } else { SOURCE_ALPHA };
    msg!(c, "setSourceRGBBlendFactor:", source => usize; ());
    msg!(c, "setDestinationRGBBlendFactor:", ONE_MINUS_SOURCE_ALPHA => usize; ());
    msg!(c, "setSourceAlphaBlendFactor:", 0 => usize; ());
    let mut problem: Id = std::ptr::null_mut();
    Obj::owned(msg!(device, "newRenderPipelineStateWithDescriptor:error:", d.0 => Id, &mut problem => *mut Id; Id))
        .ok_or_else(|| metal::error(problem))
}

/// Let the host restore the system cursor on the next frame if Metal could not draw it.
pub static CAN_DRAW_POINTER: AtomicBool = AtomicBool::new(true);

/// Only the rectangle changes as the mouse moves. Keep the last image on the GPU.
#[derive(Default)]
pub struct Pointer {
    pipeline: HashMap<(usize, u32), Option<Obj>>,
    image: Option<(usize, Obj)>,
}
impl Pointer {
    pub fn draw(
        &mut self, e: Id, width: usize, height: usize, cursor: &crate::Cursor, format: usize, color_space: u32,
    ) -> Result<(), String> {
        let device = metal::device().ok_or("no graphics card")?;
        let pipeline = self.pipeline.entry((format, color_space))
            .or_insert_with(|| pipeline(device, true, format, color_space).map_err(once).ok());
        let Some(pipeline) = pipeline.clone() else { return Ok(()) };
        let (w, h) = (cursor.width, cursor.height);
        let key = cursor.pixels.as_ptr() as usize;
        if self.image.as_ref().is_none_or(|(old, _)| *old != key) {
            const RGBA8_UNORM: usize = 70;
            let d = msg!(metal::class(c"MTLTextureDescriptor"), "texture2DDescriptorWithPixelFormat:width:height:mipmapped:",
                RGBA8_UNORM => usize, w => usize, h => usize, false => bool; Id);
            let image = Obj::owned(msg!(device, "newTextureWithDescriptor:", d => Id; Id)).ok_or("no memory")?;
            msg!(image.0, "replaceRegion:mipmapLevel:withBytes:bytesPerRow:", [0, 0, 0, w, h, 1] => [usize; 6],
                0 => usize, cursor.pixels.as_ptr() => *const u8, w * 4 => usize; ());
            self.image = Some((key, image));
        }
        let screen = [width as f32, height as f32];
        let mut place = cursor.place;
        for (i, value) in place.iter_mut().enumerate() {
            *value = (*value * screen[i % 2]).round();
        }
        let quad = Quad { place, from: [0.0, 0.0, w as f32, h as f32], color: WHITE };
        msg!(e, "setRenderPipelineState:", pipeline.0 => Id; ());
        msg!(e, "setVertexBytes:length:atIndex:", &quad => *const Quad, size_of::<Quad>() => usize, 0 => usize; ());
        msg!(e, "setVertexBytes:length:atIndex:", screen.as_ptr() => *const f32, 8 => usize, 1 => usize; ());
        msg!(e, "setFragmentTexture:atIndex:", self.image.as_ref().unwrap().1.0 => Id, 0 => usize; ());
        msg!(e, "drawPrimitives:vertexStart:vertexCount:", 4 => usize, 0 => usize, 4 => usize; ());
        Ok(())
    }
}

/// A texture with all letters of ASCII, which have the same size.
struct Letters {
    size: f64,
    width: usize,
    height: usize,
    texture: Obj,
}
const FIRST: u8 = b' ';
/// The last one is the sign for degrees, which takes the place of a control character.
const COUNT: usize = 96;
const DEGREE: char = '\u{b0}';
const IN_ROW: usize = 16;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: f64,
    y: f64,
}
#[link(name = "CoreText", kind = "framework")]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CTFontCreateWithName(name: Id, size: f64, matrix: *const f64) -> Id;
    fn CTFontGetGlyphsForCharacters(font: Id, characters: *const u16, glyphs: *mut u16, count: isize) -> bool;
    fn CTFontGetAdvancesForGlyphs(font: Id, orientation: u32, glyphs: *const u16, advances: *mut Point, count: isize) -> f64;
    fn CTFontGetAscent(font: Id) -> f64;
    fn CTFontGetDescent(font: Id) -> f64;
    fn CTFontDrawGlyphs(font: Id, glyphs: *const u16, places: *const Point, count: usize, context: Id);
    fn CGColorSpaceCreateDeviceGray() -> Id;
    fn CGBitmapContextCreate(data: *mut u8, width: usize, height: usize, bits: usize, row: usize, space: Id, info: u32) -> Id;
    fn CGContextSetGrayFillColor(context: Id, gray: f64, alpha: f64);
}
impl Letters {
    fn new(device: Id, size: f64) -> Result<Letters, String> {
        const ROWS: usize = COUNT.div_ceil(IN_ROW);
        const R8_UNORM: usize = 10;
        let (mut pixels, width, height);
        // Objects of these libraries are released like those of Objective-C.
        unsafe {
            let font = Obj::owned(CTFontCreateWithName(metal::string("Menlo-Regular"), size, std::ptr::null())).ok_or("no font")?;
            let mut characters: Vec<u16> = (0..COUNT as u16).map(|i| u16::from(FIRST) + i).collect();
            characters[COUNT - 1] = DEGREE as u16;
            let mut glyphs = [0; COUNT];
            CTFontGetGlyphsForCharacters(font.0, characters.as_ptr(), glyphs.as_mut_ptr(), COUNT as isize);
            let (ascent, descent) = (CTFontGetAscent(font.0).ceil(), CTFontGetDescent(font.0).ceil());
            width = CTFontGetAdvancesForGlyphs(font.0, 0, &glyphs[1], std::ptr::null_mut(), 1).ceil() as usize;
            height = (ascent + descent) as usize + 2;
            pixels = vec![0u8; width * IN_ROW * height * ROWS];
            let space = Obj::owned(CGColorSpaceCreateDeviceGray()).ok_or("no colors")?;
            let context = CGBitmapContextCreate(pixels.as_mut_ptr(), width * IN_ROW, height * ROWS, 8, width * IN_ROW, space.0, 0);
            let context = Obj::owned(context).ok_or("no picture")?;
            CGContextSetGrayFillColor(context.0, 1.0, 1.0);
            // Here the first row is at the bottom.
            let place = |i: usize| Point {
                x: (i % IN_ROW * width) as f64,
                y: ((ROWS - 1 - i / IN_ROW) * height) as f64 + descent + 1.0,
            };
            let places: Vec<Point> = (0..COUNT).map(place).collect();
            CTFontDrawGlyphs(font.0, glyphs.as_ptr(), places.as_ptr(), COUNT, context.0);
        }
        let (w, h) = (width * IN_ROW, height * ROWS);
        let d = msg!(metal::class(c"MTLTextureDescriptor"), "texture2DDescriptorWithPixelFormat:width:height:mipmapped:",
            R8_UNORM => usize, w => usize, h => usize, false => bool; Id);
        let texture = Obj::owned(msg!(device, "newTextureWithDescriptor:", d => Id; Id)).ok_or("no memory")?;
        msg!(texture.0, "replaceRegion:mipmapLevel:withBytes:bytesPerRow:", [0, 0, 0, w, h, 1] => [usize; 6],
            0 => usize, pixels.as_ptr() => *const u8, w => usize; ());
        Ok(Letters { size, width, height, texture })
    }
    fn write(&self, quads: &mut Vec<Quad>, text: &str, x: f32, y: f32, color: Color) {
        let (w, h) = (self.width as f32, self.height as f32);
        for (i, c) in text.chars().enumerate() {
            let n = if c == DEGREE { COUNT - 1 } else { (c as usize).wrapping_sub(FIRST.into()) };
            if n > 0 && n < COUNT {
                quads.push(Quad {
                    place: [(x + i as f32 * w).round(), y.round(), w, h],
                    from: [(n % IN_ROW) as f32 * w, (n / IN_ROW) as f32 * h, w, h],
                    color,
                });
            }
        }
    }
}

// --- What the system knows about this process ---

extern "C" {
    fn getrusage(who: i32, out: *mut [i64; 18]) -> i32;
    fn getpid() -> i32;
    fn proc_pid_rusage(process: i32, version: i32, out: *mut [u64; 12]) -> i32;
}
/// The time that all threads have worked.
fn processor_seconds() -> f64 {
    let mut all = [0; 18];
    if unsafe { getrusage(0, &mut all) } != 0 {
        return 0.0;
    }
    // Seconds and microseconds, for the program and for the system. Only 4 bytes of the latter count.
    let seconds = |i: usize| all[i] as f64 + f64::from(all[i + 1] as i32) / 1e6;
    seconds(0) + seconds(2)
}
/// Bytes, as Activity Monitor counts them.
pub fn memory() -> u64 {
    const FOOTPRINT: usize = 9;
    let mut all = [0; 12];
    if unsafe { proc_pid_rusage(getpid(), 0, &mut all) } != 0 { 0 } else { all[FOOTPRINT] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_display_does_not_limit_the_frame_counter() {
        let _pool = metal::Pool::new();
        let mut s = State::new();
        let now = Instant::now();
        for _ in 0..97 {
            s.note(1000.0 / 97.0);
        }
        s.period = Some(Period { start: now - Duration::from_secs(1), frames: 97, shown: 60, draws: 0, cpu: 0.0 });
        s.update(now);
        assert_eq!(s.numbers.fps, Some(97.0));
    }

    #[test]
    fn slow_frames() {
        let mut times = vec![10.0; 990];
        times.extend([20.0; 9]);
        times.push(100.0);
        assert_eq!(low(&times, 1000), Some(10.0));
        assert_eq!(low(&times, 100), Some(1000.0 * 10.0 / 280.0));
        assert_eq!(low(&times[..50], 100), None);
    }
    #[test]
    fn overlapping_work() {
        let mut until = 1.0;
        assert_eq!(covered(&mut vec![(4.0, 5.0), (0.0, 2.0), (1.5, 3.0), (2.0, 2.5)], &mut until), 3.0);
        assert_eq!(until, 5.0);
    }
    /// Draws it into a texture. GUNNLOD_HUD_PICTURE names a file for looking at it.
    #[test]
    fn picture() {
        const W: usize = 1920;
        const H: usize = 1080;
        let _pool = metal::Pool::new();
        let device = metal::device().unwrap();
        let mut state = State::new();
        for i in 0..1500 {
            state.note(if i % 40 == 0 { 45.0 } else if i % 9 == 0 { 25.0 } else { 16.6 });
        }
        // It is not time for new numbers yet.
        state.period = Some(Period { start: Instant::now() + PERIOD, frames: 15, shown: 0, draws: 0, cpu: 0.0 });
        state.numbers = Numbers {
            fps: Some(97.0), low: Some(62.0), graphics: Some(0.93), processor: Some(0.41), heat: (Some(88.0), Some(61.0)), memory: 3 << 30,
        };
        let d = msg!(metal::class(c"MTLTextureDescriptor"), "texture2DDescriptorWithPixelFormat:width:height:mipmapped:",
            crate::context::LAYER_FORMAT => usize, W => usize, H => usize, false => bool; Id);
        const RENDER_TARGET: usize = 4;
        msg!(d, "setUsage:", RENDER_TARGET => usize; ());
        msg!(d, "setStorageMode:", 0 => usize; ());
        let texture = Obj::owned(msg!(device, "newTextureWithDescriptor:", d => Id; Id)).unwrap();
        let queue = Obj::owned(msg!(device, "newCommandQueue"; Id)).unwrap();
        let commands = msg!(queue.0, "commandBuffer"; Id);
        let pass = msg!(metal::class(c"MTLRenderPassDescriptor"), "renderPassDescriptor"; Id);
        let c = msg!(msg!(pass, "colorAttachments"; Id), "objectAtIndexedSubscript:", 0 => usize; Id);
        msg!(c, "setTexture:", texture.0 => Id; ());
        msg!(c, "setLoadAction:", 2 => usize; ());
        msg!(c, "setStoreAction:", 1 => usize; ());
        let e = msg!(commands, "renderCommandEncoderWithDescriptor:", pass => Id; Id);
        state.draw(e, W, H, crate::context::LAYER_FORMAT, crate::context::COLOR_SPACE_SRGB).unwrap();
        // The first pixel is half red, the second is transparent. Move the same image and clip it at the edge.
        let mut pointer = Pointer::default();
        let mut cursor = crate::Cursor {
            width: 2, height: 1, pixels: &[128, 0, 0, 128, 0, 0, 0, 0],
            place: [0.5, 0.5, 4.0 / W as f32, 2.0 / H as f32],
        };
        pointer.draw(e, W, H, &cursor, crate::context::LAYER_FORMAT, crate::context::COLOR_SPACE_SRGB).unwrap();
        cursor.place[0] = 1.0 - 1.0 / W as f32;
        pointer.draw(e, W, H, &cursor, crate::context::LAYER_FORMAT, crate::context::COLOR_SPACE_SRGB).unwrap();
        msg!(e, "endEncoding"; ());
        msg!(commands, "commit"; ());
        msg!(commands, "waitUntilCompleted"; ());
        let mut pixels = vec![0u8; W * H * 4];
        msg!(texture.0, "getBytes:bytesPerRow:fromRegion:mipmapLevel:", pixels.as_mut_ptr() => *mut u8, W * 4 => usize,
            [0, 0, 0, W, H, 1] => [usize; 6], 0 => usize; ());
        let is_like = |p: &[u8], c: Color| (0..3).all(|i| (f32::from(p[2 - i]) - c[i] * 255.0).abs() < 2.0);
        let red = |x| pixels[(H / 2 * W + x) * 4 + 2];
        assert_eq!([red(W / 2), red(W / 2 + 1), red(W / 2 + 2), red(W - 1)], [128, 128, 0, 128]);
        let count = |c: Color| pixels.chunks(4).filter(|p| is_like(p, c)).count();
        assert!(count(WHITE) > 50 && count(BLUE) > 100 && count(ORANGE) > 50);
        if let Some(file) = std::env::var_os("GUNNLOD_HUD_PICTURE") {
            let mut out = format!("P6 {W} {H} 255\n").into_bytes();
            out.extend(pixels.chunks(4).flat_map(|p| [p[2], p[1], p[0]]));
            std::fs::write(file, out).unwrap();
        }
    }

    #[test]
    fn pipelines_for_an_hdr_layer() {
        let _pool = metal::Pool::new();
        let Some(device) = metal::device() else { return };
        for color_space in [crate::context::COLOR_SPACE_HDR10, crate::context::COLOR_SPACE_SCRGB] {
            assert!(pipeline(device, false, crate::context::HDR_LAYER_FORMAT, color_space).is_ok());
            assert!(pipeline(device, true, crate::context::HDR_LAYER_FORMAT, color_space).is_ok());
        }
    }
}
