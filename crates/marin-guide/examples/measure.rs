//! Measures a Guide built from saved Mirakurun responses: parse and build time, heap held by the
//! Guide, and the cost of the queries the player and the grid make.
//!
//! curl -s $MIRAKURUN/api/services > services.json; curl -s $MIRAKURUN/api/programs > programs.json
//! cargo run --release -p marin-guide --example measure -- services.json programs.json

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use marin_guide::{Filter, Guide, Preset};
use marin_source::{Program, Service};

/// Bytes currently allocated, so the Guide's heap is the difference across building it.
struct Counting;
static LIVE: AtomicIsize = AtomicIsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn mib(bytes: isize) -> f64 {
    bytes as f64 / (1 << 20) as f64
}

/// Median of `runs` timings of `f`, in microseconds.
fn median_us(runs: usize, mut f: impl FnMut()) -> f64 {
    let mut t: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    t.sort_by(f64::total_cmp);
    t[runs / 2]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [services, programs] = &args[..] else {
        eprintln!("usage: measure services.json programs.json");
        std::process::exit(2);
    };
    let services_json = std::fs::read(services).expect("services.json");
    let programs_json = std::fs::read(programs).expect("programs.json");

    let base = LIVE.load(Ordering::Relaxed);
    let start = Instant::now();
    let services: Vec<Service> = serde_json::from_slice(&services_json).expect("services parse");
    let programs: Vec<Program> = serde_json::from_slice(&programs_json).expect("programs parse");
    let parse_ms = start.elapsed().as_secs_f64() * 1e3;
    let (n_services, n_programs) = (services.len(), programs.len());
    let nameless_in = programs.iter().filter(|p| p.name.is_none()).count();

    let parsed = LIVE.load(Ordering::Relaxed) - base;
    let start = Instant::now();
    let guide = Guide::new(services, programs);
    let build_ms = start.elapsed().as_secs_f64() * 1e3;
    // The parsed Vecs moved into the Guide and were freed, so this is what the Guide holds.
    let held = LIVE.load(Ordering::Relaxed) - base;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let ids: Vec<_> = guide.services().iter().map(|s| s.id).collect();
    let now_next = median_us(101, || {
        for &id in &ids {
            std::hint::black_box(guide.now_next(id, now));
        }
    });
    let mut cells = 0;
    let window = median_us(101, || {
        cells = 0;
        for &id in &ids {
            cells += std::hint::black_box(guide.window(id, now, now + 3 * 3_600_000)).len();
        }
    });
    let mut news = Filter::default();
    news.set_text("ニュース");
    let search = median_us(21, || {
        std::hint::black_box(guide.search(&news, now, None));
    });
    let mut anime_only = Filter::default();
    anime_only.toggle_preset(Preset::Anime);
    let anime = median_us(21, || {
        std::hint::black_box(guide.search(&anime_only, now, None));
    });
    anime_only.matching_only = true;
    let columns = median_us(21, || {
        std::hint::black_box(guide.columns(&anime_only, now));
    });

    println!(
        "input: {n_services} services, {n_programs} programs, {:.1} MB JSON",
        programs_json.len() as f64 / 1e6
    );
    println!("parse: {parse_ms:.1} ms (serde_json, services + programs)");
    println!(
        "build: {build_ms:.2} ms; guide holds {} TV services, {} programs",
        guide.services().len(),
        guide.program_count()
    );
    println!(
        "heap: guide holds {:.1} MiB ({} B per program); the parsed Vecs held {:.1} MiB",
        mib(held),
        held / n_programs.max(1) as isize,
        mib(parsed)
    );
    let nameless = ids
        .iter()
        .flat_map(|&id| guide.programs(id))
        .filter(|p| p.name.is_none())
        .count();
    println!("nameless after resolving shared events: {nameless} (input had {nameless_in})");
    println!("now_next for all {} services: {now_next:.1} us", ids.len());
    println!("window [now, now+3h) for all services: {window:.1} us, {cells} programs");
    println!("search \"ニュース\": {search:.0} us; anime-only search: {anime:.0} us; anime columns (matching only): {columns:.0} us");
}
