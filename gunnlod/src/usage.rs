//! For looking into problems: with `GUNNLOD_MEMORY=1`, what fills the memory of the graphics card is reported every ten
//! seconds. Each kind of resource has the size that the program asked for and the one that Metal takes.
use crate::metal::{self, Id, Obj, Pool};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

struct Known {
    object: Obj,
    kind: String,
    asked: usize,
    taken: usize,
}
unsafe impl Send for Known {}
static ALL: Mutex<Vec<Known>> = Mutex::new(Vec::new());

fn is_on() -> bool {
    static WANTED: OnceLock<bool> = OnceLock::new();
    *WANTED.get_or_init(|| {
        let is_on = std::env::var_os("GUNNLOD_MEMORY").is_some();
        if is_on {
            std::thread::spawn(|| loop {
                std::thread::sleep(Duration::from_secs(10));
                report();
            });
        }
        is_on
    })
}
/// Counts a texture, a buffer or a heap as long as it exists.
pub fn note(object: Id, asked: usize, kind: impl FnOnce() -> String) {
    if !is_on() {
        return;
    }
    let Some(object) = Obj::retain(object) else { return };
    let size = |id: Id| msg!(id, "allocatedSize"; usize);
    let taken = size(object.0);
    ALL.lock().unwrap().push(Known { object, kind: kind(), asked, taken });
}
fn report() {
    let _pool = Pool::new();
    const MB: f64 = (1 << 20) as f64;
    let mut all = ALL.lock().unwrap();
    // Nobody else has those any more.
    all.retain(|k| msg!(k.object.0, "retainCount"; usize) > 1);
    let mut kinds = BTreeMap::<&str, [usize; 3]>::new();
    for k in all.iter() {
        let sums = kinds.entry(&k.kind).or_default();
        *sums = [sums[0] + 1, sums[1] + k.asked, sums[2] + k.taken];
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort_by_key(|(_, [_, _, taken])| std::cmp::Reverse(*taken));
    let sum = |i: usize| kinds.iter().map(|(_, sums)| sums[i]).sum::<usize>() as f64 / MB;
    let whole = metal::device().map_or(0, |d| msg!(d, "currentAllocatedSize"; usize)) as f64 / MB;
    eprintln!("gunnlod: memory: Metal has {whole:.0} MB; {} resources, {:.0} MB asked, {:.0} MB taken", all.len(), sum(1), sum(2));
    for (kind, [count, asked, taken]) in kinds.iter().take(25) {
        eprintln!("gunnlod: memory:   {:.1} MB taken, {:.1} MB asked, {count} of {kind}", *taken as f64 / MB, *asked as f64 / MB);
    }
}
