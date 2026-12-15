//! Markdown + CSV export of a comparison. Pure: builds
//! strings; writing the file goes through the existing save dialog helper.
//!
//! The same formatting functions are used on screen, so the exports carry the
//! same values, labels, warnings and notes as the Compare card.

use std::fmt::Write as _;

use super::compare::{
    self, Comparison, DiffOutcome, GroupValue, PairChanges, Unit, Variation, Verdict, CHANGES_CAVEAT, CHANGES_HEADING,
    CHANGES_HISTORY_LIMITS, METRICS,
};
use super::model::Avail;

/// Report title (Markdown heading).
pub const REPORT_TITLE: &str = "Warden benchmark comparison";
/// Shown under the title.
pub const REPORT_INTRO: &str = "Warden only reads CSV files you exported yourself. It never launches, controls or \
     watches PresentMon, CapFrameX or your games.";

/// When the report was made and how to show times.
#[derive(Clone, Copy, Debug)]
pub struct ReportContext {
    /// Unix seconds.
    pub generated_at: u64,
    /// Local offset from UTC, seconds.
    pub utc_offset_secs: i64,
}

impl ReportContext {
    #[cfg(test)]
    pub fn utc(generated_at: u64) -> ReportContext {
        ReportContext { generated_at, utc_offset_secs: 0 }
    }
}

// ---------------------------------------------------------------------------
// Shared formatting (screen and exports)
// ---------------------------------------------------------------------------

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// "2026-12-12 14:03 (UTC+01:00)".
pub fn format_time(secs: u64, offset_secs: i64) -> String {
    let t = secs as i64 + offset_secs;
    let (y, mo, d) = civil_from_days(t.div_euclid(86_400));
    let rem = t.rem_euclid(86_400);
    let sign = if offset_secs < 0 { '-' } else { '+' };
    let off = offset_secs.unsigned_abs();
    format!(
        "{y:04}-{mo:02}-{d:02} {:02}:{:02} (UTC{sign}{:02}:{:02})",
        rem / 3600,
        rem % 3600 / 60,
        off / 3600,
        off % 3600 / 60
    )
}

/// Number rounded for display, without a "-0.0".
pub fn num(unit: Unit, v: f64) -> String {
    let s = format!("{v:.*}", unit.decimals());
    if s.trim_start_matches('-').chars().all(|c| c == '0' || c == '.') {
        s.trim_start_matches('-').to_string()
    } else {
        s
    }
}

/// "123.4 FPS" / "16.67 ms".
pub fn fmt_value(unit: Unit, v: f64) -> String {
    format!("{} {}", num(unit, v), unit.suffix())
}

/// A value or "Unavailable: reason" (never 0).
pub fn fmt_avail(unit: Unit, v: &Avail<f64>) -> String {
    match v {
        Avail::Value(x) => fmt_value(unit, *x),
        Avail::Unavailable(why) => format!("Unavailable: {why}"),
    }
}

/// Group value plus its min–max range when there is one.
pub fn fmt_group_value(unit: Unit, g: &GroupValue) -> String {
    match (&g.value, g.range) {
        (Avail::Value(_), Some((lo, hi))) => {
            let cv = g.cv_pct.map(|c| format!(", ±{c:.1}% run-to-run")).unwrap_or_default();
            format!("{} (range {}–{}, {} runs{cv})", fmt_avail(unit, &g.value), num(unit, lo), num(unit, hi), g.runs)
        }
        (Avail::Value(_), None) if g.runs > 1 => format!("{} (mean of {} runs)", fmt_avail(unit, &g.value), g.runs),
        _ => fmt_avail(unit, &g.value),
    }
}

fn signed(unit: Unit, v: f64) -> String {
    let s = num(unit, v);
    if s.starts_with('-') || s.chars().all(|c| c == '0' || c == '.') {
        s
    } else {
        format!("+{s}")
    }
}

/// Absolute difference ("+25.0 FPS"), or "n/a" when not compared.
pub fn fmt_abs(unit: Unit, d: &DiffOutcome) -> String {
    match d {
        DiffOutcome::Value { abs, .. } => format!("{} {}", signed(unit, *abs), unit.suffix()),
        DiffOutcome::Unavailable(_) => "n/a".into(),
    }
}

/// Percentage difference ("+25.0%"), or "n/a" when there is none: not
/// compared, a baseline of exactly 0, or no change at display precision.
pub fn fmt_pct(d: &DiffOutcome) -> String {
    pct_num(d).map(|p| format!("{p}%")).unwrap_or_else(|| "n/a".into())
}

/// Signed percentage number ("+25.0") shared by screen and CSV, or None.
fn pct_num(d: &DiffOutcome) -> Option<String> {
    match d {
        DiffOutcome::Value { pct: Some(p), verdict, .. } if *verdict != Verdict::NoChange => {
            Some(signed(Unit::Fps, *p))
        }
        _ => None,
    }
}

