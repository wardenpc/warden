//! Streaming CSV import for PresentMon 1.x, PresentMon 2.x and CapFrameX CSV
//! exports (plan section 2.A "Import").
//!
//! - One read of the file feeds the SHA-256 (duplicate detection), the
//!   progress counter and the parser. Cancel is checked before every read of
//!   at most 64 KiB.
//! - Encodings: UTF-8 with or without BOM, UTF-16 LE/BE with BOM (converted
//!   while streaming). Delimiter sniffed from the header (`,` `;` tab).
//!   Lines starting with `#` are comments.
//! - The format is identified from column names through [`FORMATS`]; the
//!   column names Warden reads are in [`FormatSpec::columns`]. Both tables are
//!   data so real headers can be slotted in once real exports are verified.
//! - Rows are grouped by application (and process id / swap chain when the
//!   file has them). A file with more than one group returns all of them; the
//!   user picks one. Warden never guesses which one is "the game".

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::model::{
    Dropped, InvalidCounts, MeasurementKind, Series, SourceFormat, MAX_FILE_BYTES, MAX_FRAMES_PER_SERIES, MAX_FRAME_MS,
    MAX_GROUPS, MAX_HEADER_BYTES, MAX_INVALID_FRACTION, MAX_LABEL_CHARS, MIN_FRAMES,
};
use crate::ident::{self, Sha256};

/// Frame types counted by name for one application, and the bytes kept of a
/// name (real files have a handful of short ones); the rest count as other.
const MAX_FRAME_TYPES: usize = 16;
const MAX_TYPE_BYTES: usize = 64;
const OTHER_TYPES: &str = "(other)";

/// Largest read between two cancel checks.
pub const READ_CHUNK: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// Column and format tables
// ---------------------------------------------------------------------------

/// What a column means to Warden.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Application,
    ProcessId,
    SwapChain,
    /// Explicit per-frame drop indicator (1 = dropped).
    Dropped,
    /// Capture timestamp in seconds (reference span only; metrics use Σ intervals).
    TimeSeconds,
    /// Capture timestamp in milliseconds (reference span only).
    TimeMs,
    /// Per-frame type (e.g. `Application`; other values mean generated frames).
    FrameType,
    Measure(MeasurementKind),
}

/// Column names (case-insensitive, any alias) for each role in one format.
pub type ColumnTable = &'static [(Role, &'static [&'static str])];

/// How a format is recognised and which columns it is read from.
pub struct FormatSpec {
    pub format: SourceFormat,
    /// The format is chosen when the header contains any of these columns
    /// (checked in table order, first match wins).
    pub markers: &'static [&'static str],
    /// Every one of these must be present.
    pub required: &'static [&'static str],
    /// At least one measurement column must be present.
    pub columns: ColumnTable,
}

const APP: (Role, &[&str]) = (Role::Application, &["Application"]);
const PID: (Role, &[&str]) = (Role::ProcessId, &["ProcessID"]);
const SWAP: (Role, &[&str]) = (Role::SwapChain, &["SwapChainAddress"]);
const DROPPED: (Role, &[&str]) = (Role::Dropped, &["Dropped"]);
const FRAME_TYPE: (Role, &[&str]) = (Role::FrameType, &["FrameType"]);
const PRESENT: (Role, &[&str]) = (Role::Measure(MeasurementKind::PresentInterval), &["MsBetweenPresents"]);
const DISPLAY: (Role, &[&str]) = (Role::Measure(MeasurementKind::DisplayInterval), &["MsBetweenDisplayChange"]);
const PM_FRAME_TIME: (Role, &[&str]) = (Role::Measure(MeasurementKind::PmFrameTime), &["FrameTime"]);

/// PresentMon 1.x (from documentation; NOT verified with a real file).
const PM1_COLUMNS: [(Role, &[&str]); 7] =
    [APP, PID, SWAP, DROPPED, (Role::TimeSeconds, &["TimeInSeconds"]), PRESENT, DISPLAY];

/// Standalone PresentMon 2.x. Verified against a real export (header
/// documented in docs/benchmark-metrics.md): `TimeInMs` is in milliseconds,
/// `NA` marks unavailable values, there is no `Dropped` and no `FrameTime`
/// column. `Dropped`, `FrameType` and `FrameTime` are still read when a
/// PresentMon 2.x file has them (other versions / options).
const PM2_COLUMNS: [(Role, &[&str]); 9] =
    [APP, PID, SWAP, DROPPED, FRAME_TYPE, (Role::TimeMs, &["TimeInMs"]), PRESENT, DISPLAY, PM_FRAME_TIME];

/// CapFrameX CSV. Verified against a real export: the first line is a
/// `//Ignore=true` comment; the column named `TimeInSeconds` holds
/// milliseconds in that export (its span equals Σ MsBetweenPresents to within
/// a frame), so it is read as milliseconds here.
const CFX_COLUMNS: [(Role, &[&str]); 8] =
    [APP, PID, SWAP, DROPPED, FRAME_TYPE, (Role::TimeMs, &["TimeInSeconds"]), PRESENT, DISPLAY];

/// Format identification table, in priority order (first marker hit wins).
pub static FORMATS: [FormatSpec; 3] = [
    FormatSpec {
        format: SourceFormat::CapFrameX,
        // Present in the real CapFrameX export, absent from the real PresentMon one.
        markers: &["CPUStartQPCTimeInMs"],
        required: &["Application", "MsBetweenPresents"],
        columns: &CFX_COLUMNS,
    },
    FormatSpec {
        format: SourceFormat::PresentMon2,
        // `TimeInMs` / `CPUStartTimeInMs` / `Ms*` metrics: real standalone
        // PresentMon 2.x export. `FrameTime`, `CPUBusy`, ...: PresentMon 2.x
        // documentation (unverified spellings).
        markers: &[
            "TimeInMs",
            "CPUStartTimeInMs",
            "MsCPUBusy",
            "MsGPUBusy",
            "FrameTime",
            "CPUBusy",
            "CPUWait",
            "GPULatency",
            "GPUTime",
            "GPUBusy",
            "DisplayLatency",
            "DisplayedTime",
        ],
        required: &["Application"],
        columns: &PM2_COLUMNS,
    },
    FormatSpec {
        format: SourceFormat::PresentMon1,
        markers: &[
            "MsBetweenPresents",
            "MsBetweenDisplayChange",
            "SwapChainAddress",
            "PresentMode",
            "MsInPresentAPI",
            "MsUntilRenderComplete",
            "MsUntilDisplayed",
            "TimeInSeconds",
        ],
        required: &["Application", "MsBetweenPresents"],
        columns: &PM1_COLUMNS,
    },
];

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

/// One application (process / swap chain) found in the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParsedApp {
    /// Name shown in the picker (application, plus process id / swap chain
    /// only when needed to tell entries apart).
    pub label: String,
    pub application: Option<String>,
    pub process_id: Option<String>,
    pub swap_chain: Option<String>,
    /// One series per measurement column present in the file, in
    /// `MeasurementKind::preference` order.
    pub series: Vec<Series>,
    pub dropped: Dropped,
    /// Data rows belonging to this entry.
    pub rows: u64,
    /// Last − first capture timestamp (s), for reference only.
    pub timestamp_span_s: Option<f64>,
    /// First capture timestamp (s, the file's own time scale): where the run
    /// starts within a PresentMon capture.
    pub first_t_s: Option<f64>,
    /// Rows per `FrameType` value (empty when the file has no such column).
    /// Anything other than `Application` means generated frames.
    pub frame_types: Vec<(String, u64)>,
    /// Exact parsed values (f64), kept only in tests for the f32 precision check.
    #[cfg(test)]
    pub exact: Vec<Vec<f64>>,
}

