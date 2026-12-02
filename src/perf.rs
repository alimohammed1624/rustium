//! Optional frame-path counters (`GPUI_CEF_PERF=1`): how many bytes the
//! offscreen path copies in `OnPaint` and when building GPUI images, and how
//! long that takes. Logged every 2 s at info level.

use std::cell::RefCell;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Stats {
    paints: u64,
    paint_ns: u128,
    paint_bytes: u64,
    uploads: u64,
    upload_ns: u128,
    upload_bytes: u64,
    images: u64,
    since: Option<Instant>,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
    static ENABLED: bool = std::env::var_os("GPUI_CEF_PERF").is_some();
}

pub fn enabled() -> bool {
    ENABLED.with(|e| *e)
}

/// Record one OnPaint copy.
pub fn paint(elapsed: Duration, bytes: usize) {
    if !enabled() {
        return;
    }
    STATS.with_borrow_mut(|s| {
        s.paints += 1;
        s.paint_ns += elapsed.as_nanos();
        s.paint_bytes += bytes as u64;
    });
}

/// Record one view-side upload (building `images` GPUI images from `bytes`).
pub fn upload(elapsed: Duration, bytes: usize, images: usize) {
    if !enabled() {
        return;
    }
    STATS.with_borrow_mut(|s| {
        s.uploads += 1;
        s.upload_ns += elapsed.as_nanos();
        s.upload_bytes += bytes as u64;
        s.images += images as u64;
    });
}

/// Log and reset the counters every 2 s.
pub fn maybe_report() {
    if !enabled() {
        return;
    }
    STATS.with_borrow_mut(|s| {
        let since = *s.since.get_or_insert_with(Instant::now);
        let secs = since.elapsed().as_secs_f64();
        if secs < 2.0 {
            return;
        }
        let avg = |ns: u128, n: u64| if n == 0 { 0.0 } else { ns as f64 / n as f64 / 1000.0 };
        log::info!(
            "perf: paint {:.0}/s avg {:.0} us {:.1} MB/s | upload {:.0}/s avg {:.0} us {:.1} MB/s {:.0} images/s",
            s.paints as f64 / secs,
            avg(s.paint_ns, s.paints),
            s.paint_bytes as f64 / secs / 1e6,
            s.uploads as f64 / secs,
            avg(s.upload_ns, s.uploads),
            s.upload_bytes as f64 / secs / 1e6,
            s.images as f64 / secs,
        );
        *s = Stats { since: Some(Instant::now()), ..Default::default() };
    });
}