pub fn verdict_text(v: Verdict) -> &'static str {
    match v {
        Verdict::Better => "better",
        Verdict::Worse => "worse",
        Verdict::NoChange => "no change",
    }
}

pub fn variation_text(v: Variation) -> Option<&'static str> {
    match v {
        Variation::NotEstimated => None,
        Variation::Within => Some(compare::WITHIN_VARIATION),
        Variation::Overlap => Some(compare::RANGES_OVERLAP),
        Variation::Separate => Some(compare::RANGES_SEPARATE),
    }
}

/// "better · within your run-to-run variation", or "not compared: reason".
/// The word is always there, so the result never relies on colour alone.
pub fn result_text(d: &DiffOutcome) -> String {
    match d {
        DiffOutcome::Value { verdict, variation, .. } => {
            let mut s = verdict_text(*verdict).to_string();
            if let Some(v) = variation_text(*variation) {
                s.push_str(" · ");
                s.push_str(v);
            }
            s
        }
        DiffOutcome::Unavailable(why) => format!("not compared (unavailable: {why})"),
    }
}

/// Session time line: capture time if known, else import time.
pub fn run_time_text(r: &compare::RunInfo, offset: i64) -> String {
    match r.captured_at {
        Some(t) => format!("captured {}", format_time(t, offset)),
        None => format!("imported {} (capture time not recorded)", format_time(r.imported_at, offset)),
    }
}

/// Window line of a pair's history section, with its length.
pub fn window_text(c: &Comparison, p: &PairChanges, offset: i64) -> String {
    format!(
        "\"{}\" vs baseline \"{}\": {} to {} ({}{})",
        c.groups[p.group].label,
        c.groups[c.baseline].label,
        format_time(p.from, offset),
        format_time(p.to, offset),
        compare::fmt_span(p.length_secs()),
        if p.uses_import_time { ", between import times" } else { "" }
    )
}

/// One history event line.
pub fn event_text(e: &compare::ChangeEvent, offset: i64) -> String {
    let what = if e.undone {
        "Undone"
    } else if e.outside {
        "Outside Warden"
    } else {
        "Applied"
    };
    format!("{} · {what}: {}. {}", format_time(e.at, offset), e.name, e.detail)
}

/// Intro to the setup differences of a pair.
pub const SETUP_INTRO: &str = "Windows settings differed between these runs (read when each run was imported):";
/// When some run's setup isn't known.
pub const SETUP_PARTIAL: &str =
    "The setup isn't known for every run: sessions imported with an older version of Warden, or imported more \
     than two hours after capture, aren't compared.";

/// Lines describing how the setup differed between the baseline and group `p.group`.
pub fn setup_lines(c: &Comparison, p: &compare::PairChanges) -> Vec<String> {
    let base = &c.groups[c.baseline].label;
    let other = &c.groups[p.group].label;
    p.setup.iter().map(|d| format!("{}: {} in {base}, {} in {other}.", d.setting, d.baseline, d.compared)).collect()
}

/// Group a run belongs to.
pub fn group_of(c: &Comparison, run: usize) -> &str {
    c.groups.iter().find(|g| g.runs.contains(&run)).map(|g| g.label.as_str()).unwrap_or("")
}

// ---------------------------------------------------------------------------
// Escaping
// ---------------------------------------------------------------------------