/// Everything read from one file.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedFile {
    pub format: SourceFormat,
    pub file_name: String,
    pub file_size: u64,
    /// Lowercase hex SHA-256 of the file bytes.
    pub sha256: String,
    pub encoding: TextEncoding,
    pub delimiter: u8,
    pub columns: Vec<String>,
    /// Data rows whose field count did not match the header (e.g. a truncated
    /// last line). Skipped.
    pub malformed_rows: u64,
    pub data_rows: u64,
    pub apps: Vec<ParsedApp>,
    /// The file's last-written time (Unix seconds), when read from disk.
    pub modified: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParseError {
    Cancelled,
    Failed(String),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::Cancelled => f.write_str("Import cancelled"),
            ParseError::Failed(s) => f.write_str(s),
        }
    }
}

fn fail<T>(msg: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError::Failed(msg.into()))
}

/// Shared between the import worker and the UI.
#[derive(Debug, Default)]
pub struct ImportControl {
    pub cancel: AtomicBool,
    pub bytes_read: AtomicU64,
    pub total_bytes: AtomicU64,
    /// Tests only: also keep the exact f64 values (`ParsedApp::exact`).
    #[cfg(test)]
    pub keep_exact: bool,
}

impl ImportControl {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Parse a file from disk (worker thread).
pub fn parse_file(path: &Path, ctl: &ImportControl) -> Result<ParsedFile, ParseError> {
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let meta = std::fs::metadata(path).map_err(|e| ParseError::Failed(format!("Could not read the file: {e}")))?;
    if !meta.is_file() {
        return fail("That is not a file.");
    }
    if meta.len() > MAX_FILE_BYTES {
        return fail(format!(
            "The file is {} MB; Warden imports files up to {} MB.",
            meta.len() / (1024 * 1024),
            MAX_FILE_BYTES / (1024 * 1024)
        ));
    }
    let f = std::fs::File::open(path).map_err(|e| ParseError::Failed(format!("Could not open the file: {e}")))?;
    let mut parsed = parse_reader(f, file_name, meta.len(), ctl)?;
    parsed.modified = super::capture_time::modified(path);
    Ok(parsed)
}

/// Parse from any reader (`size` is used for progress and stored metadata).
pub fn parse_reader<R: Read>(
    reader: R,
    file_name: String,
    size: u64,
    ctl: &ImportControl,
) -> Result<ParsedFile, ParseError> {
    ctl.total_bytes.store(size, Ordering::Relaxed);
    ctl.bytes_read.store(0, Ordering::Relaxed);
    let mut sha = Sha256::new().map_err(ParseError::Failed)?;
    let (mut parsed, total) = {
        let mut src = HashingReader { inner: reader, sha: &mut sha, ctl, bytes: 0 };
        #[cfg(test)]
        let keep_exact = ctl.keep_exact;
        #[cfg(not(test))]
        let keep_exact = false;
        let parsed = parse_stream(&mut src, keep_exact)?;
        // Hash whatever the parser did not consume (normally nothing), so the
        // digest always covers the whole file.
        io::copy(&mut src, &mut io::sink()).map_err(io_err)?;
        (parsed, src.bytes)
    };
    let digest = sha.finish().map_err(ParseError::Failed)?;
    parsed.file_name = file_name;
    parsed.file_size = size.max(total);
    parsed.sha256 = ident::hex(&digest);
    Ok(parsed)
}

// ---------------------------------------------------------------------------
// Reading layers
// ---------------------------------------------------------------------------

const CANCELLED_MARK: &str = "warden-import-cancelled";

fn io_err(e: io::Error) -> ParseError {
    if e.get_ref().map(|r| r.to_string() == CANCELLED_MARK).unwrap_or(false) {
        ParseError::Cancelled
    } else {
        ParseError::Failed(format!("Could not read the file: {e}"))
    }
}

/// Raw bytes → SHA-256 + progress; checks Cancel before every read (≤ 64 KiB).
struct HashingReader<'a, R> {
    inner: R,
    sha: &'a mut Sha256,
    ctl: &'a ImportControl,
    bytes: u64,
}

impl<R: Read> Read for HashingReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.ctl.is_cancelled() {
            return Err(io::Error::other(CANCELLED_MARK));
        }
        let len = buf.len().min(READ_CHUNK);
        let n = self.inner.read(&mut buf[..len])?;
        self.sha.update(&buf[..n]).map_err(io::Error::other)?;
        self.bytes += n as u64;
        self.ctl.bytes_read.store(self.bytes, Ordering::Relaxed);
        Ok(n)
    }
}

/// UTF-16 (LE or BE) → UTF-8, streaming. Unpaired surrogates and a dangling
/// odd byte become U+FFFD (and then fail number parsing, never panic).
struct Utf16ToUtf8<R> {
    inner: R,
    big_endian: bool,
    carry: Option<u8>,
    high: Option<u16>,
    out: Vec<u8>,
    pos: usize,
    eof: bool,
    raw: Vec<u8>,
}

impl<R: Read> Utf16ToUtf8<R> {
    fn new(inner: R, big_endian: bool) -> Self {
        Utf16ToUtf8 {
            inner,
            big_endian,
            carry: None,
            high: None,
            out: Vec::with_capacity(READ_CHUNK * 2),
            pos: 0,
            eof: false,
            raw: vec![0; READ_CHUNK],
        }
    }

    fn push_char(&mut self, c: char) {
        let mut b = [0u8; 4];
        self.out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
    }

    fn unit(&mut self, u: u16) {
        if let Some(h) = self.high.take() {
            if (0xDC00..0xE000).contains(&u) {
                let c = 0x10000 + (((h as u32) - 0xD800) << 10) + ((u as u32) - 0xDC00);
                self.push_char(char::from_u32(c).unwrap_or('\u{FFFD}'));
                return;
            }
            self.push_char('\u{FFFD}');
        }
        match u {
            0xD800..=0xDBFF => self.high = Some(u),
            0xDC00..=0xDFFF => self.push_char('\u{FFFD}'),
            _ => self.push_char(char::from_u32(u as u32).unwrap_or('\u{FFFD}')),
        }
    }

    fn refill(&mut self) -> io::Result<()> {
        self.out.clear();
        self.pos = 0;
        while self.out.is_empty() && !self.eof {
            let n = self.inner.read(&mut self.raw)?;
            if n == 0 {
                self.eof = true;
                if self.carry.take().is_some() || self.high.take().is_some() {
                    self.push_char('\u{FFFD}');
                }
                break;
            }
            let mut bytes: Vec<u8> = Vec::with_capacity(n + 1);
            if let Some(c) = self.carry.take() {
                bytes.push(c);
            }
            bytes.extend_from_slice(&self.raw[..n]);
            let pairs = bytes.len() / 2;
            for i in 0..pairs {
                let (a, b) = (bytes[2 * i], bytes[2 * i + 1]);
                let u = if self.big_endian { u16::from_be_bytes([a, b]) } else { u16::from_le_bytes([a, b]) };
                self.unit(u);
            }
            if bytes.len() % 2 == 1 {
                self.carry = Some(bytes[bytes.len() - 1]);
            }
        }
        Ok(())
    }
}

