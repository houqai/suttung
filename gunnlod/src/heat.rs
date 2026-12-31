//! How hot the processor and the graphics card are. macOS has no public function for that. The controller of the
//! system (SMC) tells it to any program, by names of four letters, which differ between chips.
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::time::Duration;

/// The last values as bits of a float. Zero means that nobody knows.
static PROCESSOR: AtomicU32 = AtomicU32::new(0);
static GRAPHICS: AtomicU32 = AtomicU32::new(0);
static IS_RUNNING: AtomicBool = AtomicBool::new(false);

/// Degrees Celsius of the processor and of the graphics card.
pub fn degrees() -> (Option<f32>, Option<f32>) {
    let value = |from: &AtomicU32| Some(f32::from_bits(from.load(Relaxed))).filter(|v| *v > 0.0);
    (value(&PROCESSOR), value(&GRAPHICS))
}
/// Measures on a thread of its own while the numbers are shown, because the first look takes a while.
pub fn start() {
    const PERIOD: Duration = Duration::from_secs(1);
    if IS_RUNNING.swap(true, Relaxed) {
        return;
    }
    std::thread::spawn(|| {
        if let Some(sensors) = Sensors::find() {
            while crate::hud::is_on() {
                let (processor, graphics) = sensors.read();
                PROCESSOR.store(processor.unwrap_or(0.0).to_bits(), Relaxed);
                GRAPHICS.store(graphics.unwrap_or(0.0).to_bits(), Relaxed);
                std::thread::sleep(PERIOD);
            }
            IS_RUNNING.store(false, Relaxed);
        }
        // Without sensors it stays marked as running, so that nobody looks for them again.
    });
}

/// SMCParamStruct
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Request {
    key: u32,
    version: [u16; 3],
    limits: [u32; 4],
    size: u32,
    kind: u32,
    attributes: u8,
    _unused: [u8; 3],
    result: u8,
    status: u8,
    command: u8,
    index: u32,
    bytes: [u8; 32],
}
#[link(name = "IOKit", kind = "framework")]
extern "C" {
    static mach_task_self_: u32;
    fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    fn IOServiceGetMatchingService(port: u32, matching: *mut c_void) -> u32;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, out: *mut u32) -> i32;
    fn IOServiceClose(connection: u32) -> i32;
    fn IOObjectRelease(object: u32) -> i32;
    fn IOConnectCallStructMethod(
        connection: u32, selector: u32, input: *const Request, input_size: usize, out: *mut Request, out_size: *mut usize,
    ) -> i32;
}
const READ_VALUE: u8 = 5;
const READ_NAME: u8 = 8;
const READ_KIND: u8 = 9;
const FLOAT: u32 = u32::from_be_bytes(*b"flt ");

struct Sensors {
    connection: u32,
    /// The hottest core of the processor, as the controller has worked it out. Only some chips have it.
    hottest: Option<u32>,
    processor: Vec<u32>,
    graphics: Vec<u32>,
}
impl Drop for Sensors {
    fn drop(&mut self) {
        unsafe { IOServiceClose(self.connection) };
    }
}
impl Sensors {
    fn find() -> Option<Sensors> {
        let mut connection = 0;
        unsafe {
            let service = IOServiceGetMatchingService(0, IOServiceMatching(c"AppleSMC".as_ptr()));
            if service == 0 {
                return None;
            }
            let result = IOServiceOpen(service, mach_task_self_, 0, &mut connection);
            IOObjectRelease(service);
            if result != 0 {
                return None;
            }
        }
        let mut all = Sensors { connection, hottest: None, processor: Vec::new(), graphics: Vec::new() };
        let count = all.call(Request { key: u32::from_be_bytes(*b"#KEY"), size: 4, command: READ_VALUE, ..Default::default() })?;
        let count = u32::from_be_bytes(count.bytes[..4].try_into().unwrap());
        for index in 0..count {
            let Some(found) = all.call(Request { command: READ_NAME, index, ..Default::default() }) else { continue };
            let list = match &found.key.to_be_bytes() {
                b"TCMb" => {
                    all.hottest = all.value(found.key).map(|_| found.key);
                    continue;
                }
                [b'T', b'p', ..] => &mut all.processor,
                [b'T', b'g', ..] => &mut all.graphics,
                _ => continue,
            };
            list.push(found.key);
        }
        let is_known = |key: &u32| all.value(*key).is_some();
        let processor = all.processor.iter().copied().filter(is_known).collect();
        let graphics = all.graphics.iter().copied().filter(is_known).collect();
        (all.processor, all.graphics) = (processor, graphics);
        Some(all)
    }
    fn call(&self, input: Request) -> Option<Request> {
        const HANDLE: u32 = 2;
        let mut out = Request::default();
        let mut size = size_of::<Request>();
        let result = unsafe { IOConnectCallStructMethod(self.connection, HANDLE, &input, size, &mut out, &mut size) };
        (result == 0 && out.result == 0).then_some(out)
    }
    /// A temperature, unless the sensor is off or is for something else.
    fn value(&self, key: u32) -> Option<f32> {
        let kind = self.call(Request { key, command: READ_KIND, ..Default::default() })?;
        if kind.kind != FLOAT {
            return None;
        }
        let value = self.call(Request { key, size: kind.size, command: READ_VALUE, ..Default::default() })?;
        let value = f32::from_le_bytes(value.bytes[..4].try_into().unwrap());
        (10.0..130.0).contains(&value).then_some(value)
    }
    fn read(&self) -> (Option<f32>, Option<f32>) {
        let mean = |keys: &[u32]| {
            let all: Vec<f32> = keys.iter().filter_map(|k| self.value(*k)).collect();
            (!all.is_empty()).then(|| all.iter().sum::<f32>() / all.len() as f32)
        };
        (self.hottest.and_then(|k| self.value(k)).or_else(|| mean(&self.processor)), mean(&self.graphics))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperatures_are_possible() {
        assert_eq!(size_of::<Request>(), 80);
        // Virtual machines have no sensors.
        let Some(sensors) = Sensors::find() else { return };
        let (processor, graphics) = sensors.read();
        eprintln!("processor {processor:?}, graphics card {graphics:?}");
        for value in [processor, graphics].into_iter().flatten() {
            assert!((10.0..130.0).contains(&value));
        }
    }
}
