//! User-started memory read bandwidth measurement (v0.6, phase 2).
//!
//! Every logical processor reads its own part of a buffer much larger than any
//! processor cache; the best of several passes is reported. It runs only when
//! the user asks, for well under a second, and allocates 512 MB while it runs.
//!
//! The result is diagnostic evidence about the memory system (channels and
//! speed working as configured), not a prediction of game performance: games
//! depend far more on latency and cache behaviour than on peak bandwidth, and
//! reachable bandwidth differs a lot between platforms (on many AMD Ryzen
//! processors the internal fabric, not the memory, sets the ceiling).

use std::sync::Barrier;
use std::time::Instant;

use crate::sysinfo::MemoryModule;

const BUFFER_BYTES: usize = 512 << 20;
const PASSES: usize = 5;
const READS_PER_PASS: usize = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct Bandwidth {
    /// Best read bandwidth, GB/s (10^9 bytes per second).
    pub read_gbs: f64,
    pub threads: usize,
}

/// Theoretical peak in GB/s for the memory as it's running: channels × 8 bytes
/// × transfers per second. None when the channel layout or speed isn't known.
pub fn theoretical_peak_gbs(mods: &[MemoryModule]) -> Option<(f64, usize, u32)> {
    if mods.is_empty() {
        return None;
    }
    let channels = crate::findings::channels_of(mods)?.len();
    let mts = mods.iter().filter_map(|m| m.configured_mts).filter(|v| *v > 0).min()?;
    Some((channels as f64 * 8.0 * mts as f64 / 1000.0, channels, mts))
}

/// Sum a slice with independent accumulators so the loads aren't serialised.
fn read_pass(chunk: &[u64]) -> u64 {
    let mut acc = [0u64; 8];
    for c in chunk.as_chunks::<8>().0 {
        for i in 0..8 {
            acc[i] = acc[i].wrapping_add(c[i]);
        }
    }
    acc.iter().fold(0, |a, b| a.wrapping_add(*b))
}

/// Run the measurement. Blocking; call it from a worker thread.
pub fn measure() -> Result<Bandwidth, String> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 64);
    let per_thread = (BUFFER_BYTES / 8 / threads) & !7;
    if per_thread == 0 {
        return Err("buffer too small".into());
    }
    let ready = Barrier::new(threads);
    // Each worker reports (start, end) per pass; the pass time runs from the
    // first start to the last end, so a late wake-up can't shorten it.
    let spans: Vec<Vec<(Instant, Instant)>> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let ready = &ready;
                s.spawn(move || {
                    // Each thread allocates and touches its own part.
                    let data = vec![1u64; per_thread];
                    let mut sink = 0u64;
                    let mut out = Vec::with_capacity(PASSES);
                    for _ in 0..PASSES {
                        ready.wait();
                        let t0 = Instant::now();
                        for _ in 0..READS_PER_PASS {
                            sink = sink.wrapping_add(read_pass(std::hint::black_box(&data)));
                        }
                        out.push((t0, Instant::now()));
                    }
                    std::hint::black_box(sink);
                    out
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    if spans.len() != threads {
        return Err("the measurement didn't complete".into());
    }
    let best = (0..PASSES)
        .filter_map(|p| {
            let first = spans.iter().map(|v| v[p].0).min()?;
            let last = spans.iter().map(|v| v[p].1).max()?;
            Some(last - first)
        })
        .min()
        .filter(|d| !d.is_zero())
        .ok_or("the measurement didn't complete")?;
    let bytes = (per_thread * threads * 8 * READS_PER_PASS) as f64;
    Ok(Bandwidth { read_gbs: bytes / best.as_secs_f64() / 1e9, threads })
}

/// Plain-language reading of a result, with what it can and can't show.
pub fn interpret(b: &Bandwidth, mods: &[MemoryModule], amd: bool) -> String {
    let mut s = format!("{:.0} GB/s read, measured on {} threads.", b.read_gbs, b.threads);
    if let Some((peak, channels, mts)) = theoretical_peak_gbs(mods) {
        let pct = (b.read_gbs / peak * 100.0).round();
        let ch = match channels {
            1 => "one channel".to_string(),
            2 => "two channels".to_string(),
            n => format!("{n} channels"),
        };
        s += &format!(" That is {pct:.0}% of the {peak:.0} GB/s theoretical peak of {ch} at {mts} MT/s.");
        let one_channel = peak / channels as f64;
        if channels >= 2 && b.read_gbs > one_channel * 1.05 {
            s += " It's more than one channel can carry, which confirms more than one channel is working.";
        }
        if amd {
            s += " On AMD Ryzen the link between the cores and the memory usually sets the ceiling (about 60–70 GB/s \
                  on single-chiplet models), so a lower share is normal.";
        } else {
            s += " Most PCs reach 50–90% of the theoretical figure.";
        }
    }
    s + " This shows the memory system is working as configured; it doesn't predict frame rates."
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(loc: &str, mts: u32) -> MemoryModule {
        MemoryModule {
            capacity: Some(16 << 30),
            mem_type: Some(34),
            configured_mts: Some(mts),
            speed_mts: Some(mts),
            bank_label: None,
            device_locator: Some(loc.into()),
            part_number: None,
            form_factor: Some(8),
        }
    }

    #[test]
    fn peak_from_channels_and_running_speed() {
        // The dev PC: two DDR5-6000 modules in channels A and B: 96 GB/s.
        let (gbs, ch, mts) = theoretical_peak_gbs(&[module("DIMMA2", 6000), module("DIMMB2", 6000)]).unwrap();
        assert_eq!((ch, mts), (2, 6000));
        assert!((gbs - 96.0).abs() < 0.01);
        // Two modules in one channel: one channel's worth.
        assert_eq!(theoretical_peak_gbs(&[module("DIMMA1", 4800), module("DIMMA2", 4800)]).unwrap().1, 1);
        // Mixed speeds run at the slower one.
        assert_eq!(theoretical_peak_gbs(&[module("DIMMA2", 6000), module("DIMMB2", 4800)]).unwrap().2, 4800);
        // Unknown slot names: no peak rather than a guess.
        assert_eq!(theoretical_peak_gbs(&[module("Slot 1", 6000)]), None);
        assert_eq!(theoretical_peak_gbs(&[]), None);
    }

    #[test]
    fn interpretation_stays_evidence() {
        let mods = [module("DIMMA2", 6000), module("DIMMB2", 6000)];
        let b = Bandwidth { read_gbs: 62.0, threads: 16 };
        let s = interpret(&b, &mods, true);
        assert!(s.contains("65% of the 96 GB/s theoretical peak of two channels"), "{s}");
        assert!(s.contains("confirms more than one channel"));
        assert!(s.contains("doesn't predict frame rates"));
        // Below one channel's peak: no claim either way.
        let slow = interpret(&Bandwidth { read_gbs: 40.0, threads: 16 }, &mods, false);
        assert!(!slow.contains("confirms"));
        // Unknown layout: only the number.
        assert!(!interpret(&b, &[module("Slot 1", 6000)], true).contains("theoretical"));
    }

    #[test]
    fn read_pass_reads_everything() {
        assert_eq!(read_pass(&[1u64; 64]), 64);
    }

    #[test]
    #[ignore = "uses all cores and 512 MB; run by hand"]
    fn measures_this_pc() {
        let b = measure().unwrap();
        println!("{b:?}");
        assert!(b.read_gbs > 1.0);
    }
}