impl<R: Read> Read for Utf16ToUtf8<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.out.len() {
            self.refill()?;
            if self.out.is_empty() {
                return Ok(0);
            }
        }
        let n = buf.len().min(self.out.len() - self.pos);
        buf[..n].copy_from_slice(&self.out[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Detect the BOM and return a UTF-8 byte stream.
fn decoded<'a, R: Read + 'a>(mut src: R) -> Result<(Box<dyn BufRead + 'a>, TextEncoding), ParseError> {
    let mut head = [0u8; 3];
    let mut got = 0;
    while got < 3 {
        let n = src.read(&mut head[got..]).map_err(io_err)?;
        if n == 0 {
            break;
        }
        got += n;
    }
    let head = &head[..got];
    let (enc, rest): (TextEncoding, Vec<u8>) = if head.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (TextEncoding::Utf8Bom, Vec::new())
    } else if head.starts_with(&[0xFF, 0xFE]) {
        (TextEncoding::Utf16Le, head[2..].to_vec())
    } else if head.starts_with(&[0xFE, 0xFF]) {
        (TextEncoding::Utf16Be, head[2..].to_vec())
    } else {
        (TextEncoding::Utf8, head.to_vec())
    };
    let chained = io::Cursor::new(rest).chain(src);
    let reader: Box<dyn BufRead + 'a> = match enc {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => Box::new(BufReader::with_capacity(READ_CHUNK, chained)),
        TextEncoding::Utf16Le => Box::new(BufReader::with_capacity(READ_CHUNK, Utf16ToUtf8::new(chained, false))),
        TextEncoding::Utf16Be => Box::new(BufReader::with_capacity(READ_CHUNK, Utf16ToUtf8::new(chained, true))),
    };
    Ok((reader, enc))
}

// ---------------------------------------------------------------------------
// Header
// ---------------------------------------------------------------------------

/// Delimiter with the most occurrences outside quotes (`,` wins ties, then `;`).
pub fn sniff_delimiter(header: &str) -> Option<u8> {
    let mut counts = [0usize; 3];
    let mut quoted = false;
    for c in header.bytes() {
        match c {
            b'"' => quoted = !quoted,
            b',' if !quoted => counts[0] += 1,
            b';' if !quoted => counts[1] += 1,
            b'\t' if !quoted => counts[2] += 1,
            _ => {}
        }
    }
    let delims = *b",;\t";
    let (best, n) = counts.iter().enumerate().fold((0, 0), |a, (i, &n)| if n > a.1 { (i, n) } else { a });
    (n > 0).then_some(delims[best])
}

fn split_header(line: &str, delim: u8) -> Vec<String> {
    let mut r = csv::ReaderBuilder::new().has_headers(false).delimiter(delim).from_reader(line.as_bytes());
    let mut rec = csv::StringRecord::new();
    match r.read_record(&mut rec) {
        Ok(true) => rec.iter().map(|s| s.trim().trim_start_matches('\u{FEFF}').trim().to_string()).collect(),
        _ => Vec::new(),
    }
}

fn find(columns: &[String], name: &str) -> Option<usize> {
    columns.iter().position(|c| c.eq_ignore_ascii_case(name))
}

/// Pick the format from the header; on failure, explain found vs required.
pub fn identify(columns: &[String]) -> Result<&'static FormatSpec, String> {
    let shown = || {
        let mut s = columns.iter().take(40).map(|c| c.as_str()).collect::<Vec<_>>().join(", ");
        if columns.len() > 40 {
            s.push_str(&format!(", … ({} columns)", columns.len()));
        }
        if s.is_empty() {
            s = "(none)".into();
        }
        s
    };
    for spec in &FORMATS {
        if !spec.markers.iter().any(|m| find(columns, m).is_some()) {
            continue;
        }
        let missing: Vec<&str> = spec.required.iter().copied().filter(|r| find(columns, r).is_none()).collect();
        let has_measure = spec
            .columns
            .iter()
            .any(|(role, names)| matches!(role, Role::Measure(_)) && names.iter().any(|n| find(columns, n).is_some()));
        if missing.is_empty() && has_measure {
            return Ok(spec);
        }
        let mut need: Vec<String> = missing.iter().map(|s| s.to_string()).collect();
        if !has_measure {
            let measures: Vec<&str> = spec
                .columns
                .iter()
                .filter(|(r, _)| matches!(r, Role::Measure(_)))
                .flat_map(|(_, n)| n.iter().copied())
                .collect();
            need.push(format!("one of {}", measures.join(" / ")));
        }
        return Err(format!(
            "This looks like a {} but is missing required columns: {}. Found columns: {}.",
            spec.format.label(),
            need.join(", "),
            shown()
        ));
    }
    let req: Vec<String> = FORMATS
        .iter()
        .map(|s| {
            let measures: Vec<&str> = s
                .columns
                .iter()
                .filter(|(r, _)| matches!(r, Role::Measure(_)))
                .flat_map(|(_, n)| n.iter().copied())
                .collect();
            format!("{} (needs {} and one of {})", s.format.label(), s.required.join(", "), measures.join(" / "))
        })
        .collect();
    Err(format!(
        "Unsupported file: the columns don't match a known capture format. Found columns: {}. Warden reads: {}.",
        shown(),
        req.join("; ")
    ))
}

// ---------------------------------------------------------------------------
// Cells
// ---------------------------------------------------------------------------

/// One measurement cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cell {
    Value(f64),
    /// `NA`, `N/A` or empty: not available (not invalid, not dropped).
    Unavailable,
    NonNumeric,
    NonFinite,
    NonPositive,
    TooLarge,
}

/// A number as written. With `decimal_comma` (semicolon- or tab-delimited
/// files), a value like `16,67` with no `.` is read as 16.67.
fn parse_number(text: &str, decimal_comma: bool) -> Option<f64> {
    if decimal_comma && text.contains(',') && !text.contains('.') {
        text.replacen(',', ".", 1).parse().ok()
    } else {
        text.parse().ok()
    }
}

/// Classify one cell (see [`parse_number`] for `decimal_comma`).
pub fn parse_cell(raw: &[u8], decimal_comma: bool) -> Cell {
    let s = raw.trim_ascii();
    if s.is_empty() || s.eq_ignore_ascii_case(b"NA") || s.eq_ignore_ascii_case(b"N/A") {
        return Cell::Unavailable;
    }
    let Ok(text) = std::str::from_utf8(s) else { return Cell::NonNumeric };
    match parse_number(text, decimal_comma) {
        None => Cell::NonNumeric,
        Some(v) if !v.is_finite() => Cell::NonFinite,
        Some(v) if v <= 0.0 => Cell::NonPositive,
        Some(v) if v > MAX_FRAME_MS => Cell::TooLarge,
        Some(v) => Cell::Value(v),
    }
}

fn count_invalid(c: &mut InvalidCounts, cell: Cell) {
    match cell {
        Cell::NonNumeric => c.non_numeric += 1,
        Cell::NonFinite => c.non_finite += 1,
        Cell::NonPositive => c.non_positive += 1,
        Cell::TooLarge => c.too_large += 1,
        Cell::Value(_) | Cell::Unavailable => {}
    }
}

fn is_dropped(raw: &[u8]) -> bool {
    let s = raw.trim_ascii();
    s == b"1" || s.eq_ignore_ascii_case(b"true")
}

// ---------------------------------------------------------------------------
// Body
// ---------------------------------------------------------------------------

/// `#` (Warden fixtures, PresentMon) and `//` (CapFrameX `//Ignore=true`) comment lines.
fn is_comment(line: &[u8]) -> bool {
    line.starts_with(b"#") || line.starts_with(b"//")
}

/// (application, process id, swap chain) as raw cell bytes.
type GroupKey = (Vec<u8>, Vec<u8>, Vec<u8>);

struct Group {
    key: GroupKey,
    app: ParsedApp,
    dropped: u64,
    first_t: Option<f64>,
    last_t: Option<f64>,
    app_frames: u64,
    other_types: HashMap<String, u64>,
}

fn opt_text(b: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(b.trim_ascii()).trim().to_string();
    // Shortened, so a crafted label can't fill the screen or saved sessions (audit I1).
    let s = if s.chars().count() > MAX_LABEL_CHARS { s.chars().take(MAX_LABEL_CHARS).collect() } else { s };
    (!s.is_empty()).then_some(s)
}

