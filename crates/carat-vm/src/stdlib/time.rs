//! `time`: time(), now_iso(), parse_iso(), format(). The clock and the local UTC
//! offset come from the host; the proleptic Gregorian calendar is computed here.
//! Supported range: years 1..=9999.

use crate::error::{Stop, VmResult};
use crate::value::Value;

use super::support::{D, Num, StrBuilder, bind, clip, no_function, num_arg, opt, req, str_arg, value_error};
use super::{Args, StdCtx};

pub const FUNCTIONS: &[&str] = &["time", "now_iso", "parse_iso", "format"];

/// 0001-01-01T00:00:00Z and 9999-12-31T23:59:59Z in Unix seconds.
const MIN_SECONDS: i64 = -62_135_596_800;
const MAX_SECONDS: i64 = 253_402_300_799;

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// Days since 1970-01-01 of a proleptic Gregorian date (month 1..=12, day 1..=31).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month, day) of a day number since 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
    }
}

struct Civil {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
    /// 1..=366
    day_of_year: i64,
    /// 0 = Sunday
    weekday: usize,
}

/// Break down seconds since the epoch (already shifted to the wanted zone).
/// None when the year is outside 1..=9999.
fn civil(seconds: i64) -> Option<Civil> {
    if !(MIN_SECONDS..=MAX_SECONDS).contains(&seconds) {
        return None;
    }
    let days = seconds.div_euclid(86_400);
    let rem = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    Some(Civil {
        year,
        month,
        day,
        hour: rem / 3600,
        minute: rem % 3600 / 60,
        second: rem % 60,
        day_of_year: days - days_from_civil(year, 1, 1) + 1,
        // 1970-01-01 was a Thursday.
        weekday: (days + 4).rem_euclid(7) as usize,
    })
}

fn out_of_range(func: &str) -> Stop {
    value_error(format!("{func}(): timestamp is outside the supported range (years 1 to 9999)"))
}

/// Whole seconds (floor) of a timestamp, checked against the supported range.
fn whole_seconds(func: &str, ts: Num) -> VmResult<i64> {
    let seconds = match ts {
        Num::Int(i) => i,
        Num::Float(f) => {
            if !f.is_finite() {
                return Err(value_error(format!("{func}(): timestamp must be a finite number")));
            }
            let floor = f.floor();
            if floor < MIN_SECONDS as f64 || floor > MAX_SECONDS as f64 {
                return Err(out_of_range(func));
            }
            floor as i64
        }
    };
    if !(MIN_SECONDS..=MAX_SECONDS).contains(&seconds) {
        return Err(out_of_range(func));
    }
    Ok(seconds)
}

#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Utc,
    Local,
}

fn zone_arg(func: &str, v: &Value) -> VmResult<Zone> {
    let tz = str_arg(func, "tz", v)?;
    match tz.as_str() {
        "utc" => Ok(Zone::Utc),
        "local" => Ok(Zone::Local),
        other => Err(value_error(format!("{func}(): tz must be 'utc' or 'local', not '{}'", clip(other)))),
    }
}

/// Offset from UTC in seconds for `zone` at `seconds`.
fn zone_offset(zone: Zone, seconds: i64, ctx: &mut StdCtx<'_>) -> VmResult<i64> {
    match zone {
        Zone::Utc => Ok(0),
        Zone::Local => {
            let offset = i64::from(ctx.host.local_utc_offset_seconds(seconds as f64));
            if offset.abs() >= 86_400 {
                return Err(Stop::Internal(format!("host returned an impossible local UTC offset of {offset} seconds")));
            }
            Ok(offset)
        }
    }
}

/// `+HH:MM` / `+HHMM`, with seconds appended only when the offset has them.
fn offset_text(offset: i64, colon: bool) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let abs = offset.abs();
    let (h, m, s) = (abs / 3600, abs % 3600 / 60, abs % 60);
    let sep = if colon { ":" } else { "" };
    if s == 0 { format!("{sign}{h:02}{sep}{m:02}") } else { format!("{sign}{h:02}{sep}{m:02}{sep}{s:02}") }
}

