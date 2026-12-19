//! time.time / now_iso / parse_iso / format.
mod stdlib_support;
use stdlib_support::*;

use carat_vm::{LimitKind, Limits, Stop, Value};

const T: i64 = 1_796_724_735; // 2026-12-08T10:12:15Z, a Tuesday, day 342

#[test]
fn time_reads_the_host_clock() {
    let mut env = Env::new();
    assert_eq!(show(env.call("time", "time", vec![])), "1796724735.5");
    env.host.now = 0.25;
    assert_eq!(show(env.call("time", "time", vec![])), "0.25");
    raises(env.call_kw("time", "time", vec![], vec![("tz", s("utc"))]), "TypeError", "E_ARG_BINDING");
}

#[test]
fn now_iso() {
    let mut env = Env::new();
    assert_eq!(text(env.call("time", "now_iso", vec![])), "2026-12-08T10:12:15Z");
    assert_eq!(text(env.call("time", "now_iso", vec![s("utc")])), "2026-12-08T10:12:15Z");
    assert_eq!(text(env.call_kw("time", "now_iso", vec![], vec![("tz", s("local"))])), "2026-12-08T19:12:15+09:00");
    env.host.offset = -(5 * 3600 + 30 * 60);
    assert_eq!(text(env.call("time", "now_iso", vec![s("local")])), "2026-12-08T04:42:15-05:30");
    env.host.offset = 0;
    assert_eq!(text(env.call("time", "now_iso", vec![s("local")])), "2026-12-08T10:12:15+00:00");
    env.host.offset = 15 * 3600;
    assert_eq!(text(env.call("time", "now_iso", vec![s("local")])), "2026-12-09T01:12:15+15:00");
    env.host.offset = 3600 + 30;
    assert_eq!(text(env.call("time", "now_iso", vec![s("local")])), "2026-12-08T11:12:45+01:00:30");
    // second precision: fractions are dropped (floor), also before the epoch
    env.host.now = -0.5;
    assert_eq!(text(env.call("time", "now_iso", vec![])), "1969-12-31T23:59:59Z");
    for bad in ["UTC", "jst", "", "Asia/Tokyo", "+09:00"] {
        raises(env.call("time", "now_iso", vec![s(bad)]), "ValueError", "E_VALUE");
    }
    raises(env.call("time", "now_iso", vec![i(9)]), "TypeError", "E_TYPE");
    raises(env.call("time", "now_iso", vec![s("utc"), s("utc")]), "TypeError", "E_ARG_BINDING");
    // a broken clock or offset is reported, never a panic
    env.host.now = f64::NAN;
    raises(env.call("time", "now_iso", vec![]), "ValueError", "E_VALUE");
    env.host.now = 1e300;
    raises(env.call("time", "now_iso", vec![]), "ValueError", "E_VALUE");
    env.host.now = 0.0;
    env.host.offset = i32::MIN;
    assert!(matches!(env.call("time", "now_iso", vec![s("local")]), Err(Stop::Internal(_))));
}

fn parse(env: &mut Env, text: &str) -> String {
    show(env.call("time", "parse_iso", vec![s(text)]))
}