fn parse_stream<R: Read>(src: R, keep_exact: bool) -> Result<ParsedFile, ParseError> {
    #[cfg(not(test))]
    let _ = keep_exact;
    let (mut rd, encoding) = decoded(src)?;

    // Header: first line that is neither blank nor a `#` comment.
    let mut line = Vec::new();
    let header = loop {
        line.clear();
        // Read at most one byte more than the limit, so a huge line is never
        // held in memory (audit I1).
        let n = (&mut rd).take(MAX_HEADER_BYTES + 1).read_until(b'\n', &mut line).map_err(io_err)?;
        if n == 0 {
            return fail("The file is empty (no header row).");
        }
        if line.len() as u64 > MAX_HEADER_BYTES {
            return fail(format!(
                "The file's first lines are longer than {} KB, so it isn't a frame capture Warden can read.",
                MAX_HEADER_BYTES / 1024
            ));
        }
        let text = String::from_utf8_lossy(&line);
        let t = text.trim_start_matches('\u{FEFF}').trim();
        if t.is_empty() || is_comment(t.as_bytes()) {
            continue;
        }
        break t.to_string();
    };
    let delimiter = sniff_delimiter(&header).unwrap_or(b',');
    let columns = split_header(&header, delimiter);
    let spec = identify(&columns).map_err(ParseError::Failed)?;

    // Resolve roles to column indexes; a mapped column appearing twice is ambiguous.
    let mut idx: HashMap<Role, usize> = HashMap::new();
    for (role, names) in spec.columns {
        let hits: Vec<usize> = columns
            .iter()
            .enumerate()
            .filter(|(_, c)| names.iter().any(|n| c.eq_ignore_ascii_case(n)))
            .map(|(i, _)| i)
            .collect();
        if hits.len() > 1 {
            return fail(format!(
                "The column \"{}\" appears {} times in the header, so Warden can't tell which one to read.",
                columns[hits[0]],
                hits.len()
            ));
        }
        if let Some(&i) = hits.first() {
            idx.insert(*role, i);
        }
    }
    let mut kinds: Vec<(MeasurementKind, usize)> =
        MeasurementKind::ALL.iter().filter_map(|k| idx.get(&Role::Measure(*k)).map(|i| (*k, *i))).collect();
    kinds.sort_by_key(|(k, _)| k.preference());
    let col_app = idx.get(&Role::Application).copied();
    let col_pid = idx.get(&Role::ProcessId).copied();
    let col_swap = idx.get(&Role::SwapChain).copied();
    let col_drop = idx.get(&Role::Dropped).copied();
    let col_type = idx.get(&Role::FrameType).copied();
    // (column, factor to seconds)
    let col_time =
        idx.get(&Role::TimeSeconds).map(|i| (*i, 1.0)).or_else(|| idx.get(&Role::TimeMs).map(|i| (*i, 0.001)));
    let decimal_comma = delimiter != b',';
    let ncols = columns.len();

    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .delimiter(delimiter)
        .comment(Some(b'#'))
        .flexible(true)
        .from_reader(rd);
    let mut rec = csv::ByteRecord::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut lookup: HashMap<GroupKey, usize> = HashMap::new();
    let mut last: Option<usize> = None;
    let mut data_rows = 0u64;
    let mut malformed = 0u64;
    let empty: &[u8] = b"";

    loop {
        match rdr.read_byte_record(&mut rec) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                return match e.into_kind() {
                    csv::ErrorKind::Io(ioe) => Err(io_err(ioe)),
                    other => fail(format!("The file could not be read as CSV: {other:?}")),
                };
            }
        }
        if (rec.len() == 1 && rec[0].trim_ascii().is_empty()) || rec.get(0).map(is_comment).unwrap_or(false) {
            continue;
        }
        data_rows += 1;
        // Extra trailing empty fields (trailing delimiter) are tolerated.
        let ok_len = rec.len() == ncols || (rec.len() > ncols && rec.iter().skip(ncols).all(|f| f.is_empty()));
        if !ok_len {
            malformed += 1;
            continue;
        }
        let get = |c: Option<usize>| c.map(|i| rec[i].trim_ascii()).unwrap_or(empty);
        let (a, p, s) = (get(col_app), get(col_pid), get(col_swap));

        let gi = match last {
            Some(g) if groups[g].key.0 == a && groups[g].key.1 == p && groups[g].key.2 == s => g,
            _ => {
                let key = (a.to_vec(), p.to_vec(), s.to_vec());
                let g = match lookup.get(&key) {
                    Some(&g) => g,
                    None => {
                        if groups.len() >= MAX_GROUPS {
                            return fail(format!(
                                "The file has more than {} applications in it; Warden imports up to {}.",
                                MAX_GROUPS, MAX_GROUPS
                            ));
                        }
                        let app = ParsedApp {
                            application: opt_text(a),
                            process_id: opt_text(p),
                            swap_chain: opt_text(s),
                            series: kinds
                                .iter()
                                .map(|(k, _)| Series { kind: Some(*k), ..Default::default() })
                                .collect(),
                            #[cfg(test)]
                            exact: vec![Vec::new(); kinds.len()],
                            ..Default::default()
                        };
                        groups.push(Group {
                            key: key.clone(),
                            app,
                            dropped: 0,
                            first_t: None,
                            last_t: None,
                            app_frames: 0,
                            other_types: HashMap::new(),
                        });
                        lookup.insert(key, groups.len() - 1);
                        groups.len() - 1
                    }
                };
                last = Some(g);
                g
            }
        };
        let g = &mut groups[gi];
        g.app.rows += 1;
        let dropped = col_drop.map(|i| is_dropped(&rec[i])).unwrap_or(false);
        if dropped {
            g.dropped += 1;
        }
        if let Some(i) = col_type {
            let v = rec[i].trim_ascii();
            if v.eq_ignore_ascii_case(b"Application") {
                g.app_frames += 1;
            } else {
                let name = String::from_utf8_lossy(&v[..v.len().min(MAX_TYPE_BYTES)]).into_owned();
                let room = g.other_types.len() < MAX_FRAME_TYPES || g.other_types.contains_key(&name);
                *g.other_types.entry(if room { name } else { OTHER_TYPES.into() }).or_default() += 1;
            }
        }
        if let Some((i, factor)) = col_time {
            if let Some(t) = parse_number(std::str::from_utf8(rec[i].trim_ascii()).unwrap_or(""), decimal_comma) {
                if t.is_finite() {
                    let t = t * factor;
                    if g.first_t.is_none() {
                        g.first_t = Some(t);
                    }
                    g.last_t = Some(t);
                }
            }
        }
        for (si, (kind, col)) in kinds.iter().enumerate() {
            // A frame the file explicitly marks as dropped was never displayed:
            // it is counted as dropped, not as an unavailable or invalid display value.
            if dropped && *kind == MeasurementKind::DisplayInterval {
                continue;
            }
            let series = &mut g.app.series[si];
            match parse_cell(&rec[*col], decimal_comma) {
                Cell::Value(v) => {
                    if series.frames.len() >= MAX_FRAMES_PER_SERIES {
                        return fail(format!(
                            "The file has more than {} frames in one series; Warden imports up to {} per series.",
                            super::metrics::fmt_count(MAX_FRAMES_PER_SERIES as u64),
                            super::metrics::fmt_count(MAX_FRAMES_PER_SERIES as u64)
                        ));
                    }
                    series.frames.push(v as f32);
                    #[cfg(test)]
                    if keep_exact {
                        g.app.exact[si].push(v);
                    }
                }
                Cell::Unavailable => series.unavailable += 1,
                bad => count_invalid(&mut series.invalid, bad),
            }
        }
    }

    if data_rows == 0 {
        return fail("The file has a header but no data rows.");
    }

    // Labels: application name, plus PID / swap chain only where needed.
    let mut name_count: HashMap<&[u8], usize> = HashMap::new();
    let mut name_pid_count: HashMap<(&[u8], &[u8]), usize> = HashMap::new();
    for g in &groups {
        *name_count.entry(&g.key.0[..]).or_default() += 1;
        *name_pid_count.entry((&g.key.0[..], &g.key.1[..])).or_default() += 1;
    }
    let labels: Vec<(bool, bool)> = groups
        .iter()
        .map(|g| (name_count[&g.key.0[..]] > 1, name_pid_count[&(&g.key.0[..], &g.key.1[..])] > 1))
        .collect();
    let mut apps = Vec::with_capacity(groups.len());
    for (g, (same_name, same_pid)) in groups.into_iter().zip(labels) {
        let mut app = g.app;
        let name = app.application.clone().unwrap_or_else(|| "(no application name)".into());
        app.label = if same_name {
            let mut parts = Vec::new();
            if let Some(p) = &app.process_id {
                parts.push(format!("PID {p}"));
            }
            if let (true, Some(s)) = (same_pid, &app.swap_chain) {
                parts.push(format!("swap chain {s}"));
            }
            if parts.is_empty() {
                name
            } else {
                format!("{name} ({})", parts.join(", "))
            }
        } else {
            name
        };
        app.dropped = if col_drop.is_some() { Dropped::Reported(g.dropped) } else { Dropped::NotReported };
        app.timestamp_span_s = match (g.first_t, g.last_t) {
            (Some(a), Some(b)) if b >= a => Some(b - a),
            _ => None,
        };
        app.first_t_s = g.first_t;
        if col_type.is_some() {
            let mut types: Vec<(String, u64)> = g.other_types.into_iter().collect();
            types.sort();
            if g.app_frames > 0 {
                types.insert(0, ("Application".into(), g.app_frames));
            }
            app.frame_types = types;
        }
        apps.push(app);
    }

    Ok(ParsedFile {
        format: spec.format,
        file_name: String::new(),
        file_size: 0,
        sha256: String::new(),
        encoding,
        delimiter,
        columns,
        malformed_rows: malformed,
        data_rows,
        apps,
        modified: None,
    })
}

