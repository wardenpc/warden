# Benchmark metrics, import rules and storage

This document is the reference for Warden's Benchmarks page. The design behind it is
`docs/design/v0.4-features.md` section 2.A. Code: `src/bench/{parse,metrics,store}.rs`.

Warden only reads CSV files you exported yourself. It never launches,
controls or watches PresentMon, CapFrameX or any game, and it never detects
which game a capture came from.

## 1. Measurement kinds (never mixed)

Each frame-time column becomes its own **series** with a fixed kind. Metrics
are always computed per series and every metric label carries the kind
(e.g. "P99 FPS · present interval").

| Kind | Column | Meaning |
|---|---|---|
| Present interval | `MsBetweenPresents` | Time between the application's consecutive Present() calls: how often the game *submits* frames. Default view. |
| Display interval | `MsBetweenDisplayChange` | Time between changes *visible on screen*. Frames that were never displayed have no value. |
| PresentMon frame time | `FrameTime` (PresentMon 2.x, when present) | Kept as its own kind until real exports show it equals the present interval. Neither real export supplied so far has this column. |

## 2. Metric definitions

Let t₁…tₙ be the valid frame times (ms) of one series in capture order and
s₁ ≤ … ≤ sₙ the same values sorted ascending. All maths is f64.

| Metric | Definition |
|---|---|
| Frames | n |
| Duration | Σ tᵢ / 1000 (s). A timestamp span from the file, if any, is shown separately as "Timestamp span (reference)"; metrics never use it. |
| Average FPS | n ÷ (Σ tᵢ / 1000), FPS from the mean frame time, **not** the mean of per-frame FPS (which overstates). |
| Average frame time | Σ tᵢ / n |
| Median frame time | P50 (below) |
| Percentile frame time Pp | Nearest rank, no interpolation: r = ⌈(p/100)·n⌉ clamped to [1, n], Pp = s_r. The rank is computed in integers (p in per mille), because in floating point 99.9/100·10,000 = 9,990.000000000002, whose ceiling would be one rank too high. |
| P99 FPS ("1% low, percentile method") | 1000 / P99 |
| P99.9 FPS ("0.1% low, percentile method") | 1000 / P99.9 |
| Slowest 1% avg FPS ("1% low, average method") | k = ⌈0.01·n⌉; 1000 / (mean of the k largest frame times) |
| Slowest 0.1% avg FPS | same with k = ⌈0.001·n⌉ |
| Standard deviation | population standard deviation of tᵢ |
| Mean frame-to-frame change | Σ \|tᵢ − tᵢ₋₁\| / (n − 1) |

The UI never shows a plain "1% low". It shows **P99 FPS** and **Slowest 1%
avg FPS** as two labelled rows (and the 0.1% pair likewise) with a tooltip
explaining the difference.

### Minimum samples
- Any metric needs at least **2** valid frames; otherwise the series shows
  "needs at least 2 valid frames, has N".
- Each low-FPS metric (and its percentile frame time) needs at least **10
  frames in its tail**: 1% metrics need n ≥ 1,000, 0.1% metrics need
  n ≥ 10,000. Otherwise the value is *Unavailable* with the reason, e.g.
  "needs ≥ 10,000 frames, has 3,600". A 60 s run at 60 FPS has 1% metrics but
  no 0.1% metrics.

### Display rounding
Values are rounded only for display: FPS to 1 decimal, milliseconds to 2
decimals, durations to 2 decimals (s).

### Distribution
Histogram with fixed 0.5 ms bins starting at 0 ms. The last regular bin is the
one containing the P99.9 value (nearest rank, computed regardless of the
minimum-sample rule); all frames at or above that bin's upper edge are counted
in one overflow bar.

## 3. Warden-defined frame-time spikes

- Name everywhere: **"Warden-defined frame-time spikes"** (never "stutter").
- Definition: a frame with tᵢ ≥ 2.5 × median(t). Shown: the threshold in ms,
  the count, the rate per minute (count ÷ (duration / 60 s)), a marker on the
  graph for each spike and a list to jump to them.
- Explanation shown with it: a simple heuristic that flags frames much slower
  than the session's typical frame. It is not an industry standard, does not
  measure perceived smoothness, and is relative: at very high FPS a 2.5× frame
  can still be short in absolute terms.

## 4. Invalid, unavailable and dropped

