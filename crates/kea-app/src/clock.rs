//! The clock and the calendar of this computer, for what happened at a time.

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// A second, as the clock and the calendar here show it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Moment {
    /// The number of the day, so that two of them can be compared.
    pub day: i64,
    year: i32,
    month: usize,
    date: i32,
    weekday: usize,
    hour: i32,
    minute: i32,
}

/// `since`: in seconds since 1970.
#[allow(unsafe_code)] // Only the system knows its time zone.
pub fn here(since: u64) -> Moment {
    let seconds = libc::time_t::try_from(since).unwrap_or(0);
    // SAFETY: It is plain data for which zeros are valid.
    let mut at: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: Reads one local, and writes to another one.
    if unsafe { libc::localtime_r(&seconds, &mut at) }.is_null() {
        return Moment::default();
    }
    Moment {
        day: (seconds + at.tm_gmtoff).div_euclid(24 * 60 * 60),
        year: at.tm_year + 1900,
        month: usize::try_from(at.tm_mon).unwrap_or(0),
        date: at.tm_mday,
        weekday: usize::try_from(at.tm_wday).unwrap_or(0),
        hour: at.tm_hour,
        minute: at.tm_min,
    }
}

impl Moment {
    /// `is_24`: without AM and PM.
    pub fn time(&self, is_24: bool) -> String {
        let (hour, minute) = (self.hour, self.minute);
        if is_24 {
            return format!("{hour:02}:{minute:02}");
        }
        let half = if hour < 12 { "AM" } else { "PM" };
        let hour = match hour % 12 {
            0 => 12,
            hour => hour,
        };
        format!("{hour}:{minute:02} {half}")
    }

    /// The name of its day, as one says it at `now`.
    pub fn date(&self, now: &Moment) -> String {
        let name = |names: &[&'static str], nth| names.get(nth).copied().unwrap_or_default();
        let (day, month) = (name(&DAYS, self.weekday), name(&MONTHS, self.month));
        let date = self.date;
        match now.day - self.day {
            0 => "Today".to_owned(),
            1 => "Yesterday".to_owned(),
            _ if now.year == self.year => format!("{day}, {date} {month}"),
            _ => format!("{date} {month} {}", self.year),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noon_and_midnight_are_twelve_and_a_day_has_its_name() {
        let at = |hour, minute| Moment {
            hour,
            minute,
            ..Moment::default()
        };
        let times = [(0, 5), (9, 30), (12, 0), (23, 59)].map(|(hour, minute)| at(hour, minute));
        assert_eq!(
            times.map(|at| at.time(false)),
            ["12:05 AM", "9:30 AM", "12:00 PM", "11:59 PM"]
        );
        assert_eq!(
            times.map(|at| at.time(true)),
            ["00:05", "09:30", "12:00", "23:59"]
        );
        let day = |day, year| Moment {
            day,
            year,
            month: 11,
            date: 28,
            weekday: 1,
            ..Moment::default()
        };
        let now = day(100, 2026);
        let dates = [(100, 2026), (99, 2026), (98, 2026), (1, 2025)];
        assert_eq!(
            dates.map(|(nth, year)| day(nth, year).date(&now)),
            [
                "Today",
                "Yesterday",
                "Monday, 28 December",
                "28 December 2025"
            ]
        );
    }
}
