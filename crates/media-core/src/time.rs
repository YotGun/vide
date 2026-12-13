use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// Exact rational number `num / den` (`den > 0`).
/// Used throughout the core model to avoid floating-point drift (Design Doc Section 5.1).
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Rational {
    pub num: i64,
    pub den: i64,
}

impl Rational {
    pub const ZERO: Self = Self { num: 0, den: 1 };
    pub const MICROS: Self = Self {
        num: 1,
        den: 1_000_000,
    };

    pub fn new(num: i64, den: i64) -> Option<Self> {
        if den == 0 {
            return None;
        }
        let (n, d) = if den < 0 {
            (num.checked_neg()?, den.checked_neg()?)
        } else {
            (num, den)
        };
        let g = gcd(n.unsigned_abs(), d.unsigned_abs()) as i64;
        Some(Self {
            num: n / g,
            den: d / g,
        })
    }

    /// Parse strings like `"1/90000"`, `"1001/24000"`, or `"30"`.
    pub fn parse_str(s: &str) -> Option<Self> {
        let s = s.trim();
        if let Some((a, b)) = s.split_once('/') {
            let num: i64 = a.trim().parse().ok()?;
            let den: i64 = b.trim().parse().ok()?;
            Self::new(num, den)
        } else {
            let num: i64 = s.parse().ok()?;
            Self::new(num, 1)
        }
    }

    pub fn is_valid(&self) -> bool {
        self.den > 0
    }

    pub fn as_f64(&self) -> f64 {
        if self.den == 0 {
            0.0
        } else {
            self.num as f64 / self.den as f64
        }
    }
}

impl PartialEq for Rational {
    fn eq(&self, other: &Self) -> bool {
        (self.num as i128) * (other.den as i128) == (other.num as i128) * (self.den as i128)
    }
}

impl Eq for Rational {}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> Ordering {
        let lhs = (self.num as i128) * (other.den as i128);
        let rhs = (other.num as i128) * (self.den as i128);
        lhs.cmp(&rhs)
    }
}

impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.num, self.den)
    }
}

/// Exact source timestamp: integer `pts` in `time_base` units.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct MediaTimestamp {
    pub pts: i64,
    pub time_base: Rational,
}

impl MediaTimestamp {
    pub fn new(pts: i64, time_base: Rational) -> Self {
        Self { pts, time_base }
    }

    pub fn from_micros(us: i64) -> Self {
        Self {
            pts: us,
            time_base: Rational::MICROS,
        }
    }

    /// Convert to integer microseconds using `i128` intermediate math (rounded to nearest).
    pub fn to_micros(&self) -> i64 {
        if self.time_base.den <= 0 {
            return 0;
        }
        let num = (self.pts as i128) * (self.time_base.num as i128) * 1_000_000i128;
        let den = self.time_base.den as i128;
        let half = den / 2;
        let rounded = if num >= 0 {
            (num + half) / den
        } else {
            (num - half) / den
        };
        rounded.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }

    /// Convert to seconds for UI display / player seeking only.
    pub fn to_secs_f64(&self) -> f64 {
        if self.time_base.den <= 0 {
            return 0.0;
        }
        (self.pts as f64) * (self.time_base.num as f64) / (self.time_base.den as f64)
    }

    /// Format as `HH:MM:SS.mmm` (UI edge).
    pub fn format_hms_ms(&self) -> String {
        format_micros_hms_ms(self.to_micros())
    }

    /// Format compactly as `MM:SS` or `H:MM:SS` for the HUD.
    pub fn format_compact(&self) -> String {
        format_micros_compact(self.to_micros())
    }
}

impl PartialEq for MediaTimestamp {
    fn eq(&self, other: &Self) -> bool {
        let lhs = (self.pts as i128) * (self.time_base.num as i128) * (other.time_base.den as i128);
        let rhs =
            (other.pts as i128) * (other.time_base.num as i128) * (self.time_base.den as i128);
        lhs == rhs
    }
}

impl Eq for MediaTimestamp {}

impl PartialOrd for MediaTimestamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MediaTimestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        let lhs = (self.pts as i128) * (self.time_base.num as i128) * (other.time_base.den as i128);
        let rhs =
            (other.pts as i128) * (other.time_base.num as i128) * (self.time_base.den as i128);
        lhs.cmp(&rhs)
    }
}

pub fn format_micros_hms_ms(us: i64) -> String {
    let neg = us < 0;
    let abs_ms = (us.unsigned_abs() + 500) / 1000;
    let ms = abs_ms % 1000;
    let total_secs = abs_ms / 1000;
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = total_secs / 3600;
    if neg {
        format!("-{hours:02}:{mins:02}:{secs:02}.{ms:03}")
    } else {
        format!("{hours:02}:{mins:02}:{secs:02}.{ms:03}")
    }
}

pub fn format_micros_compact(us: i64) -> String {
    let neg = us < 0;
    let total_secs = us.unsigned_abs() / 1_000_000;
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = total_secs / 3600;
    let prefix = if neg { "-" } else { "" };
    if hours > 0 {
        format!("{prefix}{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{prefix}{mins:02}:{secs:02}")
    }
}

pub fn format_secs_compact(secs: f64) -> String {
    if !secs.is_finite() {
        return "00:00".to_string();
    }
    format_micros_compact((secs * 1_000_000.0).round() as i64)
}

pub fn format_secs_hms_ms(secs: f64) -> String {
    if !secs.is_finite() {
        return "00:00:00.000".to_string();
    }
    format_micros_hms_ms((secs * 1_000_000.0).round() as i64)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a.max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rational_comparison_uses_i128_cross_multiply() {
        let a = Rational::new(1001, 24000).unwrap();
        let b = Rational::new(1, 24).unwrap();
        assert!(a > b);
        let c = Rational::new(2002, 48000).unwrap();
        assert_eq!(a, c);
    }

    #[test]
    fn timestamp_micros_and_formatting() {
        let tb = Rational::new(1, 90_000).unwrap();
        let ts = MediaTimestamp::new(90_000 * 12 + 31_050, tb); // 12.345 s
        assert_eq!(ts.to_micros(), 12_345_000);
        assert_eq!(ts.format_hms_ms(), "00:00:12.345");
        assert_eq!(ts.format_compact(), "00:12");
    }

    #[test]
    fn timestamps_keep_hours_past_one_hour() {
        assert_eq!(format_secs_compact(3599.0), "59:59");
        assert_eq!(format_secs_compact(3600.0), "1:00:00");
        assert_eq!(format_secs_compact(3661.0), "1:01:01");
        assert_eq!(format_secs_compact(36000.0), "10:00:00");
        assert_eq!(format_secs_hms_ms(3600.0), "01:00:00.000");
        assert_eq!(format_secs_hms_ms(3661.25), "01:01:01.250");
        assert_eq!(format_micros_compact(-3_600_000_000), "-1:00:00");
    }
}