/// Inline Markdown text: line breaks become " / ", and characters with a
/// Markdown meaning (including table pipes) are backslash-escaped.
pub fn md_text(s: &str) -> String {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let s = s.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" / ");
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        if matches!(c, '\\' | '|' | '*' | '_' | '`' | '[' | ']' | '<' | '>' | '#' | '~' | '!') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// One CSV field (RFC 4180): quoted when it contains a comma, quote, line
/// break or leading/trailing space; quotes are doubled. Text that a
/// spreadsheet would run as a formula (= + - @ tab CR, also after leading
/// spaces, audit V3) gets a leading apostrophe; plain numbers are left as
/// they are.
pub fn csv_field(s: &str) -> String {
    let is_number = s.parse::<f64>().is_ok();
    let mut v = String::with_capacity(s.len() + 2);
    let formula =
        s.starts_with(['\t', '\r']) || s.trim_start_matches([' ', '\t', '\r', '\n']).starts_with(['=', '+', '-', '@']);
    if !is_number && formula {
        v.push('\'');
    }
    v.push_str(s);
    if v.contains([',', '"', '\n', '\r']) || v.starts_with(' ') || v.ends_with(' ') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

fn csv_line(out: &mut String, fields: &[&str]) {
    let line: Vec<String> = fields.iter().map(|f| csv_field(f)).collect();
    out.push_str(&line.join(","));
    out.push_str("\r\n");
}

fn md_row(out: &mut String, cells: &[String]) {
    out.push('|');
    for c in cells {
        out.push(' ');
        out.push_str(c);
        out.push_str(" |");
    }
    out.push('\n');
}

fn md_header(out: &mut String, cells: &[String]) {
    md_row(out, cells);
    md_row(out, &vec!["---".to_string(); cells.len()]);
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

pub fn markdown(c: &Comparison, ctx: &ReportContext) -> String {
    let off = ctx.utc_offset_secs;
    let mut o = String::new();
    let _ = writeln!(o, "# {REPORT_TITLE}\n");
    let _ = writeln!(o, "Generated {}. {REPORT_INTRO}\n", format_time(ctx.generated_at, off));
    let _ = writeln!(o, "Baseline: **{}**\n", md_text(&c.groups[c.baseline].label));

    // Sessions.
    let _ = writeln!(o, "## Sessions\n");
    md_header(&mut o, &["Session", "Group", "Application", "Source", "Time", "Game", "Notes"].map(String::from));
    for (i, r) in c.runs.iter().enumerate() {
        md_row(
            &mut o,
            &[
                md_text(&r.label),
                md_text(group_of(c, i)),
                md_text(r.application.as_deref().unwrap_or("not recorded")),
                md_text(r.format.label()),
                md_text(&run_time_text(r, off)),
                md_text(&r.game),
                md_text(&r.notes),
            ],
        );
    }
    o.push('\n');

    // Warnings and notes.
    let _ = writeln!(o, "## Warnings\n");
    if c.warnings.is_empty() {
        let _ = writeln!(o, "No warnings.\n");
    } else {
        for w in &c.warnings {
            let _ = writeln!(o, "- Warning: {}", md_text(&w.text));
        }
        o.push('\n');
    }
    let _ = writeln!(o, "## Notes\n");
    for n in &c.notes {
        let _ = writeln!(o, "- {}", md_text(n));
    }
    o.push('\n');

    if !c.not_comparable.is_empty() {
        let _ = writeln!(o, "## Not comparable\n");
        for n in &c.not_comparable {
            let names = |idx: &[usize]| idx.iter().map(|&i| format!("\"{}\"", c.runs[i].label)).collect::<Vec<_>>();
            let _ = writeln!(
                o,
                "- {}",
                md_text(&format!(
                    "{} ({}): only in {}; missing in {}",
                    n.kind.label(),
                    n.kind.column(),
                    names(&n.present_in).join(", "),
                    names(&n.missing_in).join(", ")
                ))
            );
        }
        o.push('\n');
    }

    // Differences.
    if c.has_differences() {
        let base = &c.groups[c.baseline].label;
        for t in &c.tables {
            let _ = writeln!(o, "## Differences · {}\n", md_text(t.kind.label()));
            for g in 0..c.groups.len() {
                if g == c.baseline {
                    continue;
                }
                let _ = writeln!(o, "### {} vs baseline {}\n", md_text(&c.groups[g].label), md_text(base));
                md_header(
                    &mut o,
                    &[
                        "Metric".to_string(),
                        format!("Baseline: {}", md_text(base)),
                        md_text(&c.groups[g].label),
                        "Difference".into(),
                        "Change".into(),
                        "Result".into(),
                    ],
                );
                for row in &t.rows {
                    let d = compare::def(row.metric);
                    let Some((_, out)) = row.diffs.iter().find(|(x, _)| *x == g) else { continue };
                    md_row(
                        &mut o,
                        &[
                            md_text(&format!("{} · {}", d.name, t.kind.label())),
                            md_text(&fmt_group_value(d.unit, &row.values[c.baseline])),
                            md_text(&fmt_group_value(d.unit, &row.values[g])),
                            md_text(&fmt_abs(d.unit, out)),
                            md_text(&fmt_pct(out)),
                            md_text(&result_text(out)),
                        ],
                    );
                }
                o.push('\n');
            }
        }
    } else {
        let _ = writeln!(o, "## Differences\n\nNone calculated: {}\n", md_text(compare::W_NO_COMMON_KIND));
    }

    // Per-run values.
    let _ = writeln!(o, "## Per-run values (side by side)\n");
    let kinds = {
        let mut k: Vec<_> = c.run_values.iter().map(|v| v.kind).collect();
        k.sort_by_key(|k| k.preference());
        k.dedup();
        k
    };
    for kind in kinds {
        let cols: Vec<&compare::RunValues> = c.run_values.iter().filter(|v| v.kind == kind).collect();
        let _ = writeln!(o, "### {}\n", md_text(kind.label()));
        let mut head = vec!["Metric".to_string()];
        head.extend(cols.iter().map(|v| md_text(&c.runs[v.run].label)));
        md_header(&mut o, &head);
        let mut frames = vec!["Frames".to_string()];
        frames.extend(cols.iter().map(|v| v.frames.to_string()));
        md_row(&mut o, &frames);
        let mut dur = vec!["Duration (Σ frame times)".to_string()];
        dur.extend(cols.iter().map(|v| format!("{:.2} s", v.duration_s)));
        md_row(&mut o, &dur);
        for (mi, d) in METRICS.iter().enumerate() {
            let mut r = vec![md_text(d.name)];
            r.extend(cols.iter().map(|v| md_text(&fmt_avail(d.unit, &v.values[mi]))));
            md_row(&mut o, &r);
        }
        o.push('\n');
    }

    // Verdict (Before/After comparisons only).
    if c.groups.len() == 2 {
        for (i, p) in c.changes.iter().enumerate() {
            let v = crate::bench::verdict::judge(c, i);
            let _ = writeln!(o, "## Verdict: {}\n", md_text(&c.groups[p.group].label));
            let _ = writeln!(o, "**{}.** {}\n", v.outcome.label(), md_text(&v.headline));
            if let Some(ch) = &v.change {
                let _ = writeln!(o, "Change under test: {}\n", md_text(ch));
            }
            for l in v.reasons.iter().chain(&v.measurements).chain(&v.confounders) {
                let _ = writeln!(o, "- {}", md_text(l));
            }
            for l in &v.caveats {
                let _ = writeln!(o, "- Note: {}", md_text(l));
            }
            o.push('\n');
        }
    }

    // Configuration association.
    let _ = writeln!(o, "## {CHANGES_HEADING}\n");
    let _ = writeln!(o, "{}\n", md_text(CHANGES_CAVEAT));
    let _ = writeln!(o, "{}\n", md_text(CHANGES_HISTORY_LIMITS));
    for p in &c.changes {
        let _ = writeln!(o, "### {}\n", md_text(&window_text(c, p, off)));
        for n in p.notes() {
            let _ = writeln!(o, "- Note: {}", md_text(n));
        }
        if p.events.is_empty() {
            let _ = writeln!(o, "- {}", md_text(p.empty_text()));
        }
        for e in &p.events {
            let _ = writeln!(o, "- {}", md_text(&event_text(e, off)));
        }
        if !p.setup.is_empty() {
            let _ = writeln!(o, "\n{}\n", md_text(SETUP_INTRO));
            for l in setup_lines(c, p) {
                let _ = writeln!(o, "- {}", md_text(&l));
            }
        } else if p.setup_partial {
            let _ = writeln!(o, "- Note: {}", md_text(SETUP_PARTIAL));
        }
        o.push('\n');
    }
    o
}

// ---------------------------------------------------------------------------
// CSV (one record per line; `record` says what the line holds)
// ---------------------------------------------------------------------------

pub const CSV_HEADER: [&str; 19] = [
    "record",
    "session",
    "group",
    "baseline_group",
    "kind",
    "metric",
    "unit",
    "baseline_value",
    "baseline_min",
    "baseline_max",
    "baseline_runs",
    "value",
    "min",
    "max",
    "runs",
    "difference",
    "difference_pct",
    "result",
    "text",
];

#[derive(Default)]
struct Rec<'a> {
    record: &'a str,
    session: String,
    group: String,
    baseline_group: String,
    kind: String,
    metric: String,
    unit: String,
    baseline_value: String,
    baseline_min: String,
    baseline_max: String,
    baseline_runs: String,
    value: String,
    min: String,
    max: String,
    runs: String,
    difference: String,
    difference_pct: String,
    result: String,
    text: String,
}

impl Rec<'_> {
    fn write(&self, out: &mut String) {
        csv_line(
            out,
            &[
                self.record,
                &self.session,
                &self.group,
                &self.baseline_group,
                &self.kind,
                &self.metric,
                &self.unit,
                &self.baseline_value,
                &self.baseline_min,
                &self.baseline_max,
                &self.baseline_runs,
                &self.value,
                &self.min,
                &self.max,
                &self.runs,
                &self.difference,
                &self.difference_pct,
                &self.result,
                &self.text,
            ],
        );
    }
}

