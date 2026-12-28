//! The moves of an epic's run from one installation to another (#9917): what
//! this machine records of them, and where a move stands by the loop's ledger.
//!
//! The record never says itself whether a move was taken: the ledger's next
//! session does, so no two files have to change at once. Once the moved run
//! ended, its move says `over`, and needs that ledger no more.

use super::ledger::{LedgerRow, is_start_key};
use crate::is_sha256_hex;
use std::fmt::Write as _;

/// The directory of the records, in larch's state directory for epic runs.
/// Each is named like the epic's loop directory, so that `scripts/larch.sh`
/// matches an epic argument with both in one way.
pub const MOVES_DIR: &str = "moves";

/// The record's first line: its form's number.
const FORM: &str = "moves\t1";

/// The last cell of a move whose run ended or was given up.
const OVER: &str = "over";

/// One installation a move is from or to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Side {
    pub root: String,
    /// The SHA-256 of its pin's text.
    pub pin: String,
    /// The patched copy's identifier; none for a release.
    pub patch: Option<String>,
}

/// One move of a run, prepared after its session `id` stopped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Move {
    /// The real path of the loop's directory.
    pub loop_dir: String,
    /// The stopped session's number, id and loop id.
    pub session: u32,
    pub id: String,
    pub loop_id: String,
    /// The SHA-256 of the continuation the epic held.
    pub continuation: String,
    pub from: Side,
    pub to: Side,
    /// The moved run ended `done` or at its limit, or was given up.
    pub over: bool,
}

/// A run, as its `run.tsv` names it: its session, and its loop's id and
/// directory, empty when they are not known.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RunName {
    pub id: String,
    pub loop_id: String,
    pub loop_dir: String,
    /// It is known by its session's key alone, and what that is bound to.
    pub by_key: bool,
}

/// Where a move stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    /// No session was issued since: the next one is the move's.
    Prepared,
    /// The run goes on with the installation it moved to.
    Taken,
    /// The moved run ended `done` or at its limit; a new one may start.
    Ended,
    /// A later run began in the loop's directory.
    Past,
}

/// The moves of one epic, the newest first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Moves {
    pub host: String,
    pub epic: String,
    pub list: Vec<Move>,
}

fn is_word(text: &str) -> bool {
    !text.is_empty() && text != "-" && !text.chars().any(|c| c.is_control() || c == ' ')
}

/// Whether the session `id` started before the session `other`, by the UTC
/// time each id begins with.
fn started_before(id: &str, other: &str) -> bool {
    let start = |id: &str| {
        id.get(..16)
            .filter(|time| is_start_key(time))
            .map(str::to_owned)
    };
    matches!((start(id), start(other)), (Some(id), Some(other)) if id < other)
}

fn is_place(text: &str) -> bool {
    text.starts_with('/') && !text.chars().any(char::is_control)
}

impl Side {
    fn cells(&self) -> [&str; 3] {
        [&self.root, &self.pin, self.patch.as_deref().unwrap_or("-")]
    }

    fn parse(root: &str, pin: &str, patch: &str) -> Option<Self> {
        (is_place(root) && is_sha256_hex(pin) && (patch == "-" || is_word(patch))).then(|| Self {
            root: root.to_owned(),
            pin: pin.to_owned(),
            patch: (patch != "-").then(|| patch.to_owned()),
        })
    }
}

impl Move {
    fn parse(line: &str) -> Option<Self> {
        let cells: Vec<&str> = line.split('\t').collect();
        let [
            "move",
            loop_dir,
            session,
            id,
            loop_id,
            continuation,
            from_root,
            from_pin,
            from_patch,
            to_root,
            to_pin,
            to_patch,
            state,
        ] = cells.as_slice()
        else {
            return None;
        };
        let from = Side::parse(from_root, from_pin, from_patch)?;
        let to = Side::parse(to_root, to_pin, to_patch)?;
        (is_place(loop_dir)
            && is_word(id)
            && is_word(loop_id)
            && is_sha256_hex(continuation)
            && matches!(*state, "-" | OVER)
            && from.root != to.root)
            .then_some(Self {
                loop_dir: (*loop_dir).to_owned(),
                session: session.parse().ok()?,
                id: (*id).to_owned(),
                loop_id: (*loop_id).to_owned(),
                continuation: (*continuation).to_owned(),
                from,
                to,
                over: *state == OVER,
            })
    }

