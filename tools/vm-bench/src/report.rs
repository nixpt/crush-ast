//! Best-of-N aggregation, the output comparison, the tables and the JSON.

use std::fmt::Write as _;

use serde::Serialize;

/// One (side, capsule, engine) over all rounds.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    /// `run`, `baseline` or `branch`.
    pub side: String,
    pub capsule: String,
    pub engine: String,
    /// `ok`, `jit-fallback`, `mismatch` or `error`.
    pub status: String,
    /// Best wall time. Absent unless the status is `ok`: a failed run, a wrong
    /// answer or a FastVM run labelled `jit` has no time worth comparing.
    pub best_wall_ns: Option<u64>,
    /// Instructions this engine counted itself.
    pub steps: Option<u64>,
    pub steps_per_s: Option<f64>,
    /// The interpreter's step count over this engine's time: one unit of work
    /// for every engine, including those that count none.
    pub interp_steps_per_s: Option<f64>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ratio {
    pub capsule: String,
    pub engine: String,
    pub baseline_ns: Option<u64>,
    pub branch_ns: Option<u64>,
    /// branch / baseline: above 1 the branch is slower.
    pub ratio: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub rounds: u32,
    /// `side -> commit` of each checkout compared; empty for a plain run.
    pub checkouts: Vec<(String, String)>,
    pub rows: Vec<Row>,
    pub ratios: Vec<Ratio>,
}

impl Report {
    pub fn failed(&self) -> bool {
        self.rows
            .iter()
            .any(|r| r.status == "mismatch" || r.status == "error")
    }
}

/// `None` when the two outputs are the same bytes, else where they differ.
pub fn first_difference(expected: &[u8], got: &[u8]) -> Option<String> {
    if expected == got {
        return None;
    }
    let at = expected
        .iter()
        .zip(got)
        .position(|(a, b)| a != b)
        .unwrap_or(expected.len().min(got.len()));
    let show = |b: &[u8]| {
        String::from_utf8_lossy(&b[at.min(b.len())..(at + 40).min(b.len())]).into_owned()
    };
    Some(format!(
        "stdout differs at byte {at} (lengths {} and {}): expected {:?}, got {:?}",
        expected.len(),
        got.len(),
        show(expected),
        show(got)
    ))
}

pub fn per_second(steps: Option<u64>, ns: Option<u64>) -> Option<f64> {
    match (steps, ns) {
        (Some(s), Some(n)) if n > 0 => Some(s as f64 * 1e9 / n as f64),
        _ => None,
    }
}

pub fn ratios(rows: &[Row]) -> Vec<Ratio> {
    rows.iter()
        .filter(|r| r.side == "baseline")
        .map(|base| {
            let branch = rows.iter().find(|r| {
                r.side == "branch" && r.capsule == base.capsule && r.engine == base.engine
            });
            let branch_ns = branch.and_then(|r| r.best_wall_ns);
            let ratio = match (base.best_wall_ns, branch_ns) {
                (Some(a), Some(b)) if a > 0 => Some(b as f64 / a as f64),
                _ => None,
            };
            Ratio {
                capsule: base.capsule.clone(),
                engine: base.engine.clone(),
                baseline_ns: base.best_wall_ns,
                branch_ns,
                ratio,
            }
        })
        .collect()
}

fn ms(ns: Option<u64>) -> String {
    ns.map_or("-".into(), |n| format!("{:.3}", n as f64 / 1e6))
}

fn rate(v: Option<f64>) -> String {
    v.map_or("-".into(), |v| format!("{:.2}M", v / 1e6))
}

pub fn table(report: &Report) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<9} {:<14} {:<12} {:>11} {:>10} {:>10} {:>12}  status",
        "side", "capsule", "engine", "wall ms", "steps", "steps/s", "interp-st/s"
    );
    for r in &report.rows {
        let _ = writeln!(
            out,
            "{:<9} {:<14} {:<12} {:>11} {:>10} {:>10} {:>12}  {}",
            r.side,
            r.capsule,
            r.engine,
            ms(r.best_wall_ns),
            r.steps.map_or("-".into(), |s| s.to_string()),
            rate(r.steps_per_s),
            rate(r.interp_steps_per_s),
            r.status
        );
    }
    if !report.ratios.is_empty() {
        let _ = writeln!(
            out,
            "\n{:<14} {:<12} {:>12} {:>12} {:>16}",
            "capsule", "engine", "baseline ms", "branch ms", "branch/baseline"
        );
        for r in &report.ratios {
            let _ = writeln!(
                out,
                "{:<14} {:<12} {:>12} {:>12} {:>16}",
                r.capsule,
                r.engine,
                ms(r.baseline_ns),
                ms(r.branch_ns),
                r.ratio.map_or("-".into(), |v| format!("{v:.3}"))
            );
        }
    }
    for r in report.rows.iter().filter(|r| r.detail.is_some()) {
        let _ = writeln!(
            out,
            "\n{} {} {}: {}",
            r.side,
            r.capsule,
            r.engine,
            r.detail.as_deref().unwrap_or_default()
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(side: &str, ns: Option<u64>, status: &str) -> Row {
        Row {
            side: side.into(),
            capsule: "c".into(),
            engine: "e".into(),
            status: status.into(),
            best_wall_ns: ns,
            steps: None,
            steps_per_s: None,
            interp_steps_per_s: None,
            detail: None,
        }
    }

    #[test]
    fn one_changed_byte_or_a_truncation_is_a_difference() {
        assert_eq!(first_difference(b"a\n", b"a\n"), None);
        assert!(first_difference(b"a\n", b"b\n").is_some());
        assert!(first_difference(b"a\n", b"a").is_some());
        assert!(first_difference(b"", b"a").is_some());
    }

    #[test]
    fn mismatch_and_error_fail_the_report_and_fallback_does_not() {
        for (status, failed) in [
            ("ok", false),
            ("jit-fallback", false),
            ("mismatch", true),
            ("error", true),
        ] {
            let report = Report {
                rounds: 1,
                checkouts: vec![],
                rows: vec![row("run", None, status)],
                ratios: vec![],
            };
            assert_eq!(report.failed(), failed, "{status}");
        }
    }

    #[test]
    fn ratio_is_branch_over_baseline() {
        let r = ratios(&[
            row("baseline", Some(100), "ok"),
            row("branch", Some(150), "ok"),
        ]);
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].ratio, Some(1.5));
    }
}
