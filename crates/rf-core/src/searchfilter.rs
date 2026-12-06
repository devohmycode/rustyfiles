//! What a search text asks of a file's size and date, beside its name: `kind:video size:>1GB`, `ext:pdf modified:thisweek`.
//!
//! The name index knows names only, so these words are taken out of the text before the name is looked for ([`split`]), and the
//! files found are then kept or left by their size and date ([`Check::keeps`]). The words, with or without the `=` Windows' own
//! search writes after the colon:
//!
//! | word | means |
//! |---|---|
//! | `size:>1GB`, `size:>=1GB`, `size:<10MB`, `size:<=10MB` | larger or smaller than; `KB`, `MB`, `GB`, `TB` (or `Ko`, `Mo`, `Go`, `To`) count in 1024s, as sizes are shown |
//! | `size:1GB` | that size or more |
//! | `size:10MB..1GB` | from the first to the second |
//! | `size:empty`, `tiny`, `small`, `medium`, `large`, `huge`, `gigantic` | Explorer's groups: 0, up to 16 KB, 16 KB to 1 MB, 1 to 128 MB, 128 MB to 1 GB, 1 to 4 GB, over 4 GB |
//! | `modified:today`, `yesterday`, `thisweek`, `lastweek`, `thismonth`, `lastmonth`, `thisyear`, `lastyear` | the last change in that period (weeks begin on Monday) |
//! | `modified:2026-12-06`, `modified:2026-12`, `modified:2026` | on that day, in that month, in that year |
//! | `modified:>2026-01-01`, `>=`, `<`, `<=`, `modified:2026-01..2026-03` | after, from, before, up to, from the first to the end of the second |
//!
//! `size` is also `boyut` and `taille`; `modified` is also `datemodified`, `date`, `tarih` and `değiştirilme`. A size asks for files:
//! folders are left out of a search that has one. Shared with the macOS app, which has no Windows to ask.

use chrono::{DateTime, Datelike, Days, Local, Months, NaiveDate, TimeZone};

/// A period named from today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Period {
    Today,
    Yesterday,
    ThisWeek,
    LastWeek,
    ThisMonth,
    LastMonth,
    ThisYear,
    LastYear,
}

/// The dates a search asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum When {
    Named(Period),
    /// From the start of `from` (the first day) to the start of `to` (the first day not asked for); either may be open.
    Between { from: Option<NaiveDate>, to: Option<NaiveDate> },
}

/// The size and the date words of a search text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Criteria {
    /// At least the first number of bytes and less than the second.
    pub size: Option<(u64, u64)>,
    pub modified: Option<When>,
}

const SIZE_KEYS: [&str; 3] = ["size", "boyut", "taille"];
const DATE_KEYS: [&str; 6] = ["modified", "datemodified", "date", "tarih", "değiştirilme", "degistirilme"];

/// The text without its size and date words, and what those words ask. A word that only looks like one (`size:` with nothing a size
/// can be read from) stays in the text as part of the name. A second word of the same kind replaces the first.
pub fn split(text: &str) -> (String, Criteria) {
    let mut rest = Vec::new();
    let mut c = Criteria::default();
    for word in text.split_whitespace() {
        let Some((key, value)) = word.split_once(':') else {
            rest.push(word);
            continue;
        };
        let key = key.to_lowercase();
        let value = value.strip_prefix('=').unwrap_or(value);
        if SIZE_KEYS.contains(&key.as_str())
            && let Some(s) = size_value(value)
        {
            c.size = Some(s);
        } else if DATE_KEYS.contains(&key.as_str())
            && let Some(w) = date_value(value)
        {
            c.modified = Some(w);
        } else {
            rest.push(word);
        }
    }
    (rest.join(" "), c)
}

/// A number of bytes: `1.5GB`, `1,5Go`, `300k`, `4096`.
fn bytes(s: &str) -> Option<u64> {
    let s = s.trim();
    let digits = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(s.len());
    let (number, unit) = s.split_at(digits);
    let number: f64 = number.replace(',', ".").parse().ok()?;
    let unit: u64 = match unit.to_lowercase().as_str() {
        "" | "b" | "o" => 1,
        "k" | "kb" | "ko" | "kib" => 1 << 10,
        "m" | "mb" | "mo" | "mib" => 1 << 20,
        "g" | "gb" | "go" | "gib" => 1 << 30,
        "t" | "tb" | "to" | "tib" => 1 << 40,
        _ => return None,
    };
    let n = number * unit as f64;
    (n.is_finite() && n >= 0.0).then(|| n.round().min(u64::MAX as f64) as u64)
}