    /// Whether this move takes back `earlier`, the one before it.
    fn takes_back(&self, earlier: &Self) -> bool {
        self.from == earlier.to && self.to == earlier.from
    }

    /// The place of the stopped session in the ledger `rows`.
    ///
    /// # Errors
    /// Refuses a ledger that does not hold it as it was when the move was
    /// prepared.
    fn stopped_at(&self, rows: &[LedgerRow]) -> Result<usize, String> {
        rows.iter()
            .position(|row| {
                row.id == self.id
                    && row.session == self.session
                    && row.loop_id == self.loop_id
                    && row.verdict == "blocked"
            })
            .ok_or_else(|| {
                format!(
                    "the ledger in {} does not hold session {} ({}) as blocked, which the move was prepared after",
                    self.loop_dir, self.session, self.id
                )
            })
    }

    /// Where this move stands by the ledger `rows` of its loop.
    ///
    /// # Errors
    /// Refuses a ledger that does not fit the move.
    pub fn stage(&self, rows: &[LedgerRow]) -> Result<Stage, String> {
        if self.over {
            return Ok(Stage::Ended);
        }
        let since = &rows[self.stopped_at(rows)? + 1..];
        let (Some(first), Some(last)) = (since.first(), since.last()) else {
            return Ok(Stage::Prepared);
        };
        // The move's own start begins a new loop.
        if first.loop_id != first.id {
            return Err(format!(
                "session {} went on with the stopped loop {}, and a move begins a new one",
                first.session, self.loop_id
            ));
        }
        let over = |row: &LedgerRow| matches!(row.verdict.as_str(), "done" | "limit");
        Ok(if since[..since.len() - 1].iter().any(over) {
            Stage::Past
        } else if over(last) {
            Stage::Ended
        } else {
            Stage::Taken
        })
    }

    /// Whether `run` ended before this move, so that its evidence permits no
    /// further work. Once the move is over, its ledger may be lost, or begun
    /// afresh in the same directory: then the stopped session's own loop is
    /// superseded, and so is any run of that directory the ledger lacks. A run
    /// known by its key alone may be one that a lost ledger held after the
    /// move, so of that directory only a session that started before the
    /// stopped one is.
    ///
    /// # Errors
    /// Refuses a ledger that does not fit a move that is not over.
    pub fn supersedes(&self, rows: &[LedgerRow], run: &RunName) -> Result<bool, String> {
        let known = |rows: &[LedgerRow]| rows.iter().any(|row| row.id == run.id);
        match self.stopped_at(rows) {
            Ok(stopped) => Ok(known(&rows[..=stopped])),
            Err(_) if self.over => {
                let before = || {
                    if run.by_key {
                        started_before(&run.id, &self.id)
                    } else {
                        !known(rows)
                    }
                };
                Ok(run.id == self.id
                    || run.loop_id == self.loop_id
                    || (run.loop_dir == self.loop_dir && before()))
            }
            Err(why) => Err(why),
        }
    }
}

impl Moves {
    /// Whether the newest move takes the run back to where it was before the
    /// one before. A move does when it reverses the one before, whose run is
    /// not over, and that one is no way back itself: so it goes by the
    /// unbroken run of reversals from the newest move on.
    #[must_use]
    pub fn is_way_back(&self) -> bool {
        let reversals = self
            .list
            .windows(2)
            .take_while(|pair| !pair[1].over && pair[0].takes_back(&pair[1]));
        reversals.count() % 2 == 1
    }

    /// The record's text.
    ///
    /// # Errors
    /// Refuses a value the record's lines cannot hold, and a record of no
    /// move.
    pub fn render(&self) -> Result<String, String> {
        let mut text = format!("{FORM}\nepic\t{}\nhost\t{}\n", self.epic, self.host);
        for one in &self.list {
            let _ = writeln!(
                text,
                "move\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                one.loop_dir,
                one.session,
                one.id,
                one.loop_id,
                one.continuation,
                one.from.cells().join("\t"),
                one.to.cells().join("\t"),
                if one.over { OVER } else { "-" }
            );
        }
        if Self::parse(&text).as_ref() == Ok(self) {
            Ok(text)
        } else {
            Err(format!("the move of {} cannot be recorded", self.epic))
        }
    }