| Case | Rule |
|---|---|
| Invalid cell | Non-numeric, NaN/∞, ≤ 0, or > 10,000 ms. Skipped, counted per series by reason (non-numeric / NaN or infinite / zero or negative / over 10,000 ms). Never interpolated. |
| Unavailable | `NA`, `N/A` or empty in a measurement column: "measurement unavailable for N frames". Not invalid, not dropped. |
| Dropped (reported) | Only from an explicit per-frame indicator: a `Dropped` column equal to `1` (or `true`). Those rows are counted as dropped and their display value is skipped (neither invalid nor unavailable); their present interval is still used. |
| No indicator | "Dropped frames: not reported by this file". A missing or `NA` display value is **never** counted as a dropped frame. |
| Malformed row | A row whose field count differs from the header (e.g. a truncated last line) is skipped and counted as "rows skipped". |

An import fails when more than 5 % of the **primary series** (the present
interval if present) is invalid (invalid ÷ (valid + invalid)), when fewer than
2 valid frames remain, or when more than 5 % of rows are malformed. The message
lists the counts by reason. Exactly 5 % passes.

### Generated frames (`FrameType`)
CapFrameX (and possibly newer PresentMon) writes a `FrameType` column. Warden
counts rows per value and stores the counts with the session. If any row has a
value other than `Application` (e.g. frame generation), the import is
**refused** with the counts, so generated frames are never silently mixed with
application frames. How to treat them is an open decision.

A file without the column (PresentMon exports, for example) is imported. The
run then shows "This file doesn't say whether any frames were generated.", and
a comparison says so when only some of its files lack the column.

## 5. Import

- Standard open dialog, `.csv` only. Files over the size limit are refused
  before reading.
- Encodings: UTF-8 with or without BOM, UTF-16 LE/BE with BOM (converted while
  streaming; unpaired surrogates become U+FFFD and then fail number parsing).
- Delimiter sniffed from the header: the most frequent of `,` `;` tab outside
  quotes (`,` wins ties). In `;` and tab files a value like `16,67` (comma, no
  dot) is read as 16.67, in measurements and timestamps alike.
- Comment lines starting with `#` or `//` are skipped (CapFrameX writes
  `//Ignore=true` as its first line).
- The format is chosen from column names through a table (`FORMATS` in
  `parse.rs`), in this order; the first format with any marker column wins:
  1. **CapFrameX CSV**: marker `CPUStartQPCTimeInMs`; requires `Application`,
     `MsBetweenPresents`.
  2. **PresentMon 2.x CSV**: markers `TimeInMs`, `CPUStartTimeInMs`,
     `MsCPUBusy`, `MsGPUBusy` (real export) and `FrameTime`, `CPUBusy`,
     `CPUWait`, `GPULatency`, `GPUTime`, `GPUBusy`, `DisplayLatency`,
     `DisplayedTime` (documentation, unverified spellings); requires
     `Application`.
  3. **PresentMon 1.x CSV**: markers such as `MsBetweenPresents`,
     `TimeInSeconds`, `PresentMode`; requires `Application`,
     `MsBetweenPresents`.

  Every format also needs at least one measurement column. Otherwise the file
  is rejected, listing the columns found and what each format needs. A column
  Warden reads that appears twice in the header is rejected as ambiguous.
  Column names match case-insensitively.
- Rows are grouped by (`Application`, `ProcessID`, `SwapChainAddress`), because
  intervals are per swap chain. A file with more than one group shows a picker
  (labels add PID / swap chain only when names repeat; sorted by row count).
  The user chooses; Warden does not guess which one is the game.
- One read of the file feeds SHA-256 (Windows CNG), the progress counter and
  the parser. Cancel is checked before every read of at most 64 KiB.
- Duplicate detection: a session with the same SHA-256 **and** the same
  application name is reported as already imported, with "Open existing
  session". (Limitation: two groups of the same file with the same
  application name but different PID/swap chain count as duplicates of each
  other.)

## 6. Storage

