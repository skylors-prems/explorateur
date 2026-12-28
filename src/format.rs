//! Mise en forme : tailles, dates et nombres, à la française.

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};

/// Dates Windows : centaines de nanosecondes depuis 1601.
pub const SECOND: i64 = 10_000_000;
pub const DAY: i64 = 86_400 * SECOND;

pub fn now() -> i64 {
    let t = unsafe { GetSystemTimeAsFileTime() };
    (t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64
}

/// Date et heure locales.
fn local(time: i64) -> Option<SYSTEMTIME> {
    if time <= 0 {
        return None;
    }
    let ft = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut utc, mut out) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        FileTimeToSystemTime(&ft, &mut utc).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc, &mut out).ok()?;
    }
    Some(out)
}

/// Numéro du jour local, pour comparer deux dates.
fn day_number(t: &SYSTEMTIME) -> i64 {
    let midnight = SYSTEMTIME { wHour: 0, wMinute: 0, wSecond: 0, wMilliseconds: 0, ..*t };
    let mut ft = FILETIME::default();
    unsafe {
        let _ = SystemTimeToFileTime(&midnight, &mut ft);
    }
    ((ft.dwHighDateTime as i64) << 32 | ft.dwLowDateTime as i64) / DAY
}

const MONTHS: [&str; 12] =
    ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];

/// « Aujourd'hui 14:02 », « Hier 09:30 », « 12 déc. 18:41 », « 3 mars 2024 ».
pub fn date(time: i64, now: i64) -> String {
    let (Some(t), Some(n)) = (local(time), local(now)) else { return String::new() };
    let hour = format!("{:02}:{:02}", t.wHour, t.wMinute);
    match day_number(&n) - day_number(&t) {
        0 => format!("Aujourd'hui {hour}"),
        1 => format!("Hier {hour}"),
        _ => {
            let month = MONTHS[(t.wMonth as usize).clamp(1, 12) - 1];
            if t.wYear == n.wYear {
                format!("{} {month} {hour}", t.wDay)
            } else {
                format!("{} {month} {}", t.wDay, t.wYear)
            }
        }
    }
}

pub fn full_date(time: i64) -> String {
    local(time).map_or(String::new(), |t| {
        format!("{:02}/{:02}/{} à {:02}:{:02}", t.wDay, t.wMonth, t.wYear, t.wHour, t.wMinute)
    })
}

/// Horodatage utilisable dans un nom de fichier.
pub fn stamp(time: i64) -> String {
    local(time).map_or(String::new(), |t| {
        format!("{}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
    })
}

/// Début du jour local, `days` jours plus tôt.
pub fn days_ago(now: i64, days: i64) -> i64 {
    let since_midnight =
        local(now).map_or(0, |t| (t.wHour as i64 * 3600 + t.wMinute as i64 * 60 + t.wSecond as i64) * SECOND);
    now - since_midnight - days * DAY
}

pub fn ago(time: i64, now: i64) -> String {
    let s = (now - time).max(0) / SECOND;
    match s {
        0..60 => "à l'instant".into(),
        60..3600 => format!("il y a {} min", s / 60),
        3600..86_400 => format!("il y a {} h", s / 3600),
        86_400..2_592_000 => format!("il y a {} j", s / 86_400),
        2_592_000..31_536_000 => format!("il y a {} mois", s / 2_592_000),
        _ => format!("il y a {} an{}", s / 31_536_000, if s >= 63_072_000 { "s" } else { "" }),
    }
}

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["o", "Ko", "Mo", "Go", "To"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} o")
    } else if v < 10.0 {
        format!("{v:.1} {}", UNITS[u]).replace('.', ",")
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// 1234567 → « 1 234 567 ».
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    out
}

/// « 1 élément », « 12 éléments ».
pub fn items(n: usize) -> String {
    plural(n, "élément", "éléments")
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", count(n as u64), if n < 2 { one } else { many })
}

pub fn duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Temps restant, volontairement approximatif.
pub fn remaining(seconds: f64) -> String {
    match seconds as u64 {
        0..5 => "presque fini".into(),
        s @ 5..60 => format!("environ {} s", s / 5 * 5),
        s @ 60..3600 => format!("environ {} min", s.div_ceil(60)),
        s => format!("environ {} h {:02}", s / 3600, s / 60 % 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_counts() {
        assert_eq!(size(0), "0 o");
        assert_eq!(size(999), "999 o");
        assert_eq!(size(1536), "1,5 Ko");
        assert_eq!(size(64 * 1024 * 1024 * 1024), "64 Go");
        assert_eq!(count(1234567), "1\u{202f}234\u{202f}567");
        assert_eq!(items(1), "1 élément");
        assert_eq!(duration(3725), "1:02:05");
    }

    #[test]
    fn dates() {
        let n = now();
        assert!(date(n, n).starts_with("Aujourd'hui"));
        assert!(date(days_ago(n, 0) - SECOND, n).starts_with("Hier"));
        assert_eq!(ago(n - 7200 * SECOND, n), "il y a 2 h");
        assert_eq!(date(0, n), "");
    }
}
