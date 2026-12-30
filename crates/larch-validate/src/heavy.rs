//! `make heavy`: one heavy run of a developer, a whole test binary say, that
//! spares `fseventsd` (#10213). See `docs/heavy-runs.md`.
//!
//! It takes its turn in the queue of the validations, so one heavy thing runs on
//! the Mac at a time, and who comes after a dead run stops what that left.

use std::cell::Cell;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use crate::children;
use crate::fsevents::{self, Look, UNWELL_KIB};
use crate::host::{Host, Process, Step};
use crate::queue::{Class, Queue, Request, Turn};
use crate::run::{End, Run, Shown, memory_kib};
use crate::worker::last_lines;

/// The longest that a clean-up may take: it goes before most validations.
const CLEAN_UP_S: u64 = 60;

/// What somebody wants to run.
pub struct Asked<'a> {
    pub name: &'a str,
    /// The run is stopped after so many seconds, unless this is 0.
    pub limit_s: u64,
    /// It only deletes, so it may go first, for `CLEAN_UP_S` at most.
    pub clean: bool,
    /// Its output is shown, as if it had no queue.
    pub shown: bool,
    pub argv: &'a [&'a str],
}

/// What the service still has to do for a run that has ended.
const AFTER: Duration = Duration::from_secs(5);

/// A look at `fseventsd`, and the words for it. They stop nothing: it breaks down
/// slowly, so whoever reads them has the time to restart the Mac.
fn service(
    host: &dyn Host,
    processes: &[Process],
    before: Option<&Look>,
) -> (Option<Look>, String) {
    let look = fsevents::look(host);
    let mut told = fsevents::line(before, &look);
    match memory_kib(processes) {
        0 => told.push_str(". Its resident memory was not read"),
        kib => {
            let _ = write!(told, ". It has {} MB of resident memory", kib / 1024);
            if kib >= UNWELL_KIB {
                told.push_str(". WARNING: a healthy one has 5 to 20 MB. Restart the Mac soon");
            }
        }
    }
    (look.ok(), told)
}

/// Wait for the turn of `request`, and look at the service and tell of it then.
fn turn(
    host: &dyn Host,
    wanted: &dyn Fn() -> bool,
    say: &dyn Fn(&str),
    queue: &Queue,
    request: &Request,
) -> Result<Option<Look>, String> {
    let mut told = String::new();
    loop {
        let turn = queue.turn(request, host.now())?;
        // A validation that gives up ends all who wait.
        if turn == Turn::Ended {
            let status = request.status().unwrap_or_default();
            return Err(format!("nothing was started: {}", status.trim_end()));
        }
        if !wanted() {
            request.end("FAIL nobody waits for it any more\n")?;
            return Err("nothing was started: nobody waits for it any more".to_owned());
        }
        match turn {
            Turn::Begun(_) => break,
            Turn::Left(dead) => {
                for one in dead {
                    children::stop(host, &one.directory)?;
                }
            }
            Turn::Waits(_) if queue.is_within_a_turn(host)? => break,
            Turn::Waits(words) if words != told => {
                say(&words);
                told = words;
            }
            Turn::Waits(_) | Turn::Ended => host.sleep(Duration::from_secs(2)),
        }
    }
    // Without `ps` nobody could watch the run.
    let processes = host.processes().map_err(|why| {
        let why = format!("nothing was started: {why}");
        let kept = request.end(&format!("MACHINE {why}\n"));
        kept.err().unwrap_or(why)
    })?;
    let (look, told) = service(host, &processes, None);
    say(&told);
    // The look takes its time, and the asker can end meanwhile.
    if !wanted() {
        request.end("FAIL nobody waits for it any more\n")?;
        return Err("nothing was started: nobody waits for it any more".to_owned());
    }
    Ok(look)
}

