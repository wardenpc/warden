# Sensor log import: research notes

Module: `src/bench/sensors.rs` (FORMAT_VERSION 1). Warden reads sensor logs
the user already recorded. It never polls sensors, installs drivers or runs
the logging tools.

## Supported

### HWiNFO sensor log (CSV)

What we know, with sources:

| Finding | Source |
|---|---|
| Header row starts with `Date`,`Time`, then one column per sensor named `Name [unit]`, for example `CPU (Tctl/Tdie) [°C]`, `CPU PPT Limit [%]`. | Splunk community thread on HWiNFO CSVs: https://community.splunk.com/t5/Getting-Data-In/Monitor-csv-file-from-HWInfo/m-p/501509 |
| Example row `31.1.2020,13:6:2.286,36.8,...`: day-first dotted date, unpadded time fields, milliseconds. | https://community.splunk.com/t5/Getting-Data-In/Monitor-csv-file-from-HWInfo/m-p/501503 |
| The file is ANSI (system code page), not UTF-8. Log viewers read it as Windows-1252, so `°` is byte 0xB0. | HWiNFO forum, LogViewer thread p.10: https://hwinfo.com/forum/threads/logviewer-for-hwinfo-is-available.802/page-10 |
| Newer versions offer RFC 3339 / ISO 8601 date formats for sensor logs. A log cut off by a shutdown can end in an empty line, without the closing column definitions. | LogViewer thread p.7: https://hwinfo.com/forum/threads/logviewer-for-hwinfo-is-available.802/page-7 |
| A custom CSV delimiter can be set (since v5.33). On comma-decimal locales the decimal comma clashes with the comma delimiter; HWiNFO staff advise a dot decimal separator. A thousands-separator option can also break columns. | https://www.hwinfo.com/forum/threads/log-outputs-useless-csv-files-if-region-defaults-to-comma-as-decimal-separator.7858 |
| A footer header is written at the bottom of the file and also lists sensors that appeared after logging started. A sensor-group row follows it, so tools such as Power BI need the last two rows cropped. | https://www.hwinfo.com/forum/threads/randomly-missing-sensor-headers-during-logging.9615 and https://www.hwinfo.com/forum/threads/gpu-cpu-name-in-logs.10096 |
| Flag sensors such as throttling and limits are logged as `Yes`/`No`. | Confirmed on a real log (2026-12-13): header unit `[Yes/No]`, values `No` in every row; also seconds not zero-padded (`5:35:0.426`), a repeated header row and a row of sensor group names at the end. Parsing is case-insensitive and the unit is kept as written. |

The hwinfo.com forum blocks automated fetches (HTTP 403). These rows come from
search-result excerpts of those threads. HWiNFO publishes no formal
specification of the log format.

How Warden reads it:
- **Encoding:** UTF-8, with the BOM stripped if there is one. If that fails,
  the file is read as Windows-1252. UTF-16 with a BOM is also accepted.
- **Delimiter:** `,` or `;`, sniffed from the header. When the delimiter is
  `;`, a decimal comma is accepted (`36,8`, `1.234,5`). If every row of a
  comma-delimited log is wider than the header, the error message points to
  the decimal-separator setting.
- **Parsing stops at the repeated `Date,Time` header.** If that footer has the
  first header as its prefix and is longer, its extra sensors are used. The
  group row after it fills `Channel::group`. Rows after the trailer are
  ignored, and a note says so.
- **Dates:** `Y-m-d`, `d.m.Y`, `m/d/Y` and `d/m/Y` are read; two-digit years
  are taken as 20xx. The date order is decided from all rows together:
  1. If only one order makes every date valid, that order is used.
  2. If both are valid, an order is used only when it alone keeps time moving
     forward.
  3. If both give the same timeline (a single-day log), dotted dates are read
     as day-first by convention. Slash dates get `date_order = None` and
     `TimeBase::SinceStart`, with a note. Warden does not guess.
  4. Otherwise the file is rejected with a clear error.
- **Times:** `H:M[:S[.fff]]`, with `,` also accepted before the fraction and
  an optional AM/PM.
- **Timestamps:** local wall-clock seconds since 1970, treating local time as
  UTC, because the log records no time zone.

### CapFrameX capture file (JSON), `Runs[].SensorData2`

Read from the CapFrameX source code (MIT licence):
- `SessionRun` has `CaptureData`, the legacy `SensorData` and `SensorData2`:
  https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Data.Session/Classes/SessionRun.cs
- `SensorData2` maps a sensor identifier (e.g. `/amdcpu/0/temperature/2`) to
  `{ Name, Type, StableIdentifier, Values[] }`. It also has the entries
  `MeasureTime` and `BetweenMeasureTime`:
  https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Data.Session/Classes/SessionSensorData2.cs
- `MeasureTime` is seconds since sensor logging started. Values stay aligned
  by index with `MeasureTime`; slots without a reading are NaN:
  https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Sensor/SessionSensorDataLive.cs
- Files are written by Newtonsoft `JsonSerializer` through a UTF-8
  `StreamWriter`, which adds a BOM. With default settings Newtonsoft writes
  NaN as the string `"NaN"`:
  https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Data/RecordManager.cs
- Types (LibreHardwareMonitor sensor types) map to units as follows:
  Temperature °C, Load %, Clock MHz, Power W, Data GB, SmallData MB.
- Classification mirrors CapFrameX's own selectors. For example,
  `CPU Package` + `Temperature`, `GPU Core` + `Load`, and `Dedicated` (not
  `Game`) + `SmallData`/`Data` for VRAM.

Times use `TimeBase::SinceStart`. By default the first run with sensor data is
read; another run can be selected.

## Deferred

- **CapFrameX legacy `SensorData` (v1 arrays):** superseded by `SensorData2`.
  A clear error is returned.
- **MSI Afterburner `.hml`:** this is the RivaTuner hardware monitoring log
  format. HWiNFO's LogViewer reads it, but no public specification was found.
  Real sample files are needed before a parser can be trusted.

## Summaries

`summarize(log, from, to)` computes min, avg, max and p95 (nearest rank) for
each known kind, using the first column of that kind. It also reports:
- Coverage: the share of the window covered by samples. Intervals longer than
  3x the median interval count as gaps.
- Throttle counts, or `None` when the log has no throttle channel.
- `missing` kinds (no column) and `no_data` kinds (a column, but no reading in
  the window). Neither is ever reported as zero.
- Quality flags: empty window, fewer than 10 samples, irregular interval,
  gaps, and window coverage below 90%.

## Limits

The parser accepts at most 256 MB, 2000 columns, 2,000,000 rows and
16,000,000 stored values. Anything over a limit is rejected with an error
message, without a panic.
