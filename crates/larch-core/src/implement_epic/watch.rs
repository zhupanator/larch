//! Waiting without turns (section 3, Waiting without turns): the pure rules of the foreground
//! await, the owners' deadlines, and the session agent's watcher.

use super::settings::limits;

/// The files one awaited command uses: `<file>.pid`, `<file>` (output),
/// `<file>.exit`, and `<file>.refused`.
#[must_use]
pub fn await_files(file: &str) -> [String; 4] {
    [
        format!("{file}.pid"),
        file.to_owned(),
        format!("{file}.exit"),
        format!("{file}.refused"),
    ]
}

/// The next free `<stem>-<k>.out` name among existing names.
#[must_use]
pub fn next_free(stem: &str, existing: &[String]) -> String {
    (1_u32..=10_000)
        .map(|k| format!("{stem}-{k}.out"))
        .find(|name| {
            !existing
                .iter()
                .any(|item| item == name || item.starts_with(&format!("{name}.")))
        })
        .unwrap_or_else(|| format!("{stem}-0.out"))
}

/// An owner's deadline in minutes: at least 10, and at least 30 with a CI wait.
#[must_use]
pub fn deadline_minutes(requested: u64, ci_wait: bool) -> u64 {
    let floor = if ci_wait {
        limits::DEADLINE_CI_MINUTES
    } else {
        limits::DEADLINE_MINUTES
    };
    requested.max(floor)
}

/// An owner's `deadline` file: `<due> <minutes> <cutoff> <seen>`, then
/// `<asked>` once the owner was asked to stop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Deadline {
    /// When the owner is due.
    pub due: i64,
    /// The deadline's length in minutes, reused on renewal.
    pub minutes: u64,
    /// When the owner was started: a `handback.md` written since is its own.
    /// A renewal never moves it.
    pub cutoff: i64,
    /// The time of the newest progress a deadline was given for.
    pub seen: i64,
    /// When the owner was first asked to stop.
    pub asked: Option<i64>,
}

/// What a late owner gets next (`deadline --late`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LateStep {
    /// Ask it to stop, and give it this deadline.
    Stop(Deadline),
    /// It was asked, and waits out its fixer: this deadline.
    Fixer(Deadline),
    /// No more time.
    Over,
}

impl Deadline {
    /// The first deadline of an owner started at `now`.
    #[must_use]
    pub fn new(now: i64, minutes: u64) -> Self {
        Self {
            due: due(now, minutes),
            minutes,
            cutoff: now,
            seen: now,
            asked: None,
        }
    }

    /// Read the file's `text`, written at `written`: that time is the cutoff
    /// and the progress seen of an old `<due> <minutes>` line.
    #[must_use]
    pub fn parse(text: &str, written: i64) -> Option<Self> {
        let mut words = text.split_whitespace();
        let due = words.next()?.parse().ok()?;
        let minutes = words.next().and_then(|word| word.parse().ok());
        let mut time = || words.next().and_then(|word| word.parse().ok());
        Some(Self {
            due,
            minutes: minutes.unwrap_or(10),
            cutoff: time().unwrap_or(written),
            seen: time().unwrap_or(written),
            asked: time(),
        })
    }

    #[must_use]
    pub fn text(self) -> String {
        let Self {
            due,
            minutes,
            cutoff,
            seen,
            asked,
        } = self;
        let asked = asked.map_or_else(String::new, |time| format!(" {time}"));
        format!("{due} {minutes} {cutoff} {seen}{asked}\n")
    }

    /// What this owner, late at `now`, gets: once a request to stop, then
    /// more time while its fixer may work, for `LATE_FIXER_SECONDS` after
    /// that request.
    #[must_use]
    pub fn late(self, now: i64, fixer: bool) -> LateStep {
        let next = self.renewed(now, limits::DEADLINE_MINUTES, now);
        match self.asked {
            None => LateStep::Stop(Self {
                asked: Some(now),
                ..next
            }),
            Some(asked) if fixer && now - asked < limits::LATE_FIXER_SECONDS => {
                LateStep::Fixer(next)
            }
            Some(_) => LateStep::Over,
        }
    }