`%LOCALAPPDATA%\Warden\benchmarks\` (every store function takes this folder as
a parameter; tests use temporary folders):

- `index.json`: `{"version": 1, "sessions": [SessionMeta…]}`, written
  atomically (temporary file, flush, sync, rename). It is a cache:
  - A damaged index is renamed to `index.corrupt-<unix time>.json` (never
    deleted) and the list is rebuilt from the frame files' own headers.
  - Frame files missing from the index are added back; index entries without a
    frame file are hidden.
  - An index with a newer `version` is shown read-only and never written;
    import, edit and delete are refused.
- `<uuid>.frames`: one file per session, written atomically:

  | Bytes | Content |
  |---|---|
  | 4 | magic `WDNF` |
  | 4 | format version, u32 LE (currently 1) |
  | 4 | series count, u32 LE |
  | 4 | header length, u32 LE |
  | n | header JSON (UTF-8): `{"meta": SessionMeta, "extras": {timestamp_span_s, skipped_rows, app_label, frame_types}}` |
  | per series | frame count (u64 LE), then that many **f32 LE frame intervals (ms)** |

  Absolute timestamps are never stored as f32; the graph's time axis is the
  running sum of intervals computed in f64.
- File names are validated with `Uuid::parse` before anything is read or
  deleted; any other file in the folder is ignored and never touched.
- Editing title / game / notes rewrites the frame file header (atomically)
  and the index. Deleting removes the frame file and the index entry only; the
  original CSV is never touched.

### Why f32 is sufficient for frame intervals (not "lossless")
- f32 keeps 24 significant bits: rounding changes a value by at most
  2⁻²⁴ ≈ 6 × 10⁻⁸ of itself, about 0.5 ns for a 4–8 ms frame, 1 ns at
  8–16 ms, 2 ns at 16–33 ms, 61 ns at 1–2 s, under 0.5 µs at the 10 s cap.
- PresentMon and CapFrameX write milliseconds with 4 decimals (0.1 µs) in the
  real exports; the f32 step is far smaller for normal frame times.
- All metrics are computed in f64 from the stored values, so errors do not
  accumulate beyond the per-value bound (about 6 × 10⁻⁸ relative).
- **Verification test** (`bench::tests`): for every synthetic fixture and both
  real exports, every series' metrics are computed from the exact parsed f64
  values and from the stored-and-reloaded f32 values. All raw values agree
  within 1 × 10⁻⁶ relative (standard deviation and mean change relative to the
  mean frame time), and spike indices are identical. **Both real exports
  produce identical displayed values.** Three synthetic series show a
  difference in the last displayed digit for a value lying exactly on a
  rounding boundary (e.g. an average of exactly 3.175 ms, which f64 itself
  stores as 3.17499…); the test tolerates only that case and prints it. No
  real file has needed f64 storage.

## 7. Limits (provisional) and measurements

Provisional limits from `model.rs`: **512 MB** file size, **5,000,000** valid
frames per series. A file exceeding either is refused with a message (not
truncated).

### Measured (development machine only)

`cargo test --release -- --ignored large_import_measurements --nocapture`
generates synthetic PresentMon 2.x CSVs with 3 series (present, display,
frame time) in a temporary folder and times each stage. Release build,
2026-12-12, one run:

| Frames per series | CSV size | Parse (incl. SHA-256) | Sort 3 series | Metrics + histogram, 3 series | Graph index build | Graph query (full / zoomed) | Save / load | Frame file | Peak working-set increase | Cancel latency |
|---|---|---|---|---|---|---|---|---|---|---|
| 1,000,000 | 49.8 MB | 0.11 s | 0.015 s | 0.028 s | 0.003 s | 0.002 / 0.014 ms | 0.01 / 0.05 s | 12.0 MB | +16 MB | 0.5 ms |
| 2,500,000 | 125.9 MB | 0.28 s | 0.037 s | 0.069 s | 0.008 s | 0.003 / 0.041 ms | 0.03 / 0.05 s | 30.0 MB | +38 MB | 0.6 ms |
| 5,000,000 | 253.1 MB | 0.55 s | 0.077 s | 0.143 s | 0.016 s | 0.004 / 0.003 ms | 0.06 / 0.06 s | 60.0 MB | +77 MB | 1.0 ms |

Cancel latency is measured from `cancel()` (issued once half the file has
been read) to the worker returning `Cancelled`. The file was in the OS cache
(just written), so a cold read from a slow disk will be slower. Against the
plan's acceptance targets (5M import < 15 s, peak increase < 250 MB, cancel
< 250 ms) all are met, so the provisional limits are kept. The UI frame time
with 5M frames was not measured by this test; graph queries return at most
about 2 × plot-width points from the min/max pyramid, which keeps drawing
cost independent of the frame count.

## 8. Real-file compatibility

Status: **VERIFIED for the two real exports below** (CapFrameX CSV and
standalone PresentMon 2.x CSV, both Genshin Impact, 2026-12-12). They pass end
to end (parse → store in a temporary folder → reload → metrics, f32-vs-f64
agreement) in `bench::tests::real_exports_end_to_end` and the per-file tests
`real_presentmon_known_values` / `real_capframex_known_values`, which also run
every CSV placed in `tests/fixtures/bench/real/` (passing with a note when the
folder has none).

**PresentMon 1.x: NOT VERIFIED**: supported from documentation only (columns
include Application, ProcessID, SwapChainAddress, Runtime, SyncInterval,
PresentFlags, AllowsTearing, PresentMode, Dropped, TimeInSeconds,
MsBetweenPresents, MsBetweenDisplayChange, MsInPresentAPI,
MsUntilRenderComplete, MsUntilDisplayed). **PresentMon 2.x files with
`FrameTime` / `CPUBusy`-style columns: NOT VERIFIED** (spellings from
documentation; the real export uses `Ms…` names and has no `FrameTime`).

### CapFrameX CSV (`REAL-capframex-genshin-2026-12-12.csv`)
- 12.6 MB, no BOM, UTF-8. Line 1: `//Ignore=true`. 44,214 data rows, one
  application (GenshinImpact.exe), FrameType `Application` on every row.