#[test]
fn parse_iso_accepts() {
    let mut env = Env::new();
    assert_eq!(parse(&mut env, "2026-12-08T10:12:15Z"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08t10:12:15z"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08T19:12:15+09:00"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08 19:12:15+0900"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08T19:12:15+09"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08T04:42:15-05:30"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08T10:12:15+00:00"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08T10:12:15-00:00"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08T10:12:15.5Z"), "1796724735.5");
    assert_eq!(parse(&mut env, "2026-12-08T10:12:15,25Z"), "1796724735.25");
    assert_eq!(parse(&mut env, "2026-12-08T10:12:15.000000Z"), "1796724735.0");
    assert_eq!(parse(&mut env, "2026-12-08T10:12Z"), "1796724720.0");
    assert_eq!(parse(&mut env, "1970-01-01T00:00:00Z"), "0.0");
    assert_eq!(parse(&mut env, "1970-01-01T00:00:00.125Z"), "0.125");
    assert_eq!(parse(&mut env, "1969-12-31T23:59:59Z"), "-1.0");
    assert_eq!(parse(&mut env, "1969-12-31T23:59:59.5Z"), "-0.5");
    assert_eq!(parse(&mut env, "2000-02-29T00:00:00Z"), "951782400.0");
    assert_eq!(parse(&mut env, "2024-02-29T12:00:00Z"), "1709208000.0");
    assert_eq!(parse(&mut env, "2001-09-09T01:46:40Z"), "1000000000.0");
    assert_eq!(parse(&mut env, "2038-01-19T03:14:08Z"), "2147483648.0");
    assert_eq!(parse(&mut env, "1900-03-01T00:00:00Z"), "-2203891200.0");
    assert_eq!(parse(&mut env, "0001-01-01T00:00:00Z"), "-62135596800.0");
    assert_eq!(parse(&mut env, "9999-12-31T23:59:59Z"), "253402300799.0");
    assert_eq!(parse(&mut env, "1970-01-01T09:00:00+09:00"), "0.0");
    assert_eq!(parse(&mut env, "1970-01-01T00:00:00+23:59"), "-86340.0");
}

#[test]
fn parse_iso_rejects() {
    let mut env = Env::new();
    // no offset: rejected rather than guessed
    for bad in ["2026-12-08T10:12:15", "2026-12-08T10:12", "2026-12-08T10:12:15.5"] {
        let m = raises(env.call("time", "parse_iso", vec![s(bad)]), "ValueError", "E_VALUE");
        assert!(m.contains("offset is missing"), "{m}");
    }
    let m = raises(env.call("time", "parse_iso", vec![s("2026-12-08")]), "ValueError", "E_VALUE");
    assert!(m.contains("date without a time"), "{m}");
    for bad in [
        "",
        "now",
        "2026-12-08T10:12:15Z ",
        " 2026-12-08T10:12:15Z",
        "2026-12-08T10:12:15ZZ",
        "2026-12-08T10:12:15+9:00",
        "2026-12-08T10:12:15+09:0",
        "2026-12-08T10:12:15+24:00",
        "2026-12-08T10:12:15+09:60",
        "2026-12-08T10:12:15+09:00:00",
        "2026-12-08T10:12:15.Z",
        "2026-12-08T10:12:60Z",
        "2026-12-08T24:00:00Z",
        "2026-12-08T10:60:00Z",
        "2026-13-01T00:00:00Z",
        "2026-00-10T00:00:00Z",
        "2026-12-00T00:00:00Z",
        "2026-12-32T00:00:00Z",
        "2026-02-29T00:00:00Z",
        "1900-02-29T00:00:00Z",
        "2026-04-31T00:00:00Z",
        "0000-01-01T00:00:00Z",
        "26-12-08T10:12:15Z",
        "12026-12-08T10:12:15Z",
        "-2026-12-08T10:12:15Z",
        "2026/12/08T10:12:15Z",
        "20261208T101215Z",
        "2026-12-08X10:12:15Z",
        "2026-12-08T10-12-15Z",
        "2026-12-08T1:12:15Z",
        "２０２６-12-08T10:12:15Z",
        "2026-12-08T10:12:15Zあ",
        "2026-12-08T10:12:15あ",
        "2026-W50-2T10:12:15Z",
    ] {
        raises(env.call("time", "parse_iso", vec![s(bad)]), "ValueError", "E_VALUE");
    }
    raises(env.call("time", "parse_iso", vec![i(0)]), "TypeError", "E_TYPE");
    raises(env.call("time", "parse_iso", vec![]), "TypeError", "E_ARG_BINDING");
    // a long bad input is clipped in the message
    let m = raises(env.call("time", "parse_iso", vec![s(&"9".repeat(100_000))]), "ValueError", "E_VALUE");
    assert!(m.len() < 400, "{}", m.len());
}

fn fmt_utc(env: &mut Env, ts: Value, fmt: &str) -> String {
    text(env.call("time", "format", vec![ts, s(fmt), s("utc")]))
}

