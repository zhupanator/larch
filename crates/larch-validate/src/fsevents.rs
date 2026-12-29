//! A hint that macOS's service for file changes may soon grow without end.
//!
//! On one Mac `fseventsd` did so, and its memory didn't fall again. Others report
//! it too, and guess that it comes after a number of clean-ups, for which the
//! context switches are a rough hint (#10207). They are only told: no validation
//! fails or waits because of them.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use crate::host::{Host, Step, TOP};
use crate::queue::{Queue, Request};

/// Begins the line. No program writes this, so the line is told from a log.
const NAME: &str = "fseventsd of this Mac: ";
/// `top` takes a second. A look that takes longer isn't worth the wait.
const WITHIN: Duration = Duration::from_secs(5);
/// From this many context switches on, a restart is advised: about half of what
/// others saw when the growth began.
pub const RESTART_SWITCHES: u64 = 80_000_000;
/// `make heavy` starts nothing from here on. Like the limit above it is a guess
/// until the cost of our loads is measured.
pub const HEAVY_SWITCHES: u64 = RESTART_SWITCHES;
/// `make heavy` starts nothing, and stops its run, when `fseventsd` has this
/// much. A guess too: a healthy one was seen with 5 to 20 MB.
pub const HEAVY_LIMIT_KIB: u64 = 200 * 1024;
/// A line for each run, since old requests are removed.
pub const HISTORY: &str = "fseventsd.log";

pub struct Look {
    pid: u32,
    pub switches: u64,
    /// As `top` writes it, such as `17M`. Not the resident size that the memory
    /// guard takes from `ps`, so the two can differ.
    footprint: String,
}

/// macOS gives the context switches without root rights through `top` alone.
/// The reason of a failure is one line, without the output of the program.
pub fn look(host: &dyn Host) -> Result<Look, String> {
    let argv = [TOP, "-l", "1", "-stats", "pid,csw,mem,command"];
    let mut step = Step::new(TOP, Path::new("/"), &argv);
    step.within = Some(WITHIN);
    let (code, text) = host
        .capture(&step)
        .map_err(|why| why.lines().next().unwrap_or_default().to_owned())?;
    text.lines()
        .filter(|_| code == Some(0))
        .find_map(parse)
        .ok_or_else(|| "`top` did not show it".to_owned())
}

fn parse(row: &str) -> Option<Look> {
    let words: Vec<&str> = row.split_whitespace().collect();
    let [pid, switches, footprint, "fseventsd"] = words[..] else {
        return None;
    };
    // `top` marks what has changed since its last sample.
    let plain = |word: &str| word.trim_end_matches(['+', '-']).to_owned();
    Some(Look {
        pid: pid.parse().ok()?,
        switches: plain(switches).parse().ok()?,
        footprint: plain(footprint),
    })
}

/// What a look says, with what was added since an earlier one. When only the
/// earlier one succeeded, its numbers and its advice are told again.
pub fn line(before: Option<&Look>, now: &Result<Look, String>) -> String {
    let (seen, note) = match (now, before) {
        (Ok(now), before) => {
            let added = before
                .filter(|before| before.pid == now.pid)
                .and_then(|before| now.switches.checked_sub(before.switches));
            let note = added.map(|added| format!(" ({added} during this run)"));
            (now, note.unwrap_or_default())
        }
        (Err(why), Some(before)) => (before, format!(" before the run; not read after it: {why}")),
        (Err(why), None) => return format!("{NAME}not read: {why}"),
    };
    let advice = if seen.switches >= RESTART_SWITCHES {
        ". Restart the Mac at your next convenient moment: by a rough estimate it may soon grow without end"
    } else {
        ""
    };
    let (footprint, switches) = (&seen.footprint, seen.switches);
    format!("{NAME}{footprint} footprint, {switches} context switches{note}{advice}")
}

/// Add what a run told to the history.
pub fn keep(host: &dyn Host, queue: &Queue, request: &Request, told: &str) -> Result<(), String> {
    let name = request.directory.file_name().unwrap_or_default();
    let line = format!("{} {} {told}\n", host.now(), name.to_string_lossy());
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(queue.root.join(HISTORY))
        .and_then(|mut file| file.write_all(line.as_bytes()))
        .map_err(|error| format!("{HISTORY}: {error}"))
}