fn size_value(v: &str) -> Option<(u64, u64)> {
    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    let named = match v.to_lowercase().as_str() {
        "empty" => Some((0, 1)),
        "tiny" => Some((0, 16 * KB)),
        "small" => Some((16 * KB, MB)),
        "medium" => Some((MB, 128 * MB)),
        "large" => Some((128 * MB, GB)),
        "huge" => Some((GB, 4 * GB)),
        "gigantic" => Some((4 * GB, u64::MAX)),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if let Some((a, b)) = v.split_once("..") {
        let (a, b) = (bytes(a)?, bytes(b)?);
        return (a <= b).then_some((a, b.saturating_add(1)));
    }
    if let Some(n) = v.strip_prefix(">=") {
        return Some((bytes(n)?, u64::MAX));
    }
    if let Some(n) = v.strip_prefix("<=") {
        return Some((0, bytes(n)?.saturating_add(1)));
    }
    if let Some(n) = v.strip_prefix('>') {
        return Some((bytes(n)?.saturating_add(1), u64::MAX));
    }
    if let Some(n) = v.strip_prefix('<') {
        return Some((0, bytes(n)?));
    }
    Some((bytes(v)?, u64::MAX))
}

/// A day, a month or a year (`2026-12-06`, `2026-12`, `2026`): its first day and the first day after it.
fn period_of(s: &str) -> Option<(NaiveDate, NaiveDate)> {
    let parts: Vec<&str> = s.split(['-', '.', '/']).collect();
    let num = |i: usize| parts.get(i).and_then(|p| p.parse::<u32>().ok());
    match parts.len() {
        1 if s.len() == 4 => {
            let y = num(0)? as i32;
            Some((NaiveDate::from_ymd_opt(y, 1, 1)?, NaiveDate::from_ymd_opt(y + 1, 1, 1)?))
        }
        2 => {
            let first = NaiveDate::from_ymd_opt(num(0)? as i32, num(1)?, 1)?;
            Some((first, first.checked_add_months(Months::new(1))?))
        }
        3 => {
            let day = NaiveDate::from_ymd_opt(num(0)? as i32, num(1)?, num(2)?)?;
            Some((day, day.succ_opt()?))
        }
        _ => None,
    }
}

fn date_value(v: &str) -> Option<When> {
    let named = match v.to_lowercase().replace(['-', '_'], "").as_str() {
        "today" | "bugün" | "bugun" => Some(Period::Today),
        "yesterday" | "dün" | "dun" => Some(Period::Yesterday),
        "thisweek" | "buhafta" => Some(Period::ThisWeek),
        "lastweek" | "geçenhafta" | "gecenhafta" => Some(Period::LastWeek),
        "thismonth" | "buay" => Some(Period::ThisMonth),
        "lastmonth" | "geçenay" | "gecenay" => Some(Period::LastMonth),
        "thisyear" | "buyıl" | "buyil" => Some(Period::ThisYear),
        "lastyear" | "geçenyıl" | "gecenyil" => Some(Period::LastYear),
        _ => None,
    };
    if let Some(p) = named {
        return Some(When::Named(p));
    }
    let between = |from, to| Some(When::Between { from, to });
    if let Some((a, b)) = v.split_once("..") {
        let (a, b) = (period_of(a)?, period_of(b)?);
        return (a.0 < b.1).then_some(When::Between { from: Some(a.0), to: Some(b.1) });
    }
    if let Some(d) = v.strip_prefix(">=") {
        return between(Some(period_of(d)?.0), None);
    }
    if let Some(d) = v.strip_prefix("<=") {
        return between(None, Some(period_of(d)?.1));
    }
    if let Some(d) = v.strip_prefix('>') {
        return between(Some(period_of(d)?.1), None);
    }
    if let Some(d) = v.strip_prefix('<') {
        return between(None, Some(period_of(d)?.0));
    }
    let (from, to) = period_of(v)?;
    between(Some(from), Some(to))
}

/// The start of a day in local time, in Unix milliseconds (a day that begins inside a clock change begins at its first real minute).
fn start_ms(d: NaiveDate) -> i64 {
    let midnight = d.and_hms_opt(0, 0, 0).unwrap_or_default();
    Local.from_local_datetime(&midnight).earliest().map_or_else(|| midnight.and_utc().timestamp_millis(), |t| t.timestamp_millis())
}

impl Criteria {
    pub fn is_empty(&self) -> bool {
        self.size.is_none() && self.modified.is_none()
    }

    /// The criteria as of `now` (a named period is a different one tomorrow).
    pub fn at(&self, now: DateTime<Local>) -> Check {
        let today = now.date_naive();
        let monday = today - Days::new(today.weekday().num_days_from_monday() as u64);
        let month = today.with_day(1).unwrap_or(today);
        let year = NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today);
        let next_month = |d: NaiveDate| d.checked_add_months(Months::new(1)).unwrap_or(d);
        let prev_month = |d: NaiveDate| d.checked_sub_months(Months::new(1)).unwrap_or(d);
        let year_shift = |d: NaiveDate, by: i32| NaiveDate::from_ymd_opt(d.year() + by, 1, 1).unwrap_or(d);
        let modified = self.modified.as_ref().map(|w| {
            let (from, to) = match w {
                When::Named(p) => {
                    let (a, b) = match p {
                        Period::Today => (today, today + Days::new(1)),
                        Period::Yesterday => (today - Days::new(1), today),
                        Period::ThisWeek => (monday, monday + Days::new(7)),
                        Period::LastWeek => (monday - Days::new(7), monday),
                        Period::ThisMonth => (month, next_month(month)),
                        Period::LastMonth => (prev_month(month), month),
                        Period::ThisYear => (year, year_shift(year, 1)),
                        Period::LastYear => (year_shift(year, -1), year),
                    };
                    (Some(a), Some(b))
                }
                When::Between { from, to } => (*from, *to),
            };
            (from.map_or(i64::MIN, start_ms), to.map_or(i64::MAX, start_ms))
        });
        Check { size: self.size, modified }
    }
}

