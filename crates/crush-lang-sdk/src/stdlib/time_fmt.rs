//! `time.format` / `time.parse` — the pure half of exosphere's `time` family.
//!
//! Ported from exosphere `core/base/stdlib/src/time_cap.rs`. Timestamps are
//! Unix epoch **milliseconds**, UTC, and formats are `strftime`
//! strings with chrono's rules, as in nanovm. The clock-reading half (`time.now_ms`,
//! `time.now_iso`, `time.elapsed`, `time.sleep`) observes or spends real time,
//! so it lives with the grant-gated `--time` host capabilities in
//! `host_caps.rs`, next to the existing `time.now`.

use super::{get_int, get_str};
use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};

pub(super) fn register(caps: &mut HostCaps) {
    caps.register(Box::new(TimeFormatCap));
    caps.register(Box::new(TimeParseCap));
}

/// Rejects a strftime pattern with a bad specifier before any value is looked at.
fn check_format(cap: &str, fmt: &str) -> Result<(), String> {
    kaal::validate_format(fmt).map_err(|_| format!("{cap}: invalid format string {fmt:?}"))
}

std_cap!(TimeFormatCap, "time.format", Some(2), |args: &[Value]| {
    let ms = get_int(args, 0)?;
    let fmt = get_str(args, 1)?;
    check_format("time.format", &fmt)?;
    let ts = kaal::Timestamp::from_millis(ms)
        .ok_or_else(|| format!("time.format: timestamp {ms} out of range"))?;
    let text = ts
        .format(&fmt)
        .map_err(|_| format!("time.format: invalid format string {fmt:?}"))?;
    Ok(Some(Value::Str(text)))
});

// Parses a *naive* date-time (the format must include a date and a time)
// and interprets it as UTC.
std_cap!(TimeParseCap, "time.parse", Some(2), |args: &[Value]| {
    let s = get_str(args, 0)?;
    let fmt = get_str(args, 1)?;
    let dt = kaal::NaiveDateTime::parse_from_str(&s, &fmt)
        .map_err(|e| format!("time.parse: {s:?} does not match {fmt:?}: {e}"))?;
    Ok(Some(Value::Int(dt.and_utc().as_millis())))
});

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Vec<Value>) -> Result<Option<Value>, String> {
        let mut caps = HostCaps::new();
        register(&mut caps);
        caps.get(name).expect(name).call(args)
    }

    fn s(v: &str) -> Value {
        Value::Str(v.to_string())
    }

    #[test]
    fn format_and_parse_round_trip_in_milliseconds() {
        let fmt = "%Y-%m-%d %H:%M:%S";
        let ms = call("time.parse", vec![s("2026-09-25 12:34:56"), s(fmt)])
            .unwrap()
            .unwrap();
        assert_eq!(ms, Value::Int(1_790_339_696_000));
        assert_eq!(
            call("time.format", vec![ms, s(fmt)]),
            Ok(Some(s("2026-09-25 12:34:56")))
        );
        assert_eq!(
            call("time.format", vec![Value::Int(0), s("%Y")]),
            Ok(Some(s("1970")))
        );
    }

    /// `%s` (Unix seconds) parsed with chrono, so it must keep working.
    #[test]
    fn parse_accepts_unix_seconds() {
        let ok = |input: &str, fmt: &str| call("time.parse", vec![s(input), s(fmt)]);
        assert_eq!(
            ok("1790339696", "%s"),
            Ok(Some(Value::Int(1_790_339_696_000)))
        );
        assert_eq!(ok("0", "%s"), Ok(Some(Value::Int(0))));
        // Next to other fields it has to agree with them.
        let both = "%s %Y-%m-%d %H:%M:%S";
        assert_eq!(
            ok("1790339696 2026-09-25 12:34:56", both),
            Ok(Some(Value::Int(1_790_339_696_000)))
        );
        assert!(ok("1790339697 2026-09-25 12:34:56", both).is_err());
        // Missing fields are filled in from it.
        assert_eq!(
            ok("1790339696 12:34:56", "%s %H:%M:%S"),
            Ok(Some(Value::Int(1_790_339_696_000)))
        );
        assert!(ok("-5", "%s").is_err());
        assert!(ok("soon", "%s").is_err());
    }

    #[test]
    fn bad_inputs_are_errors_not_panics() {
        assert!(call("time.parse", vec![s("yesterday"), s("%Y-%m-%d %H:%M")]).is_err());
        let err = call("time.format", vec![Value::Int(0), s("%Q")]).unwrap_err();
        assert!(err.contains("invalid format"), "{err}");
        assert!(call("time.format", vec![Value::Int(i64::MAX), s("%Y")]).is_err());
    }
}