/// Run what was `asked` once it is its turn, and only while it is `wanted`. The text
/// tells how it went and what it cost.
pub fn run(
    host: &dyn Host,
    wanted: &dyn Fn() -> bool,
    say: &dyn Fn(&str),
    queue: &Queue,
    root: &Path,
    asked: &Asked,
) -> Result<String, String> {
    let Asked {
        name, clean, argv, ..
    } = *asked;
    let (class, limit_s) = match asked.limit_s {
        limit_s if !clean => (Class::Heavy, limit_s),
        0 => (Class::CleanUp, CLEAN_UP_S),
        limit_s => (Class::CleanUp, limit_s.min(CLEAN_UP_S)),
    };
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    if name.is_empty() || name.len() > 40 || !name.chars().all(plain) || argv.is_empty() {
        return Err("needs a NAME of a-z, 0-9 and -, and what to RUN".to_owned());
    }
    // What a dead run left can be what wears the service.
    for one in queue.dead()? {
        children::stop(host, &one.directory)?;
    }
    let adding = queue.lock()?;
    let (request, _alive) = queue.add(&format!("heavy-{name}"), class, host.now())?;
    drop(adding);
    let before = turn(host, wanted, say, queue, &request)?;
    let logs = request.path("logs");
    let log = logs.join(format!("{name}.log"));
    say(&format!(
        "{name} runs, its output goes to {}",
        log.display()
    ));
    let shown = if asked.shown {
        Some(Shown::of(&log)?)
    } else {
        None
    };
    let began = host.now();
    // Of whole seconds, only one more than the limit is surely over it.
    let over = |at: u64| limit_s > 0 && at.saturating_sub(began) > limit_s;
    let stopped_late = Cell::new(false);
    // The last it says is the end of the program, before anything is cleaned up.
    let last = Cell::new(began);
    let report = Run {
        host,
        directory: &request.directory,
        logs,
        memory_limit_kib: u64::MAX,
        // `over` looks at the limit of a heavy run.
        limit_s: u64::MAX,
        say: &|_| last.set(host.now()),
        programs: &|_| Err("a heavy run lists no test programs".to_owned().into()),
        places: &Cell::new(0),
        has_turn: &|| Ok(true),
        goes_on: &|_| {
            stopped_late.set(over(host.now()));
            wanted() && !stopped_late.get()
        },
    }
    .all(&[Step::new(name, root, argv)]);
    let seconds = host.now().saturating_sub(began);

    let mut wrong: Vec<String> = Vec::new();
    wrong.extend(report.failures.first().map(|failure| {
        let code = failure.code.map_or_else(
            || "was ended by a signal".to_owned(),
            |code| format!("ended with {code}"),
        );
        format!("{name} {code}")
    }));
    wrong.extend(report.end.map(|end| match end {
        End::Memory { .. } => format!("{name} was stopped for the memory of fseventsd"),
        End::Cancelled { .. } if stopped_late.get() => {
            let again = if clean {
                "; ask for it again, and it goes on with what is left"
            } else {
                ""
            };
            format!("{name} was stopped at its limit of {limit_s} s{again}")
        }
        End::Cancelled { .. } => format!("{name} was stopped, since nobody waits for it any more"),
        End::Late { during: why } | End::Trouble(why) => why,
    }));
    // The time is looked at every few seconds, so a run can end past its limit.
    if wrong.is_empty() && over(last.get()) {
        wrong.push(format!("{name} took longer than its limit of {limit_s} s"));
    }
    let all_ended = report.left.is_none();
    wrong.extend(report.left);
    let ended = if wrong.is_empty() {
        format!("PASS {name}")
    } else {
        format!("FAIL {}", wrong.join("; "))
    };
    host.sleep(AFTER);
    let (_, cost) = service(host, &host.processes().unwrap_or_default(), before.as_ref());
    let told = format!("{ended}, {seconds} s. {cost}");
    if let Err(why) = fsevents::keep(host, queue, &request, &told) {
        say(&format!("the cost was not kept: {why}"));
    }
    // Without a status the next in the queue waits for this process to end, and
    // then stops what is left.
    if all_ended {
        request.end(&format!("{told}\n"))?;
    }
    drop(shown);
    if wrong.is_empty() {
        return Ok(told);
    }
    let told = told.trim_start_matches("FAIL ");
    if asked.shown {
        return Err(told.to_owned());
    }
    Err(format!("{told}\n{}", last_lines(&log)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeHost, Home, process};
    use crate::fsevents::RESTART_SWITCHES;
    use std::fs;
    use std::rc::Rc;

    const MB: u64 = 1024;

    fn queue() -> (Home, Queue) {
        let home = Home::new(tempfile::tempdir().expect("home"));
        let queue = Queue::open(home.path().join("state")).expect("queue");
        (home, queue)
    }

    /// A service with so many switches, of which each look finds 7 more, and a
    /// `load` that runs 60 s and ends with `code`.
    fn mac(switches: u64, code: i32) -> FakeHost {
        let host = FakeHost::default();
        host.memory.replace(vec![17 * MB]);
        host.lasting.replace(vec![("load", 60)]);
        let count = Cell::new(switches);
        host.answers(move |line| {
            if !line.starts_with("top ") {
                return Some((Some(code), "it said so\n".to_owned()));
            }
            count.set(count.get() + 7);
            Some((Some(0), format!("5 {} 17M fseventsd\n", count.get())))
        });
        host
    }

    const fn unit(limit_s: u64) -> Asked<'static> {
        Asked {
            name: "unit",
            limit_s,
            clean: false,
            shown: false,
            argv: &["load"],
        }
    }

    fn go(host: &FakeHost, queue: &Queue, limit_s: u64) -> Result<String, String> {
        run(
            host,
            &|| true,
            &|_| (),
            queue,
            Path::new("/"),
            &unit(limit_s),
        )
    }

    #[test]
    fn a_clean_up_goes_first_and_is_stopped_after_a_minute() {
        for (limit_s, stopped_at) in [(0, 60), (900, 60), (20, 20)] {
            let (_home, queue) = queue();
            let (_validation, _alive) = queue.add("x", Class::Validation, 0).expect("request");
            let host = mac(100, 0);
            host.lasting.replace(vec![("load", 9_000)]);
            let asked = Asked {
                clean: true,
                shown: false,
                ..unit(limit_s)
            };
            let why =
                run(&host, &|| true, &|_| (), &queue, Path::new("/"), &asked).expect_err("a stop");
            let told = format!("unit was stopped at its limit of {stopped_at} s; ask for it again");
            assert!(why.starts_with(&told), "{why}");
            assert_eq!(host.signalled(), [100]);
            // It looks every 5 s, and waits for the service afterwards.
            let took = host.clock.get();
            assert!((stopped_at..stopped_at + 15).contains(&took), "{took}");
        }
    }

    fn history(queue: &Queue) -> String {
        fs::read_to_string(queue.root.join(fsevents::HISTORY)).unwrap_or_default()
    }

    #[test]
    fn a_run_tells_its_cost_and_keeps_it() {
        let (_home, queue) = queue();
        let told = go(&mac(100, 0), &queue, 0).expect("a pass");
        let cost = "fseventsd of this Mac: 17M footprint, 114 context switches (7 during this run). It has 17 MB of resident memory";
        assert!(told.starts_with("PASS unit, 6"), "{told}");
        assert!(told.ends_with(cost), "{told}");
        assert!(history(&queue).contains(&format!("000000000001-heavy-unit {told}\n")));
        assert!(!told.contains("WARNING"), "{told}");
    }

    #[test]
    fn a_failure_shows_its_code_and_output() {
        let (_home, queue) = queue();
        let why = go(&mac(100, 3), &queue, 0).expect_err("it failed");
        assert!(why.starts_with("unit ended with 3, 6"), "{why}");
        assert!(why.ends_with("it said so"), "{why}");
        assert!(history(&queue).contains("FAIL unit ended with 3"));
    }

    /// The service breaks down slowly, so its state is told and stops nothing.
    #[test]
    fn a_run_starts_and_ends_whatever_the_service_looks_like() {
        let unwell = mac(100, 0);
        unwell.memory.replace(vec![200 * MB]);
        let growing = mac(100, 0);
        growing.grows_at.set(Some((20, 4_000 * MB)));
        let unseen = mac(100, 0);
        unseen.memory.replace(vec![0]);
        let silent = mac(100, 0);
        silent.hanging.set(Some("top"));
        let restart = "Restart the Mac at your next";
        for (host, first, last) in [
            (
                unwell,
                "200 MB of resident memory. WARNING",
                "200 MB of resident memory. WARNING",
            ),
            (
                growing,
                "17 MB of resident memory",
                "4000 MB of resident memory. WARNING",
            ),
            (mac(RESTART_SWITCHES, 0), restart, restart),
            (
                silent,
                "not read: `top` did not end",
                "It has 17 MB of resident memory",
            ),
            (unseen, "17M footprint", "Its resident memory was not read"),
        ] {
            let (_home, queue) = queue();
            let said = std::cell::RefCell::new(Vec::new());
            // Whether the load had started when it was said.
            let say = |line: &str| {
                said.borrow_mut()
                    .push((host.was_asked("load"), line.to_owned()));
            };
            let told = run(&host, &|| true, &say, &queue, Path::new("/"), &unit(0));
            let told = told.expect("a pass");
            assert!(told.starts_with("PASS unit, 6"), "{told}");
            assert!(told.contains(last), "{told}");
            let said = said.borrow();
            assert!(!said[0].0 && said[0].1.contains(first), "{said:?}");
            assert!(host.was_asked("load"));
            assert_eq!(host.signalled(), [] as [u32; 0]);
        }
    }

    #[test]
    fn nothing_starts_that_nobody_could_watch() {
        let (_home, queue) = queue();
        let host = mac(100, 0);
        host.blind.set(true);
        let why = go(&host, &queue, 0).expect_err("a refusal");
        assert_eq!(why, "nothing was started: ps failed");
        assert!(!host.was_asked("load"));
        let last = queue.requests().expect("requests").pop();
        let status = last.and_then(|last| last.status()).expect("a status");
        assert!(status.starts_with("MACHINE "), "{status}");
    }

    #[test]
    fn it_is_stopped_at_its_time_with_nothing_else() {
        let (_home, queue) = queue();
        let host = mac(100, 0);
        host.show(&[process(9, 1, 9, "of another")]);
        let why = go(&host, &queue, 20).expect_err("a stop");
        let reason = "was stopped at its limit of 20 s";
        assert!(why.contains(reason), "{why}");
        assert_eq!(host.signalled(), [100]);
        assert!(host.clock.get() < 40, "{}", host.clock.get());
        assert!(history(&queue).contains(reason));
    }

    #[test]
    fn it_waits_for_what_was_asked_before() {
        let (_home, queue) = queue();
        let (validation, _alive) = queue
            .add("a-validation", Class::Validation, 0)
            .expect("a request");
        let host = mac(100, 0);
        host.appears.replace(Some((30, validation.path("status"))));
        go(&host, &queue, 0).expect("a pass");
        assert!(host.clock.get() >= 90, "{}", host.clock.get());
    }

    #[test]
    fn a_run_past_its_limit_is_no_pass_even_if_it_ended_by_itself() {
        let (_home, queue) = queue();
        let host = mac(100, 0);
        host.lasting.replace(vec![("load", 3)]);
        let why = go(&host, &queue, 1).expect_err("too long");
        assert!(
            why.starts_with("unit took longer than its limit of 1 s"),
            "{why}"
        );
        assert!(go(&host, &queue, 3).is_ok());
        assert!(go(&host, &queue, u64::MAX).is_ok());
    }

    #[test]
    fn nothing_starts_when_the_asker_ends_during_the_last_look() {
        let (_home, queue) = queue();
        let host = mac(100, 0);
        let looks = || {
            let asked = host.asked.borrow();
            asked.iter().filter(|line| line.starts_with("top ")).count()
        };
        let wanted = || looks() < 1;
        let why = run(&host, &wanted, &|_| (), &queue, Path::new("/"), &unit(0));
        assert!(why.expect_err("no start").contains("nobody waits"));
        assert!(!host.was_asked("load"));
    }

    #[test]
    fn a_run_that_nobody_waits_for_is_stopped() {
        let (_home, queue) = queue();
        let host = mac(100, 0);
        let clock = Rc::clone(&host.clock);
        let wanted = move || clock.get() < 20;
        let why = run(&host, &wanted, &|_| (), &queue, Path::new("/"), &unit(0));
        assert!(why.expect_err("a stop").contains("nobody waits"));
        assert_eq!(host.signalled(), [100]);
    }

    #[test]
    fn what_a_dead_run_left_is_stopped_first() {
        let (_home, queue) = queue();
        let (dead, alive) = queue
            .add("heavy-old", Class::Validation, 0)
            .expect("a request");
        let left = process(70, 1, 70, "left");
        children::record(&dead.directory, std::slice::from_ref(&left)).expect("a record");
        drop(alive);
        let host = mac(100, 0);
        host.show(&[left]);
        // Nothing of this run has been said or started before.
        let say = |_: &str| {
            assert!(host.signalled() == [70] && !host.was_asked("load"));
        };
        assert!(run(&host, &|| true, &say, &queue, Path::new("/"), &unit(0)).is_ok());
        assert!(host.was_asked("load"));
    }

    /// The next in the queue must not start beside what still runs.
    #[test]
    fn a_run_whose_programs_may_still_run_has_no_status() {
        let (_home, queue) = queue();
        let host = mac(100, 0);
        host.immortal.set(true);
        host.lasting.replace(vec![("load", 9_000)]);
        assert!(go(&host, &queue, 10).is_err());
        let last = queue
            .requests()
            .expect("requests")
            .pop()
            .expect("a request");
        assert_eq!(last.status(), None);
        assert!(last.path("children").exists());
    }

    #[test]
    fn a_log_of_costs_that_cannot_be_written_hides_no_result() {
        let (_home, queue) = queue();
        fs::create_dir(queue.root.join(fsevents::HISTORY)).expect("in the way");
        assert!(go(&mac(100, 0), &queue, 0).is_ok());
        let why = go(&mac(100, 3), &queue, 0).expect_err("it failed");
        assert!(why.starts_with("unit ended with 3"), "{why}");
    }

    #[test]
    fn a_name_that_is_no_plain_word_is_refused() {
        let (_home, queue) = queue();
        for name in ["", "a/b", "A", "a b"] {
            let host = mac(100, 0);
            let asked = Asked { name, ..unit(0) };
            assert!(run(&host, &|| true, &|_| (), &queue, Path::new("/"), &asked).is_err());
            assert!(!host.was_asked("load"));
        }
    }
}
