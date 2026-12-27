//! The moves of an epic's run from one installation to another (#9917): what
//! this machine records of them, and where a move stands by the loop's ledger.
//!
//! The record never says itself whether a move was taken: the ledger's next
//! session does, so no two files have to change at once.

use super::ledger::LedgerRow;
use std::fmt::Write as _;

/// The directory of the records, in larch's state directory for epic runs.
/// Each is named like the epic's loop directory, so that `scripts/larch.sh`
/// matches an epic argument with both in one way.
pub const MOVES_DIR: &str = "moves";

/// The record's first line: its form's number.
const FORM: &str = "moves\t1";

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

fn is_sha(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_word(text: &str) -> bool {
    !text.is_empty() && text != "-" && !text.chars().any(|c| c.is_control() || c == ' ')
}

fn is_place(text: &str) -> bool {
    text.starts_with('/') && !text.chars().any(char::is_control)
}

impl Side {
    fn cells(&self) -> [&str; 3] {
        [&self.root, &self.pin, self.patch.as_deref().unwrap_or("-")]
    }

    fn parse(root: &str, pin: &str, patch: &str) -> Option<Self> {
        (is_place(root) && is_sha(pin) && (patch == "-" || is_word(patch))).then(|| Self {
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
        ] = cells.as_slice()
        else {
            return None;
        };
        let from = Side::parse(from_root, from_pin, from_patch)?;
        let to = Side::parse(to_root, to_pin, to_patch)?;
        (is_place(loop_dir)
            && is_word(id)
            && is_word(loop_id)
            && is_sha(continuation)
            && from.root != to.root)
            .then_some(Self {
                loop_dir: (*loop_dir).to_owned(),
                session: session.parse().ok()?,
                id: (*id).to_owned(),
                loop_id: (*loop_id).to_owned(),
                continuation: (*continuation).to_owned(),
                from,
                to,
            })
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

    /// Whether the run of session `id` ended before this move, so that its
    /// evidence permits no further work.
    ///
    /// # Errors
    /// Refuses a ledger that does not fit the move.
    pub fn supersedes(&self, rows: &[LedgerRow], id: &str) -> Result<bool, String> {
        let stopped = self.stopped_at(rows)?;
        Ok(rows[..=stopped].iter().any(|row| row.id == id))
    }
}

impl Moves {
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
                "move\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                one.loop_dir,
                one.session,
                one.id,
                one.loop_id,
                one.continuation,
                one.from.cells().join("\t"),
                one.to.cells().join("\t")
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
        let record = moves(vec![back, one()]);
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
        let superseded = |id| one().supersedes(&rows, id);
        assert_eq!(superseded("s1"), Ok(true));
        assert_eq!(superseded("s2"), Ok(true));
        assert_eq!(superseded("s3"), Ok(false));
        assert!(one().supersedes(&rows[..1], "s1").is_err());
    }
}
