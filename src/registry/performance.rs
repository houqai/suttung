//! Performance counters, which Windows offers as values of the key HKEY_PERFORMANCE_DATA. Only the
//! object "Process" exists, with the ids of the visible processes and of their parents.
use crate::kernel32::{parent, ticks};

/// Numbers of names, which are the same on every computer.
const PROCESS: u32 = 230;
const ID_PROCESS: u32 = 784;
const CREATING_PROCESS_ID: u32 = 1410;
const NAMES: [(u32, &str); 3] =
    [(PROCESS, "Process"), (ID_PROCESS, "ID Process"), (CREATING_PROCESS_ID, "Creating Process ID")];
/// The explanation of a name has the next number.
const EXPLANATIONS: [(u32, &str); 3] = [
    (PROCESS + 1, "The programs that are running."),
    (ID_PROCESS + 1, "The number of the process."),
    (CREATING_PROCESS_ID + 1, "The number of the process that started this one."),
];

pub enum Answer {
    /// Texts, each with a zero, and one more zero at the end.
    Texts(String),
    Binary(Vec<u8>),
}
/// The value for a name like "Global", "230 232" or "Counter 009".
pub fn value(name: &str) -> Option<Answer> {
    let texts = |list: &[(u32, &str)]| {
        let all: String = list.iter().map(|(number, text)| format!("{number}\0{text}\0")).collect();
        Some(Answer::Texts(all + "\0"))
    };
    let mut words = name.split_whitespace();
    match words.next().unwrap_or("Global").to_ascii_lowercase().as_str() {
        "counter" => texts(&NAMES),
        "explain" | "help" => texts(&EXPLANATIONS),
        "global" => Some(Answer::Binary(block(true))),
        "costly" => Some(Answer::Binary(block(false))),
        first => {
            let numbers: Option<Vec<u32>> = std::iter::once(first).chain(words).map(|w| w.parse().ok()).collect();
            Some(Answer::Binary(block(numbers?.contains(&PROCESS))))
        }
    }
}

fn numbers(list: &[u32]) -> Vec<u8> {
    list.iter().flat_map(|n| n.to_le_bytes()).collect()
}
fn set(data: &mut [u8], at: usize, value: u32) {
    data[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
/// PERF_DATA_BLOCK, and what follows it.
fn block(has_processes: bool) -> Vec<u8> {
    const HEADER_LENGTH: u32 = 88;
    const TICKS_PER_SECOND: u64 = 1000;
    let mut data: Vec<u8> = "PERF".encode_utf16().flat_map(u16::to_le_bytes).collect();
    // Little endian, version 1.1, the length of everything (later), that of the header,
    // the number of objects, and the usual one.
    data.extend(numbers(&[1, 1, 1, 0, HEADER_LENGTH, has_processes as u32, PROCESS]));
    data.resize(56, 0); // no date
    for time in [ticks(), TICKS_PER_SECOND, ticks() * 10_000] {
        data.extend(time.to_le_bytes());
    }
    data.extend(numbers(&[0, HEADER_LENGTH])); // no name of the computer
    if has_processes {
        data.extend(processes());
    }
    let len = data.len() as u32;
    set(&mut data, 20, len);
    data
}
/// PERF_OBJECT_TYPE with its counters and instances.
fn processes() -> Vec<u8> {
    const HEADER_LENGTH: u32 = 64;
    const COUNTER_LENGTH: u32 = 40;
    const NOVICE: u32 = 100;
    /// PERF_COUNTER_RAWCOUNT: a number to show as it is.
    const RAW_COUNT: u32 = 0x1_0000;
    const NO_ID: u32 = u32::MAX;
    const COUNTERS: [u32; 2] = [ID_PROCESS, CREATING_PROCESS_ID];
    let all = parent::processes();
    let definitions = HEADER_LENGTH + COUNTERS.len() as u32 * COUNTER_LENGTH;
    let counts = [COUNTERS.len() as u32, 0, all.len() as u32, 0];
    let mut data = numbers(&[0, definitions, HEADER_LENGTH, PROCESS, 0, PROCESS + 1, 0, NOVICE]);
    data.extend(numbers(&counts));
    data.resize(HEADER_LENGTH as usize, 0);
    for (i, counter) in COUNTERS.iter().enumerate() {
        let place = 4 + i as u32 * 4; // behind the length of the block of values
        data.extend(numbers(&[COUNTER_LENGTH, *counter, 0, counter + 1, 0, 0, NOVICE, RAW_COUNT, 4, place]));
    }
    for process in &all {
        // Names have no ending, unlike those of files.
        let name = process.name.strip_suffix(".exe").unwrap_or(&process.name);
        let name: Vec<u8> = name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        const START: u32 = 24;
        let length = (START + name.len() as u32).next_multiple_of(8);
        let end = data.len() + length as usize;
        data.extend(numbers(&[length, 0, 0, NO_ID, START, name.len() as u32]));
        data.extend(name);
        data.resize(end, 0);
        data.extend(numbers(&[16, process.id, process.parent, 0]));
    }
    let len = data.len() as u32;
    set(&mut data, 0, len);
    data
}