#[test]
fn format_directives() {
    let mut env = Env::new();
    assert_eq!(
        fmt_utc(&mut env, i(T), "%Y-%m-%d %H:%M:%S %j %a %A %b %B %z %%"),
        "2026-12-08 10:12:15 342 Tue Tuesday Dec December +0000 %"
    );
    assert_eq!(text(env.call_kw("time", "format", vec![i(0)], vec![("tz", s("utc"))])), "1970-01-01 00:00:00");
    assert_eq!(fmt_utc(&mut env, i(0), "%a %A %j"), "Thu Thursday 001");
    assert_eq!(fmt_utc(&mut env, i(-1), "%Y-%m-%d %H:%M:%S"), "1969-12-31 23:59:59");
    assert_eq!(fmt_utc(&mut env, f(-0.5), "%Y-%m-%d %H:%M:%S"), "1969-12-31 23:59:59");
    assert_eq!(fmt_utc(&mut env, f(1.999), "%S"), "01");
    assert_eq!(fmt_utc(&mut env, i(951_782_400), "%Y-%m-%d %j %A"), "2000-02-29 060 Tuesday");
    assert_eq!(fmt_utc(&mut env, i(1_709_208_000), "%d %B %Y, %a"), "29 February 2024, Thu");
    assert_eq!(fmt_utc(&mut env, i(1_735_689_599), "%Y-%m-%d %j"), "2024-12-31 366");
    assert_eq!(fmt_utc(&mut env, i(-2_203_891_200), "%Y-%m-%d %a"), "1900-03-01 Thu");
    assert_eq!(fmt_utc(&mut env, i(-62_135_596_800), "%Y-%m-%d %a %j"), "0001-01-01 Mon 001");
    assert_eq!(fmt_utc(&mut env, i(253_402_300_799), "%Y-%m-%d %H:%M:%S %a"), "9999-12-31 23:59:59 Fri");
    assert_eq!(fmt_utc(&mut env, i(T), ""), "");
    assert_eq!(fmt_utc(&mut env, i(T), "年%Y月%m日%d 100%%"), "年2026月12日08 100%");
    assert_eq!(fmt_utc(&mut env, i(T), "%%Y"), "%Y");
    // 2026-01-15 plus 30.5 days per step lands once in every month
    let names: Vec<String> = (0..12).map(|m| fmt_utc(&mut env, i(1_768_435_200 + m * 2_635_200), "%b")).collect();
    assert_eq!(names.join(" "), "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec");
    let days: Vec<String> = (0..7).map(|d| fmt_utc(&mut env, i(T + d * 86_400), "%a")).collect();
    assert_eq!(days.join(" "), "Tue Wed Thu Fri Sat Sun Mon");
}

#[test]
fn format_local_zone() {
    let mut env = Env::new();
    // defaults: fmt "%Y-%m-%d %H:%M:%S", tz "local" (UTC+9 in the test host)
    assert_eq!(text(env.call("time", "format", vec![i(T)])), "2026-12-08 19:12:15");
    assert_eq!(text(env.call("time", "format", vec![i(T), s("%d %H %z")])), "08 19 +0900");
    assert_eq!(text(env.call_kw("time", "format", vec![], vec![("timestamp", i(T)), ("tz", s("local")), ("fmt", s("%z"))])), "+0900");
    env.host.offset = -(3 * 3600 + 30 * 60);
    assert_eq!(text(env.call("time", "format", vec![i(T), s("%H:%M %z")])), "06:42 -0330");
    env.host.offset = -8 * 3600;
    assert_eq!(text(env.call("time", "format", vec![i(3600), s("%Y-%m-%d %H %a %j")])), "1969-12-31 17 Wed 365");
    // the offset can push the local time out of the supported years
    env.host.offset = 9 * 3600;
    raises(env.call("time", "format", vec![i(253_402_300_799)]), "ValueError", "E_VALUE");
    assert_eq!(text(env.call("time", "format", vec![i(-62_135_596_800), s("%Y %H")])), "0001 09");
    env.host.offset = -3600;
    raises(env.call("time", "format", vec![i(-62_135_596_800)]), "ValueError", "E_VALUE");
}