    /// Whether a `handback.md` of time `handback` is this owner's: the one
    /// test of the watcher and of `deadline` for a late owner.
    #[must_use]
    pub fn handed_back(self, handback: Option<i64>) -> bool {
        handback.is_some_and(|time| time >= self.cutoff)
    }

    /// The same owner's next deadline, from `now`, progress up to `seen`
    /// counted. Once it was asked to stop, no later than
    /// `LATE_FIXER_SECONDS` after that.
    #[must_use]
    pub fn renewed(self, now: i64, minutes: u64, seen: i64) -> Self {
        let last = self.asked.map_or(i64::MAX, |asked| {
            asked.saturating_add(limits::LATE_FIXER_SECONDS)
        });
        Self {
            due: due(now, minutes).min(last),
            minutes,
            seen,
            ..self
        }
    }
}

fn due(now: i64, minutes: u64) -> i64 {
    now.saturating_add(i64::try_from(minutes.saturating_mul(60)).unwrap_or(i64::MAX / 2))
}

/// What the watcher knows about one owner.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Owner {
    pub step: String,
    pub deadline: Deadline,
    /// The time of `handback.md`, if any.
    pub handback: Option<i64>,
    /// The newest time of any other file in the step directory.
    pub newest: Option<i64>,
    /// The last line of the step's `log.md`.
    pub last_log: String,
}

/// One watcher look.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    /// A fresh `handback.md`.
    Handback(String),
    /// Owners past their deadline, with their last log lines.
    Late(Vec<(String, String)>),
    Waiting,
}

