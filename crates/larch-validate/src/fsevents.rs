//! How near macOS's service for file changes is to growing without end.
//!
//! Past a number of clean-ups `fseventsd` stops cleaning, and only a restart of
//! the Mac helps (#10207). Its context switches are a rough hint at that number.
//! They only tell: no validation fails or waits because of them.

use std::path::Path;
use std::time::Duration;

use crate::host::{Host, Step};
use crate::pins::RESTART_SWITCHES;
use crate::run::{fseventsd, memory_kib};

const NAME: &str = "fseventsd: ";
const TOP_WITHIN: Duration = Duration::from_secs(20);

pub struct Look {
    pid: u32,
    megabytes: u64,
    switches: Result<u64, String>,
}

/// Read the memory as the memory guard does, and the context switches.
pub fn look(host: &dyn Host) -> Result<Look, String> {
    let processes = host.processes()?;
    let pid = fseventsd(&processes).next().ok_or("it does not run")?.pid;
    Ok(Look {
        pid,
        megabytes: memory_kib(&processes) / 1024,
        switches: switches(host, pid),
    })
}

/// macOS gives them without root rights through `top` alone.
fn switches(host: &dyn Host, pid: u32) -> Result<u64, String> {
    let pid = pid.to_string();
    let argv = ["top", "-l", "1", "-pid", &pid, "-stats", "pid,csw"];
    let mut step = Step::new("top", Path::new("/"), &argv);
    step.within = Some(TOP_WITHIN);
    let (code, text) = host.capture(&step)?;
    let row = text.lines().rev().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some(pid.as_str())).then(|| words.next())?
    });
    row.filter(|_| code == Some(0))
        .and_then(|count| count.trim_end_matches(['+', '-']).parse().ok())
        .ok_or_else(|| "`top` did not show them".to_owned())
}

/// What a look says, with what was added since an earlier one.
pub fn line(before: Option<&Look>, now: &Result<Look, String>) -> String {
    let now = match now {
        Ok(now) => now,
        Err(why) => return format!("{NAME}not read: {why}"),
    };
    let megabytes = now.megabytes;
    let switches = match &now.switches {
        Ok(switches) => *switches,
        Err(why) => return format!("{NAME}{megabytes} MB, context switches not read: {why}"),
    };
    let added = before
        .filter(|before| before.pid == now.pid)
        .and_then(|before| switches.checked_sub(*before.switches.as_ref().ok()?))
        .map_or_else(String::new, |added| format!(" ({added} during this run)"));
    let notice = if switches >= RESTART_SWITCHES {
        ". Restart the Mac at your next convenient moment: from about 150 million on, fseventsd may grow without end"
    } else {
        ""
    };
    format!("{NAME}{megabytes} MB, {switches} context switches{added}{notice}")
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
    use crate::fake::FakeHost;

    /// The line of a look where `top` ends so.
    fn told(code: Option<i32>, text: &'static str, before: Option<&Look>) -> String {
        let host = FakeHost::default();
        host.memory.replace(vec![17 * 1024]);
        host.answers(move |_| Some((code, text.to_owned())));
        let line = line(before, &look(&host));
        assert!(host.was_asked("top -l 1 -pid 5 -stats pid,csw"));
        line
    }

    #[test]
    fn a_look_tells_both_numbers_and_what_was_added() {
        let before = |pid, switches| Look {
            pid,
            megabytes: 17,
            switches,
        };
        let top = "Processes: 5 total\n\nPID  CSW\n5    79999999+ \n";
        let plain = "fseventsd: 17 MB, 79999999 context switches";
        assert_eq!(told(Some(0), top, None), plain);
        let added = format!("{plain} (9 during this run)");
        assert_eq!(told(Some(0), top, Some(&before(5, Ok(79_999_990)))), added);
        // Another process, a count that fell, and one that was not read.
        for other in [
            before(6, Ok(1)),
            before(5, Ok(80_000_000)),
            before(5, Err(String::new())),
        ] {
            assert_eq!(told(Some(0), top, Some(&other)), plain);
        }
    }

    #[test]
    fn from_80_million_on_it_advises_a_restart() {
        let line = told(Some(0), "PID CSW\n5 80000000\n", None);
        let advice = "80000000 context switches. Restart the Mac at your next convenient moment";
        assert!(line.contains(advice), "{line}");
    }

    #[test]
    fn a_count_that_is_not_read_hides_no_memory() {
        for (code, text) in [
            (Some(0), ""),
            (Some(0), "PID CSW\n"),
            (Some(0), "5 many"),
            (Some(1), "5 7"),
            (None, "5 7"),
        ] {
            let line = told(code, text, None);
            let wanted = "fseventsd: 17 MB, context switches not read: `top` did not show them";
            assert_eq!(line, wanted);
        }
        let host = FakeHost::default();
        host.blind.set(true);
        assert_eq!(line(None, &look(&host)), "fseventsd: not read: ps failed");
    }

    #[test]
    fn only_its_own_last_line_is_taken_from_a_status() {
        for (status, rest) in [
            ("FAIL a\nb\nfseventsd: 1 MB\n", "FAIL a\nb\n"),
            ("MACHINE fseventsd grew\n", "MACHINE fseventsd grew\n"),
            ("FAIL a\nfseventsd: b\nc\n", "FAIL a\nfseventsd: b\nc\n"),
            ("", ""),
        ] {
            assert_eq!(without_line(status), rest);
        }
    }
}