- Header:
  `Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,VidPnSourceId,LayerIndex,AllowsTearing,PresentMode,FrameType,TimeInSeconds,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,MsPCLatency,CPUStartQPCTimeInMs,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsInstrumentedLatency,PresentId`
- Columns Warden uses: `Application`, `ProcessID`, `SwapChainAddress`
  (grouping), `FrameType` (counts), `TimeInSeconds` (reference span),
  `MsBetweenPresents` (present interval), `MsBetweenDisplayChange` (display
  interval). No `Dropped` column → dropped frames "not reported by this file".
  No `FrameTime` column → no PresentMon frame-time series.
- **`TimeInSeconds` holds milliseconds in this export**: first 523,096.858,
  last 643,190.0919, span 120,093.2, equal to Σ MsBetweenPresents
  (120,096.9 ms) to within one frame. Warden reads it as ms for CapFrameX.
- No `NA` in `MsBetweenDisplayChange`; no invalid values.

### Standalone PresentMon 2.x (`REAL-presentmon-genshin-2026-12-12.csv`)
- 16.0 MB, UTF-8 **with BOM**, no comment lines. 63,247 data rows.
- Header:
  `Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,AllowsTearing,PresentMode,TimeInMs,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsRenderPresentLatency,MsUntilDisplayed,CPUStartTimeInMs,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,MsGPUTime,MsGPUBusy,MsGPUWait,MsAnimationError,AnimationTime,MsFlipDelay,MsAllInputToPhotonLatency,MsClickToPhotonLatency`
- Columns Warden uses: `Application`, `ProcessID`, `SwapChainAddress`,
  `TimeInMs` (ms, reference span), `MsBetweenPresents`,
  `MsBetweenDisplayChange`. No `Dropped`, no `FrameType`, no `FrameTime`.
- Applications (picker entries, by first appearance): firefox.exe (986 rows),
  dwm.exe PID 2004 swap chain 0x0 (1,185), GenshinImpact.exe (56,461), dwm.exe
  PID 2004 swap chain 0x100000000 (4,615). dwm.exe has two swap chains and is
  therefore two entries (5,800 rows in total).
- GenshinImpact.exe: 939 `NA` in `MsBetweenDisplayChange` → "display
  measurement unavailable for 939 frames" (not dropped, not invalid). The
  dwm.exe 0x0 entry has one invalid present interval (zero), shown as such.

### Independent check (PowerShell `Import-Csv` / `Measure-Object` over the raw columns)

| Export / series | Check | PowerShell | Warden |
|---|---|---|---|
| PresentMon, GenshinImpact.exe, present | frames | 56,461 | 56,461 |
| | Σ ms | 161,046.4886 | 161,046.4886 |
| | average FPS | 350.588208975 | 350.588208975 |
| | P50 / P99 / P99.9 (ms) | 2.6454 / 4.7708 / 18.9647 | 2.6454 / 4.7708 / 18.9647 |
| | slowest 1% / 0.1% avg FPS (k = 565 / 57) | 81.8969 / 14.6302 | 81.8969 / 14.6302 |
| PresentMon, GenshinImpact.exe, display | frames / NA | 55,522 / 939 | 55,522 / 939 |
| | average FPS | 344.760929504 | 344.760929504 |
| CapFrameX, GenshinImpact.exe, present | frames | 44,214 | 44,214 |
| | Σ ms | 120,096.8756 | 120,096.8756 |
| | average FPS | 368.152791479 | 368.152791479 |
| | P50 / P99 / P99.9 (ms) | 2.3979 / 4.5268 / 36.9932 | 2.3979 / 4.5268 / 36.9932 |
| | slowest 1% / 0.1% avg FPS (k = 443 / 45) | 49.2128 / 7.8295 | 49.2128 / 7.8295 |
| CapFrameX, GenshinImpact.exe, display | frames / NA / average FPS | 44,214 / 0 / 368.161291903 | 44,214 / 0 / 368.161291903 |

(Warden values asserted to within 1e-6 in the tests.)