fn avail_num(unit: Unit, v: &Avail<f64>) -> (String, String) {
    match v {
        Avail::Value(x) => (num(unit, *x), String::new()),
        Avail::Unavailable(why) => (String::new(), format!("Unavailable: {why}")),
    }
}

fn range_nums(unit: Unit, g: &GroupValue) -> (String, String) {
    g.range.map(|(a, b)| (num(unit, a), num(unit, b))).unwrap_or_default()
}

pub fn csv(c: &Comparison, ctx: &ReportContext) -> String {
    let off = ctx.utc_offset_secs;
    let mut o = String::new();
    csv_line(&mut o, &CSV_HEADER);
    let base = c.groups[c.baseline].label.clone();
    Rec {
        record: "report",
        text: format!("{REPORT_TITLE}, generated {}. {REPORT_INTRO}", format_time(ctx.generated_at, off)),
        baseline_group: base.clone(),
        ..Default::default()
    }
    .write(&mut o);
    for (i, r) in c.runs.iter().enumerate() {
        Rec {
            record: "session",
            session: r.label.clone(),
            group: group_of(c, i).into(),
            text: format!(
                "session id: {}; application: {}; source: {}; {}; game: {}; notes: {}",
                r.id,
                r.application.as_deref().unwrap_or("not recorded"),
                r.format.label(),
                run_time_text(r, off),
                if r.game.is_empty() { "n/a" } else { &r.game },
                if r.notes.is_empty() { "n/a" } else { &r.notes },
            ),
            ..Default::default()
        }
        .write(&mut o);
    }
    for w in &c.warnings {
        Rec { record: "warning", text: w.text.clone(), ..Default::default() }.write(&mut o);
    }
    for n in &c.notes {
        Rec { record: "note", text: (*n).into(), ..Default::default() }.write(&mut o);
    }
    for n in &c.not_comparable {
        let names = |idx: &[usize]| idx.iter().map(|&i| format!("\"{}\"", c.runs[i].label)).collect::<Vec<_>>();
        Rec {
            record: "not_comparable",
            kind: n.kind.label().into(),
            text: format!(
                "only in {}; missing in {}",
                names(&n.present_in).join(", "),
                names(&n.missing_in).join(", ")
            ),
            ..Default::default()
        }
        .write(&mut o);
    }
    if !c.has_differences() {
        Rec {
            record: "difference",
            text: format!("None calculated: {}", compare::W_NO_COMMON_KIND),
            ..Default::default()
        }
        .write(&mut o);
    }
    for t in &c.tables {
        for row in &t.rows {
            let d = compare::def(row.metric);
            let bv = &row.values[c.baseline];
            let (b_val, b_why) = avail_num(d.unit, &bv.value);
            let (b_min, b_max) = range_nums(d.unit, bv);
            for (g, out) in &row.diffs {
                let gv = &row.values[*g];
                let (val, why) = avail_num(d.unit, &gv.value);
                let (min, max) = range_nums(d.unit, gv);
                let (difference, difference_pct) = match out {
                    DiffOutcome::Value { abs, .. } => (
                        num(d.unit, *abs),
                        pct_num(out).map(|p| p.trim_start_matches('+').to_string()).unwrap_or_default(),
                    ),
                    DiffOutcome::Unavailable(_) => (String::new(), String::new()),
                };
                let text = [b_why.as_str(), why.as_str()]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join("; ");
                Rec {
                    record: "difference",
                    group: c.groups[*g].label.clone(),
                    baseline_group: base.clone(),
                    kind: t.kind.label().into(),
                    metric: d.name.into(),
                    unit: d.unit.suffix().into(),
                    baseline_value: b_val.clone(),
                    baseline_min: b_min.clone(),
                    baseline_max: b_max.clone(),
                    baseline_runs: bv.runs.to_string(),
                    value: val,
                    min,
                    max,
                    runs: gv.runs.to_string(),
                    difference,
                    difference_pct,
                    result: result_text(out),
                    text,
                    ..Default::default()
                }
                .write(&mut o);
            }
        }
    }
    for v in &c.run_values {
        let session = c.runs[v.run].label.clone();
        let kind = v.kind.label().to_string();
        let mut rec = |metric: &str, unit: &str, value: String, text: String| {
            Rec {
                record: "run_value",
                session: session.clone(),
                group: group_of(c, v.run).into(),
                kind: kind.clone(),
                metric: metric.into(),
                unit: unit.into(),
                value,
                text,
                ..Default::default()
            }
            .write(&mut o)
        };
        rec("Frames", "", v.frames.to_string(), String::new());
        rec("Duration (Σ frame times)", "s", format!("{:.2}", v.duration_s), String::new());
        for (mi, d) in METRICS.iter().enumerate() {
            let (val, why) = avail_num(d.unit, &v.values[mi]);
            rec(d.name, d.unit.suffix(), val, why);
        }
    }
    Rec { record: "changes_caveat", text: format!("{CHANGES_HEADING}: {CHANGES_CAVEAT}"), ..Default::default() }
        .write(&mut o);
    Rec { record: "changes_caveat", text: CHANGES_HISTORY_LIMITS.into(), ..Default::default() }.write(&mut o);
    for p in &c.changes {
        let group = c.groups[p.group].label.clone();
        Rec {
            record: "changes_window",
            group: group.clone(),
            baseline_group: base.clone(),
            text: window_text(c, p, off),
            ..Default::default()
        }
        .write(&mut o);
        for n in p.notes() {
            Rec { record: "changes_note", group: group.clone(), text: n.into(), ..Default::default() }.write(&mut o);
        }
        if p.events.is_empty() {
            Rec { record: "change", group: group.clone(), text: p.empty_text().into(), ..Default::default() }
                .write(&mut o);
        }
        for e in &p.events {
            Rec { record: "change", group: group.clone(), text: event_text(e, off), ..Default::default() }
                .write(&mut o);
        }
    }
    o
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::compare::tests::{run, singles};
    use crate::bench::compare::{compare, GroupSpec, HistoryItem};
    use crate::bench::model::MeasurementKind::{DisplayInterval, PresentInterval};
    use crate::bench::model::SourceFormat;

    /// Minimal RFC 4180 reader, to check that the CSV round-trips.
    fn parse_csv(s: &str) -> Vec<Vec<String>> {
        let mut rows = Vec::new();
        let mut row = Vec::new();
        let mut field = String::new();
        let mut quoted = false;
        let mut chars = s.chars().peekable();
        while let Some(ch) = chars.next() {
            match (quoted, ch) {
                (true, '"') if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                (true, '"') => quoted = false,
                (true, c) => field.push(c),
                (false, '"') => quoted = true,
                (false, ',') => row.push(std::mem::take(&mut field)),
                (false, '\r') => {}
                (false, '\n') => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                (false, c) => field.push(c),
            }
        }
        rows
    }

    /// Pipes that are not escaped.
    fn bare_pipes(line: &str) -> usize {
        let mut n = 0;
        let mut esc = false;
        for c in line.chars() {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '|' {
                n += 1;
            }
        }
        n
    }

    fn nasty_comparison() -> Comparison {
        let mut a = run(
            "Before | \"quoted\", run\n2nd line",
            "Game.exe",
            SourceFormat::PresentMon1,
            &[(PresentInterval, 10.0, 3_000), (DisplayInterval, 10.0, 3_000)],
        );
        a.notes = "=SUM(A1)\r\nline *two* | x".into();
        a.game = "-dash game".into();
        let b = run("=HYPERLINK(\"x\"), v2", "Other.exe", SourceFormat::CapFrameX, &[(PresentInterval, 8.0, 12_000)]);
        let history = vec![HistoryItem {
            timestamp: 1_000,
            restored_at: None,
            name: "Game Mode | on".into(),
            original: "Off".into(),
            new_value: "On".into(),
            since: None,
            note: None,
        }];
        compare(&[a, b], &singles(2), 0, &history).unwrap()
    }

    #[test]
    fn escaping_rules() {
        assert_eq!(md_text("a|b"), "a\\|b");
        assert_eq!(md_text("x\r\ny\nz\r"), "x / y / z");
        assert_eq!(md_text("*b* _i_ `c` [l](u) <h> #"), "\\*b\\* \\_i\\_ \\`c\\` \\[l\\](u) \\<h\\> \\#");
        assert_eq!(md_text("back\\slash"), "back\\\\slash");
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("l1\nl2"), "\"l1\nl2\"");
        assert_eq!(csv_field("l1\r\nl2"), "\"l1\r\nl2\"");
        assert_eq!(csv_field(" pad"), "\" pad\"");
        assert_eq!(csv_field("=1+1"), "'=1+1");
        assert_eq!(csv_field("-dash"), "'-dash");
        // Audit V3: spreadsheets skip leading spaces before a formula.
        assert_eq!(csv_field("  =1+1"), "'  =1+1");
        assert_eq!(csv_field(" @SUM(A1)"), "' @SUM(A1)");
        assert_eq!(csv_field("\n=cmd"), "\"'\n=cmd\"");
        assert_eq!(csv_field("@x"), "'@x");
        assert_eq!(csv_field("-2.50"), "-2.50", "numbers are left alone");
        assert_eq!(csv_field("+25.0"), "+25.0");
        assert_eq!(csv_field(""), "");
    }

    #[test]
    fn markdown_tables_survive_hostile_titles_and_carry_every_warning() {
        let c = nasty_comparison();
        let md = markdown(&c, &ReportContext::utc(0));
        // Every table row keeps its column count: no stray pipes or line breaks.
        let mut in_table = None;
        for line in md.lines() {
            if line.starts_with('|') {
                let n = bare_pipes(line);
                match in_table {
                    None => in_table = Some(n),
                    Some(m) => assert_eq!(n, m, "{line}"),
                }
            } else {
                in_table = None;
            }
        }
        assert!(md.contains("Before \\| \"quoted\", run / 2nd line"), "{md}");
        assert!(md.contains("=SUM(A1) / line \\*two\\* \\| x"));
        // Every warning and note appears, with its fixed wording.
        assert!(!c.warnings.is_empty());
        for w in &c.warnings {
            assert!(md.contains(&format!("- Warning: {}", md_text(&w.text))), "{}", w.text);
        }
        for n in &c.notes {
            assert!(md.contains(&md_text(n)), "{n}");
        }
        assert!(md.contains(&md_text(compare::NOTE_SINGLE_RUN)));
        assert!(md.contains(&format!("## {CHANGES_HEADING}")));
        assert!(md.contains(&md_text(CHANGES_CAVEAT)));
        assert!(md.contains(&md_text(compare::CHANGES_IMPORT_TIME)));
        assert!(md.contains(&md_text(CHANGES_HISTORY_LIMITS)));
        assert!(md.contains("(0 s, between import times)"), "window length is shown");
        assert!(md.contains("Game Mode \\| on"));
        assert!(md.contains("Unavailable: needs ≥ 10,000 frames, has 3,000"));
        assert!(md.contains("not compared (unavailable: needs ≥ 10,000 frames, has 3,000)"));
        assert!(md.contains("| Average FPS · present interval | 100.0 FPS | 125.0 FPS | +25.0 FPS | +25.0% | better |"));
        assert!(
            md.contains("| Average frame time · present interval | 10.00 ms | 8.00 ms | -2.00 ms | -20.0% | better |")
        );
    }

    #[test]
    fn csv_round_trips_and_carries_every_warning() {
        let c = nasty_comparison();
        let text = csv(&c, &ReportContext::utc(0));
        let rows = parse_csv(&text);
        assert_eq!(rows[0], CSV_HEADER.to_vec());
        assert!(rows.iter().all(|r| r.len() == CSV_HEADER.len()), "every record has every column");
        let col = |name: &str| CSV_HEADER.iter().position(|h| *h == name).unwrap();
        let (rec, txt, ses) = (col("record"), col("text"), col("session"));
        let sessions: Vec<&Vec<String>> = rows.iter().filter(|r| r[rec] == "session").collect();
        assert_eq!(sessions[0][ses], "Before | \"quoted\", run\n2nd line");
        // Formula-looking user text is defused, then quoted.
        assert_eq!(sessions[1][ses], "'=HYPERLINK(\"x\"), v2");
        assert!(text.contains("\"'=HYPERLINK(\"\"x\"\"), v2\""));
        assert!(sessions[0][txt].contains("game: -dash game; notes: =SUM(A1)\r\nline *two* | x"));
        let warnings: Vec<&String> = rows.iter().filter(|r| r[rec] == "warning").map(|r| &r[txt]).collect();
        assert_eq!(warnings.len(), c.warnings.len());
        for w in &c.warnings {
            assert!(warnings.contains(&&w.text), "{}", w.text);
        }
        for n in &c.notes {
            assert!(rows.iter().any(|r| r[rec] == "note" && r[txt] == *n));
        }
        assert!(rows.iter().any(|r| r[rec] == "changes_caveat" && r[txt].contains(CHANGES_CAVEAT)));
        assert!(rows.iter().any(|r| r[rec] == "change" && r[txt].contains("Game Mode | on")));
        let fps = rows
            .iter()
            .find(|r| {
                r[rec] == "difference" && r[col("metric")] == "Average FPS" && r[col("kind")] == "present interval"
            })
            .unwrap();
        assert_eq!(
            (&fps[col("baseline_value")][..], &fps[col("value")][..], &fps[col("difference")][..]),
            ("100.0", "125.0", "25.0")
        );
        assert_eq!(fps[col("difference_pct")], "25.0");
        assert_eq!((&fps[col("baseline_runs")][..], &fps[col("runs")][..]), ("1", "1"));
        // Not-comparable kinds and window notes are records too.
        let nc = rows.iter().find(|r| r[rec] == "not_comparable").unwrap();
        assert_eq!(nc[col("kind")], "display interval");
        assert!(nc[txt].starts_with("only in \"Before | "), "{}", nc[txt]);
        assert!(nc[txt].contains("missing in \"=HYPERLINK"));
        let notes: Vec<&String> = rows.iter().filter(|r| r[rec] == "changes_note").map(|r| &r[txt]).collect();
        assert_eq!(notes, vec![compare::CHANGES_IMPORT_TIME, compare::CHANGES_SHORT_IMPORT]);
        assert!(rows.iter().any(|r| r[rec] == "changes_caveat" && r[txt] == CHANGES_HISTORY_LIMITS));
        let window = rows.iter().find(|r| r[rec] == "changes_window").unwrap();
        assert!(window[txt].ends_with("(0 s, between import times)"), "{}", window[txt]);
        assert_eq!(fps[col("result")], "better");
        let low = rows.iter().find(|r| r[rec] == "difference" && r[col("metric")] == "P99.9 FPS").unwrap();
        assert_eq!(low[col("baseline_value")], "", "Unavailable is empty, never 0");
        assert_eq!(low[col("difference")], "");
        assert!(low[col("text")].contains("Unavailable: needs ≥ 10,000 frames, has 3,000"));
    }

    #[test]
    fn mixed_kinds_export_has_no_differences() {
        let a = run("A", "G.exe", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 2000)]);
        let b = run("B", "G.exe", SourceFormat::PresentMon2, &[(DisplayInterval, 8.0, 2000)]);
        let c = compare(&[a, b], &singles(2), 0, &[]).unwrap();
        let md = markdown(&c, &ReportContext::utc(0));
        assert!(md.contains(&md_text(compare::W_NO_COMMON_KIND)));
        assert!(!md.contains("| Difference |"));
        let rows = parse_csv(&csv(&c, &ReportContext::utc(0)));
        let dcol = CSV_HEADER.iter().position(|h| *h == "difference").unwrap();
        assert!(rows.iter().skip(1).all(|r| r[dcol].is_empty()));
        assert!(rows.iter().any(|r| r[0] == "warning" && r[CSV_HEADER.len() - 1] == compare::W_NO_COMMON_KIND));
        // Empty history window: hedged wording, never "no changes" as fact, on screen text and both exports.
        let p = &c.changes[0];
        assert!(p.events.is_empty());
        assert_eq!(p.empty_text(), compare::CHANGES_NONE_IMPORT);
        for s in [compare::CHANGES_NONE_IMPORT, CHANGES_HISTORY_LIMITS, compare::CHANGES_SHORT_IMPORT] {
            assert!(md.contains(&md_text(s)), "{s}");
            assert!(rows.iter().any(|r| r[CSV_HEADER.len() - 1] == s), "{s}");
        }
        assert!(!md.contains("Warden recorded no changes"));
    }

    #[test]
    fn grouped_ranges_and_variation_in_exports() {
        let fps = [100.0, 104.0, 110.0, 102.0, 108.0, 112.0];
        let runs: Vec<_> = fps
            .iter()
            .enumerate()
            .map(|(i, f)| {
                run(&format!("r{i}"), "G.exe", SourceFormat::CapFrameX, &[(PresentInterval, 1000.0 / f, 2000)])
            })
            .collect();
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1, 2] },
            GroupSpec { label: "After".into(), runs: vec![3, 4, 5] },
        ];
        let c = compare(&runs, &groups, 0, &[]).unwrap();
        let md = markdown(&c, &ReportContext::utc(0));
        assert!(md.contains("104.7 FPS (range 100.0–110.0, 3 runs, ±4.8% run-to-run)"), "{md}");
        assert!(md.contains("better · within your run-to-run variation"));
        assert!(md.contains(&md_text(compare::NOTE_RANGES)));
        let text = csv(&c, &ReportContext::utc(0));
        assert!(text.contains("better · within your run-to-run variation"));
    }

    #[test]
    fn percentage_dash_for_no_change_and_zero_baseline() {
        use compare::{Variation::NotEstimated, Verdict::*};
        let v = |pct: Option<f64>, verdict| DiffOutcome::Value { abs: 0.0, pct, verdict, variation: NotEstimated };
        assert_eq!(fmt_pct(&v(Some(12.34), Better)), "+12.3%");
        assert_eq!(fmt_pct(&v(Some(-0.3), NoChange)), "n/a", "no change shows no percentage");
        assert_eq!(fmt_pct(&v(None, Worse)), "n/a", "baseline exactly 0");
        assert_eq!(fmt_pct(&DiffOutcome::Unavailable("x".into())), "n/a");
    }

    #[test]
    fn number_and_time_formatting() {
        assert_eq!(num(Unit::Fps, -0.04), "0.0");
        assert_eq!(num(Unit::Ms, -0.004), "0.00");
        assert_eq!(signed(Unit::Fps, 0.04), "0.0");
        assert_eq!(signed(Unit::Fps, 1.26), "+1.3");
        assert_eq!(fmt_value(Unit::Ms, 16.666), "16.67 ms");
        assert_eq!(fmt_avail(Unit::Fps, &Avail::Unavailable("x".into())), "Unavailable: x");
        assert_eq!(format_time(0, 0), "1970-01-01 00:00 (UTC+00:00)");
        assert_eq!(format_time(1_765_540_800, 3600), "2025-12-12 13:00 (UTC+01:00)");
        assert_eq!(format_time(1_765_540_800, -5 * 3600 - 1800), "2025-12-12 06:30 (UTC-05:30)");
    }
}