/// [`Criteria`] made concrete for one search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Check {
    size: Option<(u64, u64)>,
    /// Unix milliseconds: from the first, before the second.
    modified: Option<(i64, i64)>,
}

impl Check {
    /// Whether a file (or folder) found by its name is kept. A folder has no size of its own here: a search with a size keeps files
    /// only. An unknown date (0) is never in a period.
    pub fn keeps(&self, is_dir: bool, size: u64, modified_ms: i64) -> bool {
        if let Some((lo, hi)) = self.size
            && (is_dir || size < lo || size >= hi)
        {
            return false;
        }
        if let Some((from, to)) = self.modified
            && (modified_ms == 0 || modified_ms < from || modified_ms >= to)
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KB: u64 = 1 << 10;
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;

    fn size(text: &str) -> Option<(u64, u64)> {
        split(text).1.size
    }

    #[test]
    fn size_and_date_words_leave_the_text_and_the_rest_keeps_its_order() {
        let (rest, c) = split("kind:video  vacances size:>1GB 2026");
        assert_eq!(rest, "kind:video vacances 2026");
        assert_eq!(c.size, Some((GB + 1, u64::MAX)));
        assert_eq!(c.modified, None);
        let (rest, c) = split("ext:pdf modified:thisweek");
        assert_eq!(rest, "ext:pdf");
        assert_eq!(c.modified, Some(When::Named(Period::ThisWeek)));
        assert!(!c.is_empty());
        // nothing that reads as a size or a date: the word is part of the name, as before
        assert_eq!(split("size:big rapport"), ("size:big rapport".to_string(), Criteria::default()));
        assert_eq!(split("date:soon"), ("date:soon".to_string(), Criteria::default()));
        assert!(split("rapport").1.is_empty());
        // the later word wins
        assert_eq!(size("size:<1MB size:>2MB"), Some((2 * MB + 1, u64::MAX)));
    }

    #[test]
    fn sizes_read_as_explorer_shows_them() {
        assert_eq!(size("size:>=1GB"), Some((GB, u64::MAX)));
        assert_eq!(size("size:<10MB"), Some((0, 10 * MB)));
        assert_eq!(size("size:<=10MB"), Some((0, 10 * MB + 1)));
        assert_eq!(size("size:1.5GB"), Some((GB + GB / 2, u64::MAX)));
        assert_eq!(size("size:1,5Go"), Some((GB + GB / 2, u64::MAX)));
        assert_eq!(size("taille:>500Ko"), Some((500 * KB + 1, u64::MAX)));
        assert_eq!(size("boyut:=300k"), Some((300 * KB, u64::MAX)));
        assert_eq!(size("Size:4096"), Some((4096, u64::MAX)));
        assert_eq!(size("size:10MB..1GB"), Some((10 * MB, GB + 1)));
        assert_eq!(size("size:1GB..10MB"), None, "backwards");
        assert_eq!(size("size:huge"), Some((GB, 4 * GB)));
        assert_eq!(size("size:empty"), Some((0, 1)));
        assert_eq!(size("size:gigantic"), Some((4 * GB, u64::MAX)));
        assert_eq!(size("size:>1XB"), None);
        assert_eq!(size("size:"), None);
    }

    #[test]
    fn dates_are_a_day_a_month_or_a_year_and_compare_by_their_ends() {
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();
        let when = |t: &str| split(t).1.modified;
        assert_eq!(when("modified:2026-12-06"), Some(When::Between { from: Some(d(2026, 12, 6)), to: Some(d(2026, 12, 7)) }));
        assert_eq!(when("date:2026-12"), Some(When::Between { from: Some(d(2026, 12, 1)), to: Some(d(2027, 1, 1)) }));
        assert_eq!(when("tarih:2026"), Some(When::Between { from: Some(d(2026, 1, 1)), to: Some(d(2027, 1, 1)) }));
        assert_eq!(when("modified:>2026-01"), Some(When::Between { from: Some(d(2026, 2, 1)), to: None }));
        assert_eq!(when("modified:>=2026-01"), Some(When::Between { from: Some(d(2026, 1, 1)), to: None }));
        assert_eq!(when("modified:<2026-01-15"), Some(When::Between { from: None, to: Some(d(2026, 1, 15)) }));
        assert_eq!(when("modified:<=2026-01-15"), Some(When::Between { from: None, to: Some(d(2026, 1, 16)) }));
        assert_eq!(when("datemodified:=2026-01..2026-03"), Some(When::Between { from: Some(d(2026, 1, 1)), to: Some(d(2026, 4, 1)) }));
        assert_eq!(when("modified:2026-02-30"), None);
        assert_eq!(when("modified:last-week"), Some(When::Named(Period::LastWeek)));
        assert_eq!(when("tarih:bugün"), Some(When::Named(Period::Today)));
    }

    #[test]
    fn named_periods_are_counted_from_today_with_weeks_from_monday() {
        let ms = |y, m, d| start_ms(NaiveDate::from_ymd_opt(y, m, d).unwrap());
        // a Wednesday afternoon
        let now = Local.from_local_datetime(&NaiveDate::from_ymd_opt(2026, 12, 9).unwrap().and_hms_opt(15, 0, 0).unwrap()).unwrap();
        let check = |t: &str| split(t).1.at(now).modified.unwrap();
        assert_eq!(check("modified:today"), (ms(2026, 12, 9), ms(2026, 12, 10)));
        assert_eq!(check("modified:yesterday"), (ms(2026, 12, 8), ms(2026, 12, 9)));
        assert_eq!(check("modified:thisweek"), (ms(2026, 12, 7), ms(2026, 12, 14)));
        assert_eq!(check("modified:lastweek"), (ms(2026, 11, 30), ms(2026, 12, 7)));
        assert_eq!(check("modified:thismonth"), (ms(2026, 12, 1), ms(2027, 1, 1)));
        assert_eq!(check("modified:lastmonth"), (ms(2026, 11, 1), ms(2026, 12, 1)));
        assert_eq!(check("modified:thisyear"), (ms(2026, 1, 1), ms(2027, 1, 1)));
        assert_eq!(check("modified:lastyear"), (ms(2025, 1, 1), ms(2026, 1, 1)));
        assert_eq!(check("modified:>2026-12-01"), (ms(2026, 12, 2), i64::MAX));
    }

    #[test]
    fn a_file_is_kept_when_its_size_and_date_are_in_range_and_a_size_leaves_folders_out() {
        let now = Local::now();
        let c = split("size:>1MB").1.at(now);
        assert!(c.keeps(false, 2 * MB, 0), "no date asked: an unknown date does not matter");
        assert!(!c.keeps(false, MB, 1));
        assert!(!c.keeps(true, 0, 1), "a folder has no size of its own");
        let c = split("modified:2026-12-06").1.at(now);
        let noon = start_ms(NaiveDate::from_ymd_opt(2026, 12, 6).unwrap()) + 12 * 3_600_000;
        assert!(c.keeps(true, 0, noon), "a date alone keeps folders");
        assert!(!c.keeps(false, 5, noon + 24 * 3_600_000));
        assert!(!c.keeps(false, 5, 0), "an unknown date is in no period");
        let both = split("size:<1KB modified:2026-12-06").1.at(now);
        assert!(both.keeps(false, 10, noon));
        assert!(!both.keeps(false, 2 * KB, noon));
        assert!(Criteria::default().at(now).keeps(true, 0, 0));
    }
}