fn now_iso(zone: Zone, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    let seconds = whole_seconds("time.now_iso", Num::Float(ctx.host.unix_time()))?;
    let offset = zone_offset(zone, seconds, ctx)?;
    let c = civil(seconds + offset).ok_or_else(|| out_of_range("time.now_iso"))?;
    let suffix = if zone == Zone::Utc { "Z".to_string() } else { offset_text(offset, true) };
    Ok(Value::str(format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{suffix}", c.year, c.month, c.day, c.hour, c.minute, c.second)))
}

/// Read exactly `n` ASCII digits at `*pos`.
fn fixed_digits(bytes: &[u8], pos: &mut usize, n: usize) -> Option<i64> {
    let slice = bytes.get(*pos..*pos + n)?;
    let mut value = 0i64;
    for b in slice {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(b - b'0');
    }
    *pos += n;
    Some(value)
}

fn expect(bytes: &[u8], pos: &mut usize, wanted: &[u8]) -> bool {
    match bytes.get(*pos) {
        Some(b) if wanted.contains(b) => {
            *pos += 1;
            true
        }
        _ => false,
    }
}

/// ISO 8601 / RFC 3339 date-time with a mandatory offset:
/// `YYYY-MM-DD(T|t| )HH:MM[:SS[(.|,)digits]](Z|z|±HH[:MM]|±HHMM)`.
fn parse_iso(text: &str) -> Result<f64, &'static str> {
    const SHAPE: &str = "expected YYYY-MM-DDTHH:MM:SS followed by 'Z' or an offset such as '+09:00'";
    let b = text.as_bytes();
    let mut pos = 0;
    let year = fixed_digits(b, &mut pos, 4).ok_or(SHAPE)?;
    if !expect(b, &mut pos, b"-") {
        return Err(SHAPE);
    }
    let month = fixed_digits(b, &mut pos, 2).ok_or(SHAPE)?;
    if !expect(b, &mut pos, b"-") {
        return Err(SHAPE);
    }
    let day = fixed_digits(b, &mut pos, 2).ok_or(SHAPE)?;
    if pos == b.len() {
        return Err("a date without a time and UTC offset is not accepted");
    }
    if !expect(b, &mut pos, b"Tt ") {
        return Err(SHAPE);
    }
    let hour = fixed_digits(b, &mut pos, 2).ok_or(SHAPE)?;
    if !expect(b, &mut pos, b":") {
        return Err(SHAPE);
    }
    let minute = fixed_digits(b, &mut pos, 2).ok_or(SHAPE)?;
    let mut second = 0;
    let mut fraction = 0.0;
    if expect(b, &mut pos, b":") {
        second = fixed_digits(b, &mut pos, 2).ok_or(SHAPE)?;
        if expect(b, &mut pos, b".,") {
            let start = pos;
            while b.get(pos).is_some_and(u8::is_ascii_digit) {
                pos += 1;
            }
            if pos == start {
                return Err("digits are required after the decimal point of the seconds");
            }
            fraction = format!("0.{}", &text[start..pos]).parse::<f64>().map_err(|_| SHAPE)?;
        }
    }
    let offset = if expect(b, &mut pos, b"Zz") {
        0
    } else if let Some(sign) = b.get(pos).copied().filter(|c| *c == b'+' || *c == b'-') {
        pos += 1;
        let oh = fixed_digits(b, &mut pos, 2).ok_or(SHAPE)?;
        let om = if pos < b.len() {
            expect(b, &mut pos, b":");
            fixed_digits(b, &mut pos, 2).ok_or(SHAPE)?
        } else {
            0
        };
        if oh > 23 || om > 59 {
            return Err("UTC offset is out of range");
        }
        let seconds = oh * 3600 + om * 60;
        if sign == b'-' { -seconds } else { seconds }
    } else if pos == b.len() {
        return Err("the UTC offset is missing; write 'Z' or an offset such as '+09:00' (it is not guessed)");
    } else {
        return Err(SHAPE);
    };
    if pos != b.len() {
        return Err(SHAPE);
    }
    if year < 1 {
        return Err("year must be between 0001 and 9999");
    }
    if !(1..=12).contains(&month) {
        return Err("month must be between 01 and 12");
    }
    if day < 1 || day > days_in_month(year, month) {
        return Err("day is out of range for the month");
    }
    if hour > 23 || minute > 59 || second > 59 {
        return Err("time of day is out of range (leap seconds are not supported)");
    }
    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Ok(seconds as f64 + fraction)
}

fn format(seconds: i64, offset: i64, fmt: &str, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    let c = civil(seconds + offset).ok_or_else(|| out_of_range("time.format"))?;
    let mut out = StrBuilder::new(ctx.meter);
    let mut chars = fmt.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch)?;
            continue;
        }
        let Some(directive) = chars.next() else {
            return Err(value_error("time.format(): fmt ends with a lone '%' (write '%%' for a percent sign)"));
        };
        match directive {
            'Y' => out.push_str(&format!("{:04}", c.year))?,
            'm' => out.push_str(&format!("{:02}", c.month))?,
            'd' => out.push_str(&format!("{:02}", c.day))?,
            'H' => out.push_str(&format!("{:02}", c.hour))?,
            'M' => out.push_str(&format!("{:02}", c.minute))?,
            'S' => out.push_str(&format!("{:02}", c.second))?,
            'j' => out.push_str(&format!("{:03}", c.day_of_year))?,
            'a' => out.push_str(&WEEKDAYS[c.weekday][..3])?,
            'A' => out.push_str(WEEKDAYS[c.weekday])?,
            'b' => out.push_str(&MONTHS[(c.month - 1) as usize][..3])?,
            'B' => out.push_str(MONTHS[(c.month - 1) as usize])?,
            'z' => out.push_str(&offset_text(offset, false))?,
            '%' => out.push('%')?,
            other => {
                return Err(value_error(format!(
                    "time.format(): unsupported directive '%{other}' (supported: %Y %m %d %H %M %S %j %a %A %b %B %z %%)"
                )));
            }
        }
    }
    out.finish(ctx.meter)
}