// ---------------------------------------------------------------------------
// Import validation
// ---------------------------------------------------------------------------

/// Index of the primary series (highest `preference`), if any.
pub fn primary_series(series: &[Series]) -> Option<usize> {
    series
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind.is_some())
        .min_by_key(|(_, s)| s.kind.unwrap().preference())
        .map(|(i, _)| i)
}

/// "3 non-numeric, 1 zero or negative"
pub fn invalid_summary(c: &InvalidCounts) -> String {
    let mut parts = Vec::new();
    let mut add = |n: u64, what: &str| {
        if n > 0 {
            parts.push(format!("{} {what}", super::metrics::fmt_count(n)));
        }
    };
    add(c.non_numeric, "non-numeric");
    add(c.non_finite, "NaN or infinite");
    add(c.non_positive, "zero or negative");
    add(c.too_large, "over 10,000 ms");
    if parts.is_empty() {
        "none".into()
    } else {
        parts.join(", ")
    }
}

impl ParsedFile {
    /// Check the import rules for one application entry: more than 5 % of the
    /// primary series invalid, or fewer than 2 valid frames, fails.
    pub fn check_app(&self, i: usize) -> Result<(), String> {
        if self.apps.is_empty() && self.malformed_rows > 0 {
            return Err("No row in this file has as many columns as its header, so it can't be read. Export it again \
                        from the capture tool, without editing it."
                .into());
        }
        let Some(app) = self.apps.get(i) else { return Err("No such application in the file.".into()) };
        let mut generated: Vec<String> = app
            .frame_types
            .iter()
            .filter(|(t, _)| !t.eq_ignore_ascii_case("Application"))
            .map(|(t, n)| format!("{} × \"{t}\"", super::metrics::fmt_count(*n)))
            .collect();
        if generated.len() > 4 {
            let more = generated.len() - 4;
            generated.truncate(4);
            generated.push(format!("{more} more"));
        }
        if !generated.is_empty() {
            // Generated (e.g. frame-generation) frames are never mixed silently
            // with application frames; how to treat them is not decided yet.
            return Err(format!(
                "{} contains frames that are not application frames (FrameType: {}). Warden does not import \
                 captures with generated frames yet, so their metrics are not mixed with real ones.",
                app.label,
                generated.join(", ")
            ));
        }
        let Some(pi) = primary_series(&app.series) else {
            return Err("The file has no frame-time column Warden can read.".into());
        };
        let s = &app.series[pi];
        let kind = s.kind.map(|k| k.label()).unwrap_or("frame time");
        let valid = s.frames.len() as u64;
        let bad = s.invalid.total();
        if valid < MIN_FRAMES as u64 {
            return Err(format!(
                "Only {valid} valid {kind} values for {} (at least {MIN_FRAMES} are needed). Invalid values: {}; unavailable: {}.",
                app.label,
                invalid_summary(&s.invalid),
                s.unavailable
            ));
        }
        let checked = valid + bad;
        if checked > 0 && bad as f64 / checked as f64 > MAX_INVALID_FRACTION {
            return Err(format!(
                "{:.1} % of the {kind} values for {} are invalid (limit {:.0} %): {}.",
                bad as f64 * 100.0 / checked as f64,
                app.label,
                MAX_INVALID_FRACTION * 100.0,
                invalid_summary(&s.invalid)
            ));
        }
        if self.data_rows > 0 && self.malformed_rows as f64 / self.data_rows as f64 > MAX_INVALID_FRACTION {
            return Err(format!(
                "{} of {} rows have the wrong number of fields (limit {:.0} %).",
                self.malformed_rows,
                self.data_rows,
                MAX_INVALID_FRACTION * 100.0
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) fn fixture_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("bench")
    }

    pub(crate) fn parse_fixture(name: &str) -> Result<ParsedFile, ParseError> {
        parse_file(&fixture_dir().join(name), &ImportControl::default())
    }

    fn parse_str(s: &str) -> Result<ParsedFile, ParseError> {
        parse_reader(s.as_bytes(), "t.csv".into(), s.len() as u64, &ImportControl::default())
    }

    fn series(app: &ParsedApp, k: MeasurementKind) -> &Series {
        app.series.iter().find(|s| s.kind == Some(k)).expect("series")
    }

    #[test]
    fn every_synthetic_fixture_is_marked() {
        let mut n = 0;
        for e in std::fs::read_dir(fixture_dir()).unwrap() {
            let p = e.unwrap().path();
            if p.is_file() {
                let name = p.file_name().unwrap().to_string_lossy().to_string();
                assert!(name.starts_with("SYNTHETIC-"), "{name}");
                let bytes = std::fs::read(&p).unwrap();
                let text = if bytes.starts_with(&[0xFF, 0xFE]) {
                    let u: Vec<u16> = bytes[2..].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    String::from_utf16_lossy(&u)
                } else if bytes.starts_with(&[0xFE, 0xFF]) {
                    let u: Vec<u16> = bytes[2..].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                    String::from_utf16_lossy(&u)
                } else {
                    String::from_utf8_lossy(&bytes).to_string()
                };
                let first = text.trim_start_matches('\u{FEFF}').lines().next().unwrap_or("").to_string();
                assert!(first.starts_with('#') && first.to_lowercase().contains("synthetic"), "{name}: {first}");
                n += 1;
            }
        }
        assert!(n >= 15, "fixtures found: {n}");
    }

    #[test]
    fn presentmon1_with_dropped() {
        let f = parse_fixture("SYNTHETIC-presentmon1.csv").unwrap();
        assert_eq!(f.format, SourceFormat::PresentMon1);
        assert_eq!(f.delimiter, b',');
        assert_eq!(f.encoding, TextEncoding::Utf8);
        assert_eq!(f.apps.len(), 1);
        let a = &f.apps[0];
        assert_eq!(a.application.as_deref(), Some("SyntheticGame.exe"));
        assert_eq!(a.rows, 20);
        // Two rows explicitly Dropped=1.
        assert_eq!(a.dropped, Dropped::Reported(2));
        let p = series(a, MeasurementKind::PresentInterval);
        assert_eq!(p.frames.len(), 20);
        assert_eq!(p.invalid.total(), 0);
        let d = series(a, MeasurementKind::DisplayInterval);
        // Dropped rows are neither display values, invalid nor unavailable.
        assert_eq!(d.frames.len(), 18);
        assert_eq!(d.unavailable, 0);
        assert_eq!(d.invalid.total(), 0);
        assert_eq!(a.series.len(), 2);
        assert!((a.timestamp_span_s.unwrap() - 0.316_667).abs() < 1e-6);
        assert!(f.check_app(0).is_ok());
        assert_eq!(f.sha256.len(), 64);
        assert_eq!(
            f.sha256,
            ident::hex(
                &Sha256::digest(&std::fs::read(fixture_dir().join("SYNTHETIC-presentmon1.csv")).unwrap()).unwrap()
            )
        );
    }

    #[test]
    fn presentmon2_na_is_unavailable_not_dropped() {
        let f = parse_fixture("SYNTHETIC-presentmon2-na.csv").unwrap();
        assert_eq!(f.format, SourceFormat::PresentMon2);
        let a = &f.apps[0];
        assert_eq!(a.dropped, Dropped::NotReported, "no explicit indicator column");
        assert_eq!(a.series.len(), 3);
        assert_eq!(a.series[0].kind, Some(MeasurementKind::PresentInterval));
        assert_eq!(a.series[1].kind, Some(MeasurementKind::PmFrameTime));
        assert_eq!(a.series[2].kind, Some(MeasurementKind::DisplayInterval));
        let d = series(a, MeasurementKind::DisplayInterval);
        assert_eq!(d.unavailable, 3);
        assert_eq!(d.frames.len(), 9);
        assert_eq!(d.invalid.total(), 0);
        let ft = series(a, MeasurementKind::PmFrameTime);
        assert_eq!(ft.frames.len(), 12);
        assert!(f.check_app(0).is_ok());
    }

    #[test]
    fn capframex_style() {
        let f = parse_fixture("SYNTHETIC-capframex.csv").unwrap();
        assert_eq!(f.format, SourceFormat::CapFrameX);
        assert_eq!(f.apps.len(), 1);
        assert_eq!(f.malformed_rows, 0, "the //Ignore=true line is a comment");
        assert_eq!(f.apps[0].dropped, Dropped::NotReported);
        assert_eq!(f.apps[0].frame_types, vec![("Application".to_string(), 12)]);
        assert_eq!(series(&f.apps[0], MeasurementKind::PresentInterval).frames.len(), 12);
        assert_eq!(f.apps[0].series.len(), 2);
        // TimeInSeconds is read as milliseconds for CapFrameX (verified on the real export).
        let span = f.apps[0].timestamp_span_s.unwrap();
        assert!(span > 0.03 && span < 0.04, "{span}");
        assert!(f.check_app(0).is_ok());
    }

    #[test]
    fn presentmon2_standalone_header() {
        let f = parse_fixture("SYNTHETIC-presentmon2-standalone.csv").unwrap();
        assert_eq!(f.format, SourceFormat::PresentMon2);
        assert_eq!(f.apps.len(), 2);
        let g = &f.apps[0];
        assert_eq!(g.label, "SyntheticGame.exe");
        assert_eq!(g.rows, 12);
        assert_eq!(g.dropped, Dropped::NotReported);
        assert!(g.frame_types.is_empty());
        assert_eq!(g.series.len(), 2, "no FrameTime column");
        assert_eq!(series(g, MeasurementKind::DisplayInterval).unavailable, 1);
        assert_eq!(series(g, MeasurementKind::DisplayInterval).invalid.total(), 0);
        assert!(g.timestamp_span_s.unwrap() > 0.0 && g.timestamp_span_s.unwrap() < 0.1, "TimeInMs is ms");
        assert_eq!(f.apps[1].label, "dwm.exe");
        assert_eq!(f.apps[1].rows, 4);
    }

    #[test]
    fn generated_frames_are_refused_not_mixed() {
        let f = parse_fixture("SYNTHETIC-generated-frames.csv").unwrap();
        assert_eq!(f.apps[0].frame_types, vec![("Application".to_string(), 6), ("SyntheticFrameGen".to_string(), 6)]);
        let e = f.check_app(0).unwrap_err();
        assert!(e.contains("6 × \"SyntheticFrameGen\""), "{e}");
    }

    #[test]
    fn made_up_frame_types_stay_bounded() {
        let mut csv = String::from("Application,ProcessID,SwapChainAddress,PresentRuntime,FrameType,FrameTime\n");
        for i in 0..200 {
            csv += &format!("game.exe,1,0x1,DXGI,{}{i},16.6\n", "x".repeat(500));
        }
        for i in 0..200 {
            csv += &format!("game.exe,1,0x1,DXGI,T{i},16.6\n");
        }
        let f = parse_str(&csv).unwrap();
        let types = &f.apps[0].frame_types;
        assert!(types.len() <= MAX_FRAME_TYPES + 1, "{}", types.len());
        assert!(types.iter().all(|(t, _)| t.len() <= MAX_TYPE_BYTES));
        assert_eq!(types.iter().map(|(_, n)| n).sum::<u64>(), 400, "every row is still counted");
        assert!(f.check_app(0).unwrap_err().len() < 1000);
    }

    #[test]
    fn unsupported_and_missing_columns() {
        let e = parse_fixture("SYNTHETIC-unsupported.csv").unwrap_err().to_string();
        assert!(e.starts_with("Unsupported file"), "{e}");
        assert!(e.contains("Found columns: Date, Score, Player"), "{e}");
        assert!(e.contains("PresentMon 1.x CSV (needs Application, MsBetweenPresents"), "{e}");

        let e = parse_fixture("SYNTHETIC-missing-columns.csv").unwrap_err().to_string();
        assert!(
            e.contains("looks like a PresentMon 1.x CSV but is missing required columns: MsBetweenPresents"),
            "{e}"
        );
        assert!(e.contains("Found columns: Application, ProcessID, TimeInSeconds, MsBetweenDisplayChange"), "{e}");
    }

    #[test]
    fn invalid_values_counted_by_reason() {
        let f = parse_fixture("SYNTHETIC-invalid-values.csv").unwrap();
        let p = series(&f.apps[0], MeasurementKind::PresentInterval);
        assert_eq!(p.invalid, InvalidCounts { non_numeric: 1, non_finite: 2, non_positive: 2, too_large: 1 });
        assert_eq!(p.unavailable, 1);
        assert_eq!(p.frames.len(), 30);
        // 6 of 36 invalid = 16.7 % > 5 %.
        let e = f.check_app(0).unwrap_err();
        assert!(e.contains("16.7 %"), "{e}");
        assert!(e.contains("1 non-numeric, 2 NaN or infinite, 2 zero or negative, 1 over 10,000 ms"), "{e}");
    }

    /// Audit I1: a crafted file can't make Warden hold a huge header, create
    /// unbounded application groups or keep endless labels.
    #[test]
    fn import_limits_on_header_groups_and_labels() {
        let long = format!("Application,MsBetweenPresents,{}\ng.exe,16.6\n", "x".repeat(MAX_HEADER_BYTES as usize));
        let e = parse_str(&long).unwrap_err().to_string();
        assert!(e.contains("longer than 64 KB"), "{e}");

        let mut s = String::from("Application,MsBetweenPresents\n");
        for i in 0..=MAX_GROUPS {
            s.push_str(&format!("app{i}.exe,16.6\n"));
        }
        let e = parse_str(&s).unwrap_err().to_string();
        assert!(e.contains("more than 1000 applications"), "{e}");

        let name = "n".repeat(MAX_LABEL_CHARS * 4);
        let mut s = String::from("Application,MsBetweenPresents\n");
        for _ in 0..40 {
            s.push_str(&format!("{name},16.6\n"));
        }
        let f = parse_str(&s).unwrap();
        assert_eq!(f.apps[0].application.as_deref().map(|a| a.chars().count()), Some(MAX_LABEL_CHARS));
    }

    /// Audit I1: arbitrary bytes never panic the importer; they are refused
    /// or imported, nothing else. A fixed-seed generator, so failures repeat.
    #[test]
    fn garbage_input_never_panics() {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let alphabet = b"Application,MsBetweenPresents;\t\"\r\n#0123456789.-eE NA\xEF\xBB\xBF\xFF\x00";
        for case in 0..400 {
            let len = (next() % 400) as usize;
            let mut bytes: Vec<u8> = (0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
            if case % 2 == 0 {
                bytes.splice(0..0, b"Application,MsBetweenPresents\n".iter().copied());
            }
            let r = std::panic::catch_unwind(|| {
                parse_reader(bytes.as_slice(), "g.csv".into(), bytes.len() as u64, &ImportControl::default())
            });
            assert!(r.is_ok(), "case {case} panicked: {:?}", String::from_utf8_lossy(&bytes));
        }
    }

    #[test]
    fn invalid_under_threshold_imports() {
        // 1 invalid of 40 = 2.5 %.
        let mut s = String::from("# SYNTHETIC\nApplication,MsBetweenPresents\n");
        for _ in 0..39 {
            s.push_str("g.exe,16.6\n");
        }
        s.push_str("g.exe,-1\n");
        let f = parse_str(&s).unwrap();
        assert!(f.check_app(0).is_ok());
        assert_eq!(f.apps[0].series[0].invalid.non_positive, 1);
        // Exactly 5 % passes ("more than 5 %" fails).
        let mut s = String::from("Application,MsBetweenPresents\n");
        for i in 0..20 {
            s.push_str(if i == 0 { "g.exe,abc\n" } else { "g.exe,16.6\n" });
        }
        assert!(parse_str(&s).unwrap().check_app(0).is_ok());
    }

    #[test]
    fn empty_and_header_only() {
        let e = parse_fixture("SYNTHETIC-empty.csv").unwrap_err().to_string();
        assert!(e.contains("empty"), "{e}");
        let e = parse_fixture("SYNTHETIC-header-only.csv").unwrap_err().to_string();
        assert!(e.contains("no data rows"), "{e}");
        assert!(parse_str("").unwrap_err().to_string().contains("empty"));
    }

    #[test]
    fn delimiters() {
        let e = parse_fixture("SYNTHETIC-wrong-delimiter.csv").unwrap_err().to_string();
        assert!(e.starts_with("Unsupported file"), "{e}");
        assert!(e.contains("Application|ProcessID|MsBetweenPresents"), "{e}");
        let f = parse_fixture("SYNTHETIC-semicolon.csv").unwrap();
        assert_eq!(f.delimiter, b';');
        let p = series(&f.apps[0], MeasurementKind::PresentInterval);
        assert_eq!(p.frames.len(), 10);
        assert!((p.frames[0] as f64 - 16.67).abs() < 1e-5, "decimal comma");
        let f = parse_fixture("SYNTHETIC-tab.csv").unwrap();
        assert_eq!(f.delimiter, b'\t');
        assert_eq!(series(&f.apps[0], MeasurementKind::PresentInterval).frames.len(), 10);
        assert_eq!(sniff_delimiter("a,b;c,d"), Some(b','));
        assert_eq!(sniff_delimiter("a;b;c,d"), Some(b';'));
        assert_eq!(sniff_delimiter("\"a,b\";c"), Some(b';'));
        assert_eq!(sniff_delimiter("abc"), None);
    }

    /// A PresentMon file saved again by Excel on a PC that writes decimal
    /// commas: the timestamps are read too, so the run has a capture time.
    #[test]
    fn decimal_commas_are_read_in_timestamps_and_tab_files() {
        for sep in [";", "\t"] {
            let s = "Application|TimeInMs|MsBetweenPresents\ng.exe|2,5|16,5\ng.exe|2002,5|17,5\n".replace('|', sep);
            let mut f = parse_str(&s).unwrap();
            assert_eq!(f.apps[0].series[0].frames, vec![16.5, 17.5], "{sep:?}");
            assert_eq!(f.apps[0].first_t_s, Some(0.0025), "{sep:?}");
            assert_eq!(f.apps[0].timestamp_span_s, Some(2.0), "{sep:?}");
            f.file_name = "PresentMon-2026-12-12T085948.csv".into();
            let (session, _) = crate::bench::take_session(&mut f, 0, crate::ident::Uuid::new_v4().unwrap(), 1).unwrap();
            assert!(session.meta.captured_at.is_some(), "{sep:?}");
        }
    }

    #[test]
    fn encodings() {
        let base = parse_fixture("SYNTHETIC-presentmon1.csv").unwrap();
        for (name, enc) in [
            ("SYNTHETIC-utf8-bom.csv", TextEncoding::Utf8Bom),
            ("SYNTHETIC-utf16le.csv", TextEncoding::Utf16Le),
            ("SYNTHETIC-utf16be.csv", TextEncoding::Utf16Be),
        ] {
            let f = parse_fixture(name).unwrap();
            assert_eq!(f.encoding, enc, "{name}");
            assert_eq!(f.format, SourceFormat::PresentMon1, "{name}");
            assert_eq!(f.apps.len(), 1, "{name}");
            assert_eq!(f.apps[0].series, base.apps[0].series, "{name}: same frames as the UTF-8 original");
            assert_eq!(f.apps[0].application, base.apps[0].application, "{name}");
            assert_eq!(f.apps[0].dropped, base.apps[0].dropped, "{name}");
        }
    }

    #[test]
    fn utf16_decoder_handles_split_units_and_surrogates() {
        // "a😀b" in UTF-16 LE, fed one byte at a time.
        struct OneByte(Vec<u8>, usize);
        impl Read for OneByte {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.1 >= self.0.len() || buf.is_empty() {
                    return Ok(0);
                }
                buf[0] = self.0[self.1];
                self.1 += 1;
                Ok(1)
            }
        }
        let units: Vec<u16> = "a😀b".encode_utf16().collect();
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        let mut d = Utf16ToUtf8::new(OneByte(bytes, 0), false);
        let mut s = String::new();
        d.read_to_string(&mut s).unwrap();
        assert_eq!(s, "a😀b");
        // Lone surrogate + dangling byte.
        let bytes = [0x00, 0xD8, 0x41, 0x00, 0x42];
        let mut d = Utf16ToUtf8::new(&bytes[..], false);
        let mut s = String::new();
        d.read_to_string(&mut s).unwrap();
        assert_eq!(s, "\u{FFFD}A\u{FFFD}");
    }

    #[test]
    fn missing_timestamps() {
        let f = parse_fixture("SYNTHETIC-no-timestamps.csv").unwrap();
        assert_eq!(f.apps[0].timestamp_span_s, None);
        assert_eq!(f.apps[0].dropped, Dropped::NotReported);
        assert!(f.check_app(0).is_ok());
    }

    #[test]
    fn multiple_applications() {
        let f = parse_fixture("SYNTHETIC-multi-app.csv").unwrap();
        let labels: Vec<&str> = f.apps.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, vec!["SyntheticGame.exe", "dwm.exe", "Overlay.exe (PID 300)", "Overlay.exe (PID 301)"]);
        assert_eq!(f.apps[0].rows, 12);
        assert_eq!(f.apps[1].rows, 4);
        for i in 0..f.apps.len() {
            assert!(f.check_app(i).is_ok(), "{i}");
        }
        assert!(f.check_app(9).is_err());
    }

    #[test]
    fn truncated_last_line() {
        let f = parse_fixture("SYNTHETIC-truncated.csv").unwrap();
        assert_eq!(f.malformed_rows, 1);
        // Every row broken: said, instead of a missing application.
        let e = parse_str("Application,ProcessID,MsBetweenPresents\na\nb\n").unwrap().check_app(0).unwrap_err();
        assert!(e.contains("as many columns as its header"), "{e}");
        assert_eq!(f.data_rows, 25);
        assert_eq!(series(&f.apps[0], MeasurementKind::PresentInterval).frames.len(), 24);
        assert!(f.check_app(0).is_ok(), "1 of 25 rows is under 5 %");
    }

    #[test]
    fn duplicate_columns_rejected() {
        let e = parse_fixture("SYNTHETIC-duplicate-columns.csv").unwrap_err().to_string();
        assert!(e.contains("\"MsBetweenPresents\" appears 2 times"), "{e}");
    }

    #[test]
    fn duplicate_file_has_same_digest() {
        let a = parse_fixture("SYNTHETIC-duplicate.csv").unwrap();
        let b = parse_fixture("SYNTHETIC-presentmon1.csv").unwrap();
        assert_eq!(a.sha256, b.sha256, "byte-identical copy");
        assert_ne!(a.file_name, b.file_name);
    }

    #[test]
    fn comments_blank_lines_quotes_and_case() {
        let s = "# SYNTHETIC test\n\n# another comment\nAPPLICATION,\"MsBetweenPresents\",msbetweendisplaychange\n\"My, Game.exe\",16.5,NA\n# mid comment\n\n\"My, Game.exe\",17.5,16.0\n";
        let f = parse_str(s).unwrap();
        assert_eq!(f.apps.len(), 1);
        assert_eq!(f.apps[0].application.as_deref(), Some("My, Game.exe"));
        assert_eq!(f.apps[0].series[0].frames, vec![16.5, 17.5]);
        assert_eq!(f.apps[0].series[1].frames, vec![16.0]);
        assert_eq!(f.apps[0].series[1].unavailable, 1);
        assert_eq!(f.data_rows, 2);
    }

    #[test]
    fn cells() {
        assert_eq!(parse_cell(b" 16.5 ", false), Cell::Value(16.5));
        assert_eq!(parse_cell(b"NA", false), Cell::Unavailable);
        assert_eq!(parse_cell(b"n/a", false), Cell::Unavailable);
        assert_eq!(parse_cell(b"", false), Cell::Unavailable);
        assert_eq!(parse_cell(b"abc", false), Cell::NonNumeric);
        assert_eq!(parse_cell(b"16,5", false), Cell::NonNumeric);
        assert_eq!(parse_cell(b"16,5", true), Cell::Value(16.5));
        assert_eq!(parse_cell(b"NaN", false), Cell::NonFinite);
        assert_eq!(parse_cell(b"inf", false), Cell::NonFinite);
        assert_eq!(parse_cell(b"-inf", false), Cell::NonFinite);
        assert_eq!(parse_cell(b"0", false), Cell::NonPositive);
        assert_eq!(parse_cell(b"-3", false), Cell::NonPositive);
        assert_eq!(parse_cell(b"10000", false), Cell::Value(10_000.0));
        assert_eq!(parse_cell(b"10000.001", false), Cell::TooLarge);
        assert_eq!(parse_cell(&[0xFF, 0xFE], false), Cell::NonNumeric);
    }

    #[test]
    fn cancel_stops_reading() {
        let ctl = ImportControl::default();
        ctl.cancel();
        let s = "Application,MsBetweenPresents\ng.exe,16\ng.exe,16\n";
        let r = parse_reader(s.as_bytes(), "x".into(), s.len() as u64, &ctl);
        assert_eq!(r.unwrap_err(), ParseError::Cancelled);
    }

    #[test]
    fn progress_reports_bytes() {
        let ctl = ImportControl::default();
        let f = parse_file(&fixture_dir().join("SYNTHETIC-presentmon1.csv"), &ctl).unwrap();
        assert_eq!(ctl.bytes_read.load(Ordering::Relaxed), f.file_size);
        assert_eq!(ctl.total_bytes.load(Ordering::Relaxed), f.file_size);
    }
}

/// Property tests (security review before 1.0): any file a user imports gives
/// a result or an error, never a panic.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    const PM1: &str = "Application,ProcessID,SwapChainAddress,Runtime,SyncInterval,PresentFlags,AllowsTearing,\
PresentMode,Dropped,TimeInSeconds,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,MsUntilRenderComplete,\
MsUntilDisplayed";
    const PM2: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,SyncInterval,PresentFlags,AllowsTearing,\
PresentMode,TimeInMs,MsBetweenSimulationStart,MsBetweenPresents,MsBetweenDisplayChange,MsInPresentAPI,\
MsRenderPresentLatency,MsUntilDisplayed,CPUStartTimeInMs,MsBetweenAppStart,MsCPUBusy,MsCPUWait,MsGPULatency,\
MsGPUTime,MsGPUBusy,MsGPUWait";