    /// Read a record whole.
    ///
    /// # Errors
    /// Names what is not of the form.
    pub fn parse(text: &str) -> Result<Self, String> {
        let bad = |what: &str| format!("the record of the epic's moves has {what}");
        let Some(text) = text.strip_suffix('\n') else {
            return Err(bad("no whole last line"));
        };
        let mut lines = text.split('\n');
        if lines.next() != Some(FORM) {
            return Err(bad("an unknown form"));
        }
        let mut field = |key: &str| {
            lines
                .next()
                .and_then(|line| line.strip_prefix(key)?.strip_prefix('\t'))
                .filter(|value| is_word(value))
                .map(str::to_owned)
                .ok_or_else(|| bad(&format!("no `{key}` line")))
        };
        let (epic, host) = (field("epic")?, field("host")?);
        let list = lines
            .map(|line| Move::parse(line).ok_or_else(|| bad(&format!("the line `{line}`"))))
            .collect::<Result<Vec<_>, _>>()?;
        if list.is_empty() {
            return Err(bad("no move"));
        }
        Ok(Self { host, epic, list })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(session: u32, loop_id: &str, verdict: &str) -> LedgerRow {
        LedgerRow {
            session,
            id: format!("s{session}"),
            loop_id: loop_id.to_owned(),
            launched: "2026-01-01T00:00:00.000Z".to_owned(),
            continuation: "-".to_owned(),
            verdict: verdict.to_owned(),
            why: "-".to_owned(),
        }
    }

    fn side(root: &str, patch: Option<&str>) -> Side {
        Side {
            root: root.to_owned(),
            pin: "a".repeat(64),
            patch: patch.map(str::to_owned),
        }
    }

    fn one() -> Move {
        Move {
            loop_dir: "/scratch dir/loop".to_owned(),
            session: 2,
            id: "s2".to_owned(),
            loop_id: "s1".to_owned(),
            continuation: "b".repeat(64),
            from: side("/cache/1.0.0", None),
            to: side("/state/patches/patch-1/runtime", Some("patch-1")),
            over: false,
        }
    }

    fn moves(list: Vec<Move>) -> Moves {
        Moves {
            host: "github.com".to_owned(),
            epic: "acme/tool#7".to_owned(),
            list,
        }
    }

    #[test]
    fn a_record_is_read_as_it_was_written() {
        let back = Move {
            from: one().to,
            to: one().from,
            ..one()
        };
        assert!(back.takes_back(&one()) && !one().takes_back(&one()));
        let over = Move {
            over: true,
            ..one()
        };
        let record = moves(vec![back, over]);
        assert_eq!(Moves::parse(&record.render().unwrap()), Ok(record));
    }

    #[test]
    fn a_record_that_is_not_whole_is_refused() {
        let text = moves(vec![one()]).render().unwrap();
        let cut = text.trim_end_matches('\n');
        let relative = text.replace("/cache/1.0.0", "cache/1.0.0");
        let newer = text.replace("moves\t1", "moves\t2");
        let none = "moves\t1\nepic\tacme/tool#7\nhost\tgithub.com\n";
        for bad in ["", cut, &relative, &newer, none, &format!("{text}more\n")] {
            assert!(Moves::parse(bad).is_err(), "{bad:?}");
        }
        assert!(moves(Vec::new()).render().is_err());
        let mut forged = one();
        forged.loop_dir = "/scratch\nmove".to_owned();
        assert!(moves(vec![forged]).render().is_err());
    }

    #[test]
    fn the_ledger_says_where_a_move_stands() {
        let stopped = [row(1, "s1", "next"), row(2, "s1", "blocked")];
        let stage = |since: &[LedgerRow]| one().stage(&[&stopped, since].concat());
        assert_eq!(stage(&[]), Ok(Stage::Prepared));
        assert_eq!(stage(&[row(3, "s3", "-")]), Ok(Stage::Taken));
        // A later stop of the moved run ends no move.
        let blocked = [row(3, "s3", "blocked"), row(4, "s4", "-")];
        assert_eq!(stage(&blocked), Ok(Stage::Taken));
        assert_eq!(stage(&[row(3, "s3", "done")]), Ok(Stage::Ended));
        assert_eq!(stage(&[row(3, "s3", "limit")]), Ok(Stage::Ended));
        let later = [row(3, "s3", "done"), row(4, "s4", "-")];
        assert_eq!(stage(&later), Ok(Stage::Past));
        // One that says it is over needs no ledger.
        let over = Move {
            over: true,
            ..one()
        };
        assert_eq!(over.stage(&[]), Ok(Stage::Ended));
    }

    #[test]
    fn a_ledger_that_does_not_fit_the_move_is_refused() {
        assert!(one().stage(&[]).is_err());
        assert!(one().stage(&[row(2, "s1", "next")]).is_err());
        let went_on = [row(2, "s1", "blocked"), row(3, "s1", "-")];
        assert!(one().stage(&went_on).is_err());
    }

    #[test]
    fn only_runs_up_to_the_stopped_one_are_superseded() {
        let rows = [
            row(1, "s1", "next"),
            row(2, "s1", "blocked"),
            row(3, "s3", "-"),
        ];
        let run = |id: &str, loop_id: &str| RunName {
            id: id.to_owned(),
            loop_id: loop_id.to_owned(),
            loop_dir: one().loop_dir,
            by_key: false,
        };
        let superseded = |id| one().supersedes(&rows, &run(id, ""));
        assert_eq!(superseded("s1"), Ok(true));
        assert_eq!(superseded("s2"), Ok(true));
        assert_eq!(superseded("s3"), Ok(false));
        assert!(one().supersedes(&rows[..1], &run("s1", "")).is_err());
        // The move is over, and its directory began a ledger afresh.
        let over = Move {
            over: true,
            ..one()
        };
        let fresh = [row(1, "f1", "-")];
        for (id, loop_id, wanted) in [("s2", "", true), ("s0", "s1", true), ("s9", "", true)] {
            assert_eq!(over.supersedes(&fresh, &run(id, loop_id)), Ok(wanted));
        }
        let began = RunName {
            id: "s1".to_owned(),
            loop_id: "f1".to_owned(),
            loop_dir: one().loop_dir,
            by_key: false,
        };
        assert_eq!(over.supersedes(&fresh, &began), Ok(false));
        let elsewhere = RunName {
            loop_dir: "/another".to_owned(),
            ..run("s9", "s9")
        };
        assert_eq!(over.supersedes(&fresh, &elsewhere), Ok(false));
    }

    /// A key names its session alone: with the ledger lost, its start tells a
    /// session before the move from one after it.
    #[test]
    fn a_key_is_superseded_by_its_start_once_the_ledger_is_lost() {
        let over = Move {
            id: "20260102T000000Z-0002".to_owned(),
            loop_id: "20260102T000000Z-0002".to_owned(),
            over: true,
            ..one()
        };
        let superseded = |id: &str, loop_id: &str, loop_dir: &str| {
            let run = RunName {
                id: id.to_owned(),
                loop_id: loop_id.to_owned(),
                loop_dir: loop_dir.to_owned(),
                by_key: true,
            };
            over.supersedes(&[], &run).expect("judged")
        };
        let (dir, before, after) = (
            over.loop_dir.as_str(),
            "20260101T000000Z-0001",
            "20260103T000000Z-0003",
        );
        assert!(superseded(before, before, dir));
        assert!(superseded("20260101T000000Z", "", dir));
        assert!(superseded(before, &over.loop_id, ""));
        assert!(!superseded(after, after, dir));
        assert!(!superseded(before, before, "/another"));
        assert!(!superseded("no time", "", dir));
    }

    #[test]
    fn a_way_back_reverses_a_move_that_is_none_itself() {
        let back = || Move {
            from: one().to,
            to: one().from,
            ..one()
        };
        let over = |one: Move| Move { over: true, ..one };
        for (list, wanted) in [
            (vec![one()], false),
            (vec![back(), one()], true),
            (vec![one(), back(), one()], false),
            (vec![back(), one(), back(), one()], true),
            // The moved run ended, and a new one goes the same way.
            (vec![one(), over(back()), over(one())], false),
            (vec![back(), one(), over(back()), over(one())], true),
            (vec![back(), over(one())], false),
        ] {
            assert_eq!(moves(list.clone()).is_way_back(), wanted, "{list:?}");
        }
    }
}