#[test]
fn format_errors() {
    let mut env = Env::new();
    for bad in ["%Q", "%y", "%I", "%p", "%f", "%Z", "%c", "%x", "%-d", "%e", "%", "abc%", "%é", "%0", "% Y"] {
        let m = raises(env.call("time", "format", vec![i(T), s(bad), s("utc")]), "ValueError", "E_VALUE");
        assert!(m.contains('%'), "{m}");
    }
    for bad in [
        f(f64::NAN),
        f(f64::INFINITY),
        f(f64::NEG_INFINITY),
        f(1e18),
        f(-1e18),
        f(1e300),
        i(253_402_300_800),
        i(-62_135_596_801),
        i(i64::MAX),
        i(i64::MIN),
        f(253_402_300_800.0),
    ] {
        raises(env.call("time", "format", vec![bad.clone(), s("%Y"), s("utc")]), "ValueError", "E_VALUE");
        raises(env.call("time", "format", vec![bad, s("%Y")]), "ValueError", "E_VALUE");
    }
    raises(env.call("time", "format", vec![i(T), s("%Y"), s("JST")]), "ValueError", "E_VALUE");
    raises(env.call("time", "format", vec![b(true)]), "TypeError", "E_TYPE");
    raises(env.call("time", "format", vec![s("0")]), "TypeError", "E_TYPE");
    raises(env.call("time", "format", vec![i(0), i(0)]), "TypeError", "E_TYPE");
    raises(env.call("time", "format", vec![i(0), s(""), none()]), "TypeError", "E_TYPE");
    raises(env.call("time", "format", vec![]), "TypeError", "E_ARG_BINDING");
    raises(env.call("time", "format", vec![i(0), s(""), s("utc"), s("x")]), "TypeError", "E_ARG_BINDING");
}

#[test]
fn format_limits() {
    let mut env = Env::with_limits(Limits { max_str_code_points: 20, ..Limits::default() });
    assert_eq!(text(env.call("time", "format", vec![i(T), s("%A %B"), s("utc")])), "Tuesday December");
    limit(env.call("time", "format", vec![i(T), s("%A %B %A"), s("utc")]), LimitKind::Memory);
    let mut env = Env::with_limits(Limits { fuel_instructions: 100, ..Limits::default() });
    limit(env.call("time", "format", vec![i(T), s(&"x".repeat(1000)), s("utc")]), LimitKind::Fuel);
}

#[test]
fn calendar_agrees_with_a_day_by_day_walk_over_the_whole_range() {
    let mut env = Env::new();
    let mut ts: i64 = -62_135_596_800;
    let (mut y, mut m, mut d) = (1i64, 1i64, 1i64);
    let mut weekday = 1; // 0001-01-01 is a Monday
    let leap = |y: i64| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let month_len = |y: i64, m: i64| match m {
        2 => 28 + i64::from(leap(y)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let mut day_index: i64 = 0;
    let mut day_of_year = 1;
    let time_of_day = 13 * 3600 + 14 * 60 + 15;
    while y <= 9999 {
        // every 97th day plus the days around year ends and the end of February
        if day_index % 97 == 0 || (m == 12 && d >= 30) || (m == 1 && d <= 2) || (m == 2 && d >= 28) || (m == 3 && d == 1) {
            let want = format!("{y:04}-{m:02}-{d:02}T13:14:15Z {} {day_of_year:03}", names[weekday]);
            let got = fmt_utc(&mut env, i(ts + time_of_day), "%Y-%m-%dT%H:%M:%SZ %a %j");
            assert_eq!(got, want);
            let back = ok(env.call("time", "parse_iso", vec![s(&want[..20])]));
            assert!(matches!(back, Value::Float(x) if x == (ts + time_of_day) as f64), "{want}");
        }
        ts += 86_400;
        day_index += 1;
        weekday = (weekday + 1) % 7;
        d += 1;
        day_of_year += 1;
        if d > month_len(y, m) {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
                day_of_year = 1;
            }
        }
    }
    assert_eq!(ts, 253_402_300_800);
}
