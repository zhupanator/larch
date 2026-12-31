//! Who holds a lock file or a landing's ticket (#9776): the pid its line
//! starts with and, on lines written since, when that process started, so a
//! process given a dead holder's number is not taken for it.

use crate::process_identity::ProcessBirthIdentity;

/// What comes before the start in a line: `<pid> …\tstarted <identity>\n`.
const STARTED: &str = "\tstarted ";

/// The pid a line starts with.
#[must_use]
pub fn pid(line: &str) -> Option<u32> {
    line.split_whitespace().next()?.parse().ok()
}

/// `line` with its process's `start`, where one could be read.
#[must_use]
pub fn with_start(line: &str, start: Option<&str>) -> String {
    let text = line.strip_suffix('\n').unwrap_or(line);
    start.map_or_else(
        || format!("{text}\n"),
        |start| format!("{text}{STARTED}{start}\n"),
    )
}

/// A line without its start, and the start. A start cut short or not
/// readable is none, so it proves nothing.
#[must_use]
pub fn split_start(line: &str) -> (&str, Option<&str>) {
    let text = line.strip_suffix('\n').unwrap_or(line);
    let Some((rest, start)) = text.rsplit_once(STARTED) else {
        return (text, None);
    };
    let whole = line.ends_with('\n') && ProcessBirthIdentity::parse_wire_value(start).is_some();
    (rest, whole.then_some(start))
}

/// Whether a line says a start, readable or not.
#[must_use]
pub fn says_start(line: &str) -> bool {
    line.contains(STARTED)
}

/// A line as a message names its holder: without its start.
#[must_use]
pub fn shown(line: &str) -> &str {
    split_start(line).0.trim()
}

/// Whether another process now has the holder's number: both starts are known
/// and differ. A start that isn't known proves nothing.
#[must_use]
pub fn replaced(recorded: Option<&str>, now: Option<&str>) -> bool {
    matches!((recorded, now), (Some(recorded), Some(now)) if recorded != now)
}

/// Whether two starts that `ps` printed may be those of one process.
///
/// They are the same time, or differ as two time zones do: by whole quarters of
/// an hour, and by 26 hours at most. One that can't be read proves nothing.
#[must_use]
pub fn may_be_one_start(recorded: &str, now: &str) -> bool {
    let time = |text| {
        jiff::fmt::strtime::parse("%a %b %d %H:%M:%S %Y", text)
            .and_then(|time| time.to_datetime())
            .ok()
    };
    let (Some(recorded), Some(now)) = (time(recorded), time(now)) else {
        return true;
    };
    let apart = now.duration_since(recorded).as_secs().unsigned_abs();
    apart <= 26 * 60 * 60 && apart.is_multiple_of(15 * 60)
}

/// Whether the process that wrote `line` may still run.
///
/// A start that matches or differs settles it; without one on the line, or
/// with one that can't be compared, `living` judges the pid. A line naming no
/// pid has no holder.
pub fn held(
    line: &str,
    start_of: &dyn Fn(u32) -> Option<String>,
    living: &dyn Fn(u32) -> bool,
) -> bool {
    let Some(pid) = pid(line) else {
        return false;
    };
    let recorded = split_start(line).1;
    let now = recorded.and_then(|_| start_of(pid));
    if now.is_some() {
        return !replaced(recorded, now.as_deref());
    }
    living(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_start_tells_a_holder_from_a_process_with_its_number() {
        let line = with_start("7 s3 of o/r#1\n", Some("darwin:5:6"));
        assert_eq!(line, "7 s3 of o/r#1\tstarted darwin:5:6\n");
        assert_eq!(split_start(&line), ("7 s3 of o/r#1", Some("darwin:5:6")),);
        assert_eq!((pid(&line), shown(&line)), (Some(7), "7 s3 of o/r#1"));
        let starts = |now: Option<&'static str>| move |_| now.map(str::to_owned);
        for (now, living, holds) in [
            (Some("darwin:5:6"), false, true),
            (Some("darwin:5:7"), true, false),
            // Unread: the pid's own rule.
            (None, true, true),
            (None, false, false),
        ] {
            assert_eq!(held(&line, &starts(now), &|_| living), holds, "{now:?}");
        }
    }

    #[test]
    fn a_start_read_in_another_time_zone_may_be_the_same() {
        let recorded = "Wed Dec 30 22:14:05 2026";
        for (now, one) in [
            (recorded, true),
            ("Thu Dec 31 07:14:05 2026", true),
            ("Wed Dec 30 16:29:05 2026", true),
            ("Fri Jan  1 00:14:05 2027", true),
            // Another second, another minute, more than any two zones.
            ("Wed Dec 30 22:14:06 2026", false),
            ("Wed Dec 30 22:19:05 2026", false),
            ("Fri Jan  1 00:29:05 2027", false),
            ("no time", true),
        ] {
            assert_eq!(may_be_one_start(recorded, now), one, "{now}");
            assert_eq!(may_be_one_start(now, recorded), one, "{now}");
        }
    }

    #[test]
    fn a_line_without_a_whole_start_is_judged_by_its_pid() {
        for line in [
            "7 s3 of o/r#1\n",
            "7",
            "7 s3 of o/r#1\tstarted darwin:5:6",
            "7 s3 of o/r#1\tstarted darwin:5\n",
        ] {
            let other = |_| Some("darwin:9:9".to_owned());
            assert!(held(line, &other, &|_| true), "{line:?}");
            assert!(!held(line, &other, &|_| false), "{line:?}");
            assert_eq!(says_start(line), line.contains("darwin"), "{line:?}");
        }
        assert!(!held("", &|_| None, &|_| true));
        assert_eq!(with_start("7 x\n", None), "7 x\n");
        assert!(!replaced(None, Some("a")) && !replaced(Some("a"), None));
    }
}