/// Look at every owner. Returns the event and the deadlines to renew
/// (`step`, new deadline) for owners that showed progress.
#[must_use]
pub fn look(
    owners: &[Owner],
    now: i64,
    last_wake: Option<i64>,
    wake_seconds: i64,
) -> (Event, Vec<(String, Deadline)>) {
    if let Some(owner) = owners
        .iter()
        .find(|owner| owner.deadline.handed_back(owner.handback))
    {
        return (Event::Handback(owner.step.clone()), Vec::new());
    }
    let mut renew = Vec::new();
    let mut late = Vec::new();
    for owner in owners {
        let deadline = owner.deadline;
        let renewed = owner
            .newest
            .filter(|time| *time > deadline.seen)
            .map(|newest| deadline.renewed(now, deadline.minutes, newest))
            // Past its last hour, progress gives an owner no more time.
            .filter(|next| next.due >= now);
        if let Some(next) = renewed {
            renew.push((owner.step.clone(), next));
        } else if now > deadline.due {
            late.push((owner.step.clone(), owner.last_log.clone()));
        }
    }
    let may_wake = last_wake.is_none_or(|time| now - time >= wake_seconds);
    if !late.is_empty() && may_wake {
        return (Event::Late(late), renew);
    }
    (Event::Waiting, renew)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(step: &str) -> Owner {
        Owner {
            step: step.to_owned(),
            deadline: Deadline::new(100, 10),
            handback: None,
            newest: None,
            last_log: format!("- t wait: {step}"),
        }
    }

    #[test]
    fn hand_backs_win_then_progress_renews_then_late_wakes() {
        let mut a = owner("a");
        let mut b = owner("b");
        assert_eq!(
            look(&[a.clone(), b.clone()], 200, None, 600),
            (Event::Waiting, Vec::new())
        );
        b.handback = Some(90);
        assert_eq!(
            look(&[a.clone(), b.clone()], 200, None, 600).0,
            Event::Waiting,
            "a stale hand-back"
        );
        b.handback = Some(150);
        assert_eq!(
            look(&[a.clone(), b.clone()], 200, None, 600).0,
            Event::Handback("b".to_owned())
        );
        b.handback = None;
        a.newest = Some(300);
        let (event, renew) = look(&[a, b.clone()], 800, None, 600);
        let next = renew[0].1;
        assert_eq!(
            (renew.len(), next.text().as_str()),
            (1, "1400 10 100 300\n")
        );
        assert_eq!(
            event,
            Event::Late(vec![("b".to_owned(), "- t wait: b".to_owned())])
        );
        assert_eq!(
            look(&[b.clone()], 800, Some(500), 600).0,
            Event::Waiting,
            "woke too recently"
        );
        assert_eq!(
            look(&[b], 1_200, Some(500), 600).0,
            Event::Late(vec![("b".to_owned(), "- t wait: b".to_owned())])
        );
    }

    #[test]
    fn a_renewal_keeps_the_cutoff_and_counts_progress_once() {
        let mut a = owner("a");
        a.newest = Some(300);
        let renewed = look(&[a.clone()], 310, None, 600).1;
        a.deadline = renewed[0].1;
        // Written after the first look and before the renewal.
        a.handback = Some(305);
        assert_eq!(
            look(&[a.clone()], 311, None, 600).0,
            Event::Handback("a".to_owned())
        );
        // The same progress renews nothing again.
        a.handback = None;
        assert_eq!(look(&[a.clone()], 320, None, 600).1, Vec::new());
        assert!(matches!(look(&[a], 2_000, None, 600).0, Event::Late(_)));
        // An old line's cutoff is the file's time, kept by its first renewal.
        let old = Deadline::parse("700 10\n", 100).expect("old");
        assert_eq!(old, Deadline::new(100, 10));
        let next = Deadline::parse(&old.renewed(400, 10, 390).text(), 401).expect("new");
        assert_eq!((next.due, next.cutoff, next.seen), (1_000, 100, 390));
        assert!(next.handed_back(Some(100)) && !next.handed_back(Some(99)));
        assert_eq!(Deadline::parse("x", 1), None);
    }

    #[test]
    fn a_late_owner_is_asked_once_and_its_fixer_gets_a_bounded_time() {
        let LateStep::Stop(asked) = Deadline::new(100, 30).late(2_000, true) else {
            panic!("not asked first");
        };
        assert_eq!(asked.text(), "2600 10 100 2000 2000\n");
        assert_eq!(Deadline::parse(&asked.text(), 1), Some(asked));
        assert_eq!(asked.late(2_700, false), LateStep::Over);
        let LateStep::Fixer(more) = asked.late(2_700, true) else {
            panic!("no time for the fixer");
        };
        assert_eq!((more.due, more.asked), (3_300, Some(2_000)));
        // Progress renews the deadline and never the hour.
        let renewed = more.renewed(5_000, 10, 5_000);
        assert_eq!(renewed.due, 5_600);
        let LateStep::Fixer(last) = renewed.late(5_599, true) else {
            panic!("no time for the fixer");
        };
        assert_eq!(last.due, 5_600);
        assert_eq!(renewed.late(5_600, true), LateStep::Over);
        let mut working = owner("a");
        working.deadline = last;
        working.newest = Some(5_600);
        let (event, renewals) = look(&[working.clone()], 5_600, None, 600);
        assert_eq!((event, renewals.len()), (Event::Waiting, 1));
        working.newest = Some(5_601);
        let (event, renewals) = look(&[working], 5_601, None, 600);
        assert!(matches!(event, Event::Late(_)) && renewals.is_empty());
    }

    #[test]
    fn await_names_and_deadlines() {
        assert_eq!(await_files("g.out")[2], "g.out.exit");
        assert_eq!(next_free("green", &[]), "green-1.out");
        let existing = vec!["green-1.out.pid".to_owned(), "green-2.out".to_owned()];
        assert_eq!(next_free("green", &existing), "green-3.out");
        assert_eq!(deadline_minutes(5, false), 10);
        assert_eq!(deadline_minutes(5, true), 30);
        assert_eq!(deadline_minutes(45, true), 45);
    }
}
