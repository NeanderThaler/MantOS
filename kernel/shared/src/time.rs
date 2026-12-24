//! Hardware-independent clock and UTC calendar rules.

/// A sample that can never move the reported time backwards.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Monotonic {
    last: u64,
}

impl Monotonic {
    pub const fn new() -> Self {
        Self { last: 0 }
    }

    pub fn update(&mut self, sample: u64) -> u64 {
        if sample > self.last {
            self.last = sample;
        }
        self.last
    }
}

/// Multiplies and divides without overflowing the target's 64-bit type.
pub fn scale(value: u64, numerator: u64, denominator: u64) -> u64 {
    if denominator == 0 {
        return 0;
    }
    let result = (value as u128) * (numerator as u128) / (denominator as u128);
    result.min(u64::MAX as u128) as u64
}

/// Extends the Pi's wrapping 1 MHz counter from successive raw samples.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Timer32 {
    last_raw: u32,
    elapsed: u64,
}

impl Timer32 {
    pub const fn new(raw: u32) -> Self {
        Self { last_raw: raw, elapsed: 0 }
    }

    /// Must be called at least once per wrap of the counter.
    pub fn read(&mut self, raw: u32) -> u64 {
        self.elapsed += u64::from(raw.wrapping_sub(self.last_raw));
        self.last_raw = raw;
        self.elapsed
    }
}

/// A UTC date anchored to the machine's monotonic microsecond clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WallClock {
    seconds: u64,
    micros: u64,
    known: bool,
}

impl WallClock {
    pub const fn new() -> Self {
        Self { seconds: 0, micros: 0, known: false }
    }

    pub fn set(&mut self, seconds: u64, micros: u64) {
        self.seconds = seconds;
        self.micros = micros;
        self.known = true;
    }