/// A status without the line above, for what is published about the code.
pub fn without_line(status: &str) -> &str {
    let text = status.trim_end();
    let last = text.rfind('\n').map_or(0, |at| at + 1);
    if text[last..].starts_with(NAME) {
        &text[..last]
    } else {
        status
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, starts};
    use crate::host::{CALL, Machine};
    use std::time::Instant;

    /// A look where `top` ends so.
    fn seen(code: Option<i32>, text: &'static str) -> Result<Look, String> {
        let host = FakeHost::default();
        host.answers(move |_| Some((code, text.to_owned())));
        look(&host)
    }

    #[test]
    fn a_look_tells_both_numbers_and_what_was_added() {
        let top = "Processes: 5 total\n\nPID CSW MEM COMMAND\n\
            4 9 9M fseventsd-x\n5 79999999+ 17M+ fseventsd  \n";
        let now = seen(Some(0), top);
        let plain = "fseventsd of this Mac: 17M footprint, 79999999 context switches";
        assert_eq!(line(None, &now), plain);
        let before = |pid, switches| Look {
            pid,
            switches,
            footprint: String::new(),
        };
        let added = format!("{plain} (9 during this run)");
        assert_eq!(line(Some(&before(5, 79_999_990)), &now), added);
        // Another process, and a count that fell.
        for other in [before(6, 1), before(5, 80_000_000)] {
            assert_eq!(line(Some(&other), &now), plain);
        }
    }

    #[test]
    fn a_failed_second_look_keeps_the_first_and_its_advice() {
        let before = seen(Some(0), "5 80000000 17M fseventsd").expect("a look");
        let line = line(Some(&before), &seen(Some(1), ""));
        let wanted = "fseventsd of this Mac: 17M footprint, 80000000 context switches before \
            the run; not read after it: `top` did not show it. Restart the Mac at your next";
        assert!(line.starts_with(wanted), "{line}");
    }

    #[test]
    fn from_80_million_on_it_advises_a_restart() {
        let line = line(None, &seen(Some(0), "5 80000000 17M fseventsd\n"));
        let advice = "80000000 context switches. Restart the Mac at your next convenient moment";
        assert!(line.contains(advice), "{line}");
    }

    #[test]
    fn a_failed_look_is_told_in_one_line_without_output() {
        for (code, text) in [
            (Some(0), ""),
            (Some(0), "5 many 17M fseventsd"),
            (Some(1), "5 7 17M fseventsd\nsecond line"),
            (None, "5 7 17M fseventsd"),
        ] {
            let wanted = "fseventsd of this Mac: not read: `top` did not show it";
            assert_eq!(line(None, &seen(code, text)), wanted);
        }
    }

    /// It needs a real program: only one shows that a stuck `top` is stopped at
    /// its own time and not at that of other calls.
    #[test]
    fn a_stuck_top_is_given_up_soon() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let mut step = Step::new(TOP, Path::new("/"), &["sh", "-c", "exec sleep 600"]);
        step.within = Some(Duration::from_millis(50));
        let began = Instant::now();
        let why = host.capture(&step).expect_err("it never ends");
        assert!(why.ends_with("and was stopped"), "{why}");
        assert!(began.elapsed() < CALL / 2);
    }

    #[test]
    fn only_its_own_last_line_is_taken_from_a_status() {
        let own = "fseventsd of this Mac: 1M footprint";
        for (status, rest) in [
            (format!("FAIL a\nb\n{own}\n"), "FAIL a\nb\n".to_owned()),
            (format!("FAIL a\n{own}\nc\n"), format!("FAIL a\n{own}\nc\n")),
            (
                "FAIL a\nfseventsd: b\n".into(),
                "FAIL a\nfseventsd: b\n".into(),
            ),
            (
                "MACHINE fseventsd grew\n".into(),
                "MACHINE fseventsd grew\n".into(),
            ),
            (String::new(), String::new()),
        ] {
            assert_eq!(without_line(&status), rest);
        }
    }
}