    fn parse_bytes(b: &[u8]) -> Result<ParsedFile, ParseError> {
        parse_reader(b, "t.csv".into(), b.len() as u64, &ImportControl::default())
    }

    /// One CSV cell: mostly numbers (some extreme), sometimes text, quotes or nothing.
    fn cell() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => (0.0f64..100.0).prop_map(|v| format!("{v:.4}")),
            1 => any::<f64>().prop_map(|v| v.to_string()),
            1 => prop_oneof![Just("NA"), Just(""), Just("NaN"), Just("inf"), Just("-0"), Just("1e999"), Just("0x10"),
                             Just("1,5"), Just("\"a,\"\"b\""), Just("\""), Just("SyntheticGame.exe")]
                .prop_map(String::from),
            1 => proptest::string::string_regex("[ -~]{0,8}").unwrap(),
        ]
    }

    /// A header PresentMon writes, then rows with random cell counts and values.
    fn csv() -> impl Strategy<Value = String> {
        let rows = |n: usize| {
            proptest::collection::vec(
                prop_oneof![3 => proptest::collection::vec(cell(), n), 1 => proptest::collection::vec(cell(), 0..n + 3)],
                0..40,
            )
        };
        (
            prop_oneof![Just(PM1), Just(PM2)],
            prop_oneof![2 => Just(","), 1 => Just(";"), 1 => Just("\t")],
            prop_oneof![Just("\n"), Just("\r\n")],
        )
            .prop_flat_map(move |(header, sep, nl)| {
                (Just(header), Just(sep), Just(nl), rows(header.split(',').count()))
            })
            .prop_map(|(header, sep, nl, rows)| {
                let mut s = header.replace(',', sep);
                for row in rows {
                    s += nl;
                    s += &row.join(sep);
                }
                s
            })
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(256))]

        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
            if let Ok(p) = parse_bytes(&bytes) {
                prop_assert_eq!(p.file_size, bytes.len() as u64);
            }
        }

        /// A PresentMon header with damaged rows: a result or an error; a
        /// result covers the whole file and counts every row it skipped.
        #[test]
        fn damaged_presentmon_rows_never_panic(text in csv()) {
            if let Ok(p) = parse_bytes(text.as_bytes()) {
                prop_assert_eq!(p.file_size, text.len() as u64);
                prop_assert_eq!(p.sha256.len(), 64);
            }
        }

        /// The same with random bytes spliced in (invalid UTF-8, NULs, stray quotes).
        #[test]
        fn spliced_bytes_never_panic(
            text in csv(),
            at in any::<proptest::sample::Index>(),
            junk in proptest::collection::vec(any::<u8>(), 1..16),
        ) {
            let mut b = text.into_bytes();
            let i = at.index(b.len() + 1);
            b.splice(i..i, junk);
            let _ = parse_bytes(&b);
        }

        #[test]
        fn any_cell_parses_or_is_invalid(raw in proptest::collection::vec(any::<u8>(), 0..32), comma in any::<bool>()) {
            let _ = parse_cell(&raw, comma);
        }

        #[test]
        fn any_header_line_is_sniffed_or_not(line in "(?s).{0,200}") {
            let _ = sniff_delimiter(&line);
        }
    }
}