    pub fn get(&self, micros: u64) -> Option<u64> {
        if !self.known {
            return None;
        }
        let elapsed = micros.checked_sub(self.micros).unwrap_or(0) / 1_000_000;
        Some(self.seconds.saturating_add(elapsed))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DateTime {
    pub year: i64,
    pub month: u64,
    pub day: u64,
    pub hour: u64,
    pub minute: u64,
    pub second: u64,
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn month_days(year: i64, month: u64) -> Option<u64> {
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => return None,
    })
}

/// Days since 1970-01-01, using the proleptic Gregorian calendar.
pub fn days_from_civil(year: i64, month: u64, day: u64) -> Option<i64> {
    if !(1..=12).contains(&month) || day == 0 || day > month_days(year, month)? {
        return None;
    }
    let adjusted_year = year - i64::from(month <= 2);
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let month_prime = month as i64 + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

pub fn civil_from_days(days: i64) -> (i64, u64, u64) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 { shifted } else { shifted - 146_096 } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    (year, month as u64, day as u64)
}

pub fn unix_from_civil(
    year: i64,
    month: u64,
    day: u64,
    hour: u64,
    minute: u64,
    second: u64,
) -> Option<u64> {
    if year < 1970 || hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    let seconds = (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)?;
    Some(seconds)
}

/// FAT timestamps have no zone and are interpreted as UTC by MantOS.
pub fn fat_time(date: u16, time: u16) -> u64 {
    if date == 0 {
        return 0;
    }
    let year = i64::from(date >> 9) + 1980;
    let month = u64::from((date >> 5) & 15);
    let day = u64::from(date & 31);
    let hour = u64::from(time >> 11);
    let minute = u64::from((time >> 5) & 63);
    let second = u64::from(time & 31) * 2;
    unix_from_civil(year, month, day, hour, minute, second).unwrap_or(0)
}

pub fn fat_datetime(seconds: u64) -> Option<(u16, u16)> {
    let maximum = unix_from_civil(2107, 12, 31, 23, 59, 58)?;
    if seconds > maximum {
        return None;
    }
    let date = from_unix(seconds & !1);
    if !(1980..=2107).contains(&date.year) {
        return None;
    }
    let date = ((date.year - 1980) as u16) << 9
        | (date.month as u16) << 5
        | date.day as u16;
    let time = (date_hour(seconds) as u16) << 11
        | (((seconds % 3600) / 60) as u16) << 5
        | ((seconds % 60) / 2) as u16;
    Some((date, time))
}

fn date_hour(seconds: u64) -> u64 {
    seconds % 86_400 / 3600
}

pub fn from_unix(seconds: u64) -> DateTime {
    let days = (seconds / 86_400) as i64;
    let within_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    DateTime {
        year,
        month,
        day,
        hour: within_day / 3_600,
        minute: within_day % 3_600 / 60,
        second: within_day % 60,
    }
}

fn cmos_value(value: u8, binary: bool) -> Option<u64> {
    if binary {
        return Some(u64::from(value));
    }
    let high = value >> 4;
    let low = value & 0x0f;
    if high > 9 || low > 9 {
        return None;
    }
    Some(u64::from(high * 10 + low))
}

/// Decodes the CMOS fields. The CMOS clock is assumed to be UTC.
pub fn cmos_unix(
    second: u8,
    minute: u8,
    hour: u8,
    day: u8,
    month: u8,
    year: u8,
    century: u8,
    status: u8,
) -> Option<u64> {
    let binary = status & 4 != 0;
    let second = cmos_value(second, binary)?;
    let minute = cmos_value(minute, binary)?;
    let pm = hour & 0x80 != 0;
    let mut hour = cmos_value(hour & 0x7f, binary)?;
    if status & 2 == 0 {
        if hour == 0 || hour > 12 {
            return None;
        }
        hour = hour % 12 + if pm { 12 } else { 0 };
    } else if hour >= 24 {
        return None;
    }
    let day = cmos_value(day, binary)?;
    let month = cmos_value(month, binary)?;
    let year = cmos_value(year, binary)?;
    let century = cmos_value(century, binary).unwrap_or(0);
    let full_year = if (19..=21).contains(&century) {
        century * 100 + year
    } else if year >= 70 {
        1900 + year
    } else {
        2000 + year
    };
    if !(1970..=9999).contains(&full_year) || year > 99 {
        return None;
    }
    unix_from_civil(full_year as i64, month, day, hour, minute, second)
}

fn put_digits(output: &mut [u8; 23], at: &mut usize, value: u64, width: usize) -> bool {
    if *at + width > output.len() {
        return false;
    }
    let mut divisor = 10u64.pow(width as u32 - 1);
    for _ in 0..width {
        output[*at] = b'0' + (value / divisor % 10) as u8;
        *at += 1;
        divisor /= 10;
    }
    true
}

/// Formats `YYYY-MM-DD HH:MM:SS UTC` without allocation.
pub fn format_utc(seconds: u64, output: &mut [u8; 23]) -> Option<usize> {
    let date = from_unix(seconds);
    if !(0..=9999).contains(&date.year) {
        return None;
    }
    let fields = [
        (0, date.year as u64, 4),
        (5, date.month, 2),
        (8, date.day, 2),
        (11, date.hour, 2),
        (14, date.minute, 2),
        (17, date.second, 2),
    ];
    for (at, value, width) in fields {
        let mut at = at;
        if !put_digits(output, &mut at, value, width) {
            return None;
        }
    }
    output[4] = b'-';
    output[7] = b'-';
    output[10] = b' ';
    output[13] = b':';
    output[16] = b':';
    output[19..23].copy_from_slice(b" UTC");
    Some(23)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_and_wide_scaling_do_not_go_back_or_overflow() {
        let mut monotonic = Monotonic::new();
        assert_eq!(monotonic.update(100), 100);
        assert_eq!(monotonic.update(99), 100);
        assert_eq!(scale(u64::MAX, 2, 1), u64::MAX);
        assert_eq!(scale(10, 1, 0), 0);
    }

    #[test]
    fn pi_counter_extends_across_a_wrap() {
        let mut timer = Timer32::new(u32::MAX - 5_000);
        assert_eq!(timer.read(4_999), 10_000);
        assert_eq!(timer.read(9_999), 15_000);
        assert_eq!(timer.read(9_999), 15_000);
        assert_eq!(timer.read(14_999), 20_000);
    }

    #[test]
    fn pi_counter_keeps_time_after_a_late_tick() {
        let mut timer = Timer32::new(0);
        assert_eq!(timer.read(5_000), 5_000);
        assert_eq!(timer.read(25_000), 25_000);
        assert_eq!(timer.read(30_000), 30_000);
        assert_eq!(timer.read(30_000), 30_000);
    }

    #[test]
    fn wall_clock_uses_microseconds() {
        let mut clock = WallClock::new();
        clock.set(100, 2_000_000);
        assert_eq!(clock.get(2_000_000), Some(100));
        assert_eq!(clock.get(102_000_000), Some(200));
        assert_eq!(clock.get(101_999_999), Some(199));
    }

    #[test]
    fn calendar_handles_epoch_leap_years_2000_and_2100() {
        assert_eq!(unix_from_civil(1970, 1, 1, 0, 0, 0), Some(0));
        assert_eq!(unix_from_civil(2000, 2, 29, 0, 0, 0), Some(951_782_400));
        assert_eq!(unix_from_civil(2100, 2, 29, 0, 0, 0), None);
        let february = unix_from_civil(2100, 2, 28, 0, 0, 0).unwrap();
        let march = unix_from_civil(2100, 3, 1, 0, 0, 0).unwrap();
        assert_eq!(march - february, 86_400);
        for seconds in [0, 951_782_400, march, 4_000_000_000] {
            let date = from_unix(seconds);
            assert_eq!(
                unix_from_civil(date.year, date.month, date.day, date.hour, date.minute, date.second),
                Some(seconds)
            );
        }
    }

    #[test]
    fn cmos_decodes_bcd_binary_and_twelve_hour_values() {
        assert_eq!(cmos_unix(0x05, 0x14, 0x17, 0x23, 0x12, 0x26, 0x20, 2), Some(1_798_046_045));
        assert_eq!(cmos_unix(5, 14, 17, 23, 12, 26, 20, 6), Some(1_798_046_045));
        assert_eq!(cmos_unix(0, 0, 0x80 | 0x12, 1, 1, 0x26, 0x20, 2), Some(1_767_225_600 + 12 * 3_600));
        assert_eq!(cmos_unix(0, 0, 25, 1, 1, 26, 20, 2), None);
    }

    #[test]
    fn fat_dates_are_utc_and_validate_leap_days() {
        let date = ((2024 - 1980) << 9) | (2 << 5) | 29;
        let time = (12 << 11) | (34 << 5) | 28;
        assert_eq!(fat_time(date, time), 1_709_210_096);
        assert_eq!(fat_datetime(fat_time(date, time)), Some((date, time)));
        assert_eq!(fat_time(((2023 - 1980) << 9) | (2 << 5) | 29, time), 0);
        assert_eq!(fat_time(0, time), 0);
        assert_eq!(fat_time(date, 24 << 11), 0);
        assert_eq!(fat_datetime(u64::MAX), None);
    }

    #[test]
    fn utc_text_has_the_requested_shape() {
        let seconds = unix_from_civil(2026, 12, 23, 17, 14, 5).unwrap();
        let mut output = [0; 23];
        assert_eq!(format_utc(seconds, &mut output), Some(23));
        assert_eq!(&output, b"2026-12-23 17:14:05 UTC");
    }
}