pub fn call(function: &str, args: Args, ctx: &mut StdCtx<'_>) -> VmResult<Value> {
    match function {
        "time" => {
            let [] = bind("time.time", &[], args)?;
            Ok(Value::Float(ctx.host.unix_time()))
        }
        "now_iso" => {
            let [tz] = bind("time.now_iso", &[opt("tz", D::Str("utc"))], args)?;
            let zone = zone_arg("time.now_iso", &tz)?;
            now_iso(zone, ctx)
        }
        "parse_iso" => {
            let [text] = bind("time.parse_iso", &[req("text")], args)?;
            let text = str_arg("time.parse_iso", "text", &text)?;
            ctx.meter.charge(text.as_str().len() as u64)?;
            match parse_iso(text.as_str()) {
                Ok(seconds) => Ok(Value::Float(seconds)),
                Err(reason) => Err(value_error(format!("time.parse_iso(): '{}' is not an ISO 8601 date-time: {reason}", clip(text.as_str())))),
            }
        }
        "format" => {
            let params = [req("timestamp"), opt("fmt", D::Str("%Y-%m-%d %H:%M:%S")), opt("tz", D::Str("local"))];
            let [timestamp, fmt, tz] = bind("time.format", &params, args)?;
            let timestamp = num_arg("time.format", "timestamp", &timestamp)?;
            let fmt = str_arg("time.format", "fmt", &fmt)?;
            let zone = zone_arg("time.format", &tz)?;
            ctx.meter.charge(fmt.as_str().len() as u64)?;
            let seconds = whole_seconds("time.format", timestamp)?;
            let offset = zone_offset(zone, seconds, ctx)?;
            format(seconds, offset, fmt.as_str(), ctx)
        }
        _ => Err(no_function("time", function)),
    }
}
