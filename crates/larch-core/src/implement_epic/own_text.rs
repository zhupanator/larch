//! Which text that a run wrote on the forge its repair may replace (#10685): what one
//! of the epic's PRs says of itself, its title and its description.
//!
//! The finding names the PR by the file that the review read its words in. The text is
//! the run's only while it is what the PR's landing recorded, or what an earlier repair
//! put there, and the forge names no other account beside it. Anything else may be a
//! person's, and stays. Every text before and after is kept, for the user alone.

use super::{
    blocks::parts::{limit, size},
    epic_snapshot::file_name,
    forge::{ChangeText, ForgeKind},
    landed::digest,
    relocation::rename_project,
};
use crate::{
    private_key_line,
    review_engine::examined::{DESCRIPTIONS, SOURCES},
};
use serde::{Deserialize, Serialize};

/// The longest title that both forges take, in characters.
const TITLE: usize = 255;

/// Why a text stays as it is.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Why {
    Unrecorded,
    Foreign,
    Changed,
    /// An issue's text or a comment on it, which larch never replaces.
    Issue,
    /// A PR that the step's owner found nothing to replace in. That alone repairs nothing.
    Kept,
}

impl Why {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unrecorded => "no record shows that larch wrote it",
            Self::Foreign => "the forge names another writer, or doesn't name each",
            Self::Changed => "it was changed since larch wrote it",
            Self::Issue => "larch replaces no text of an issue and no comment",
            Self::Kept => "nothing in it has to change",
        }
    }
}

/// How far the repair of one text is.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum State {
    /// The step's owner has the text before it.
    Shown,
    Left(Why),
    /// On its way to the forge. Nobody knows yet whether it came there.
    Writing(ChangeText),
    Replaced(ChangeText),
}

/// The repair of what `pr` says of itself, by `step`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub step: String,
    pub pr: String,
    pub before: ChangeText,
    pub state: State,
}

/// What one finding names: the epic's PRs by the files of their words, and the issues and
/// PRs of which it can be about a text that larch never replaces.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Named {
    pub prs: Vec<String>,
    pub others: Vec<String>,
}

/// The repairs of an epic, in their order.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Texts {
    pub entries: Vec<Entry>,
}

/// `text` as a file and as a landing have it: the title, a blank line, the description.
#[must_use]
pub fn whole(text: &ChangeText) -> String {
    format!("{}\n\n{}", text.title, text.description)
}

/// The text of a file in the form of [`whole`].
///
/// # Errors
/// It has no title, or something else than a blank line after it.
pub fn parse(file: &str) -> Result<ChangeText, String> {
    let file = file.replace("\r\n", "\n");
    let (title, rest) = file.split_once('\n').unwrap_or((&file, ""));
    if title.trim().is_empty() {
        return Err("its first line is no title".to_owned());
    }
    let description = match rest.split_once('\n') {
        Some(("", description)) => description,
        None if rest.is_empty() => "",
        _ => return Err("a blank line has to follow the title".to_owned()),
    };
    Ok(ChangeText {
        title: title.trim().to_owned(),
        description: description.trim_end().to_owned(),
    })
}

/// Whether both are one text, whatever line ends and last blanks a forge keeps.
#[must_use]
pub fn same(one: &ChangeText, other: &ChangeText) -> bool {
    let plain = |it: &ChangeText| whole(it).replace("\r\n", "\n").trim_end().to_owned();
    plain(one) == plain(other)
}

/// Each name that the PR or the issue `one` had before the `moves` of projects, and today's.
fn names_of(one: &str, moves: &[(String, String)]) -> Vec<String> {
    let mut all = vec![one.to_owned()];
    for (from, to) in moves.iter().rev() {
        for at in 0..all.len() {
            let older = rename_project(&all[at], to, from);
            if !all.contains(&older) {
                all.push(older);
            }
        }
    }
    all
}

/// Whether `finding`, all that its condition says, names the file with the words of `pr`.
#[must_use]
pub fn names(finding: &str, pr: &str, moves: &[(String, String)]) -> bool {
    let mut all = names_of(pr, moves).into_iter();
    all.any(|it| finding.contains(&format!("{DESCRIPTIONS}{}.md", file_name(&it))))
}

/// The file with the text of the issue `it`.
fn source(it: &str) -> String {
    format!("{SOURCES}{}.md", file_name(it))
}

/// Whether `finding` names the PR or the issue `one`, by its file or its reference, so that
/// it can be about the text of the issue or a comment.
#[must_use]
pub fn mentions(finding: &str, one: &str, moves: &[(String, String)]) -> bool {
    let whole = |it: &str| {
        finding.match_indices(it).any(|(at, _)| {
            let (before, after) = (&finding[..at], &finding[at + it.len()..]);
            let longer = |one: char| one.is_alphanumeric() || "/.-_".contains(one);
            !before.ends_with(longer) && !after.starts_with(|one: char| one.is_ascii_digit())
        })
    };
    // An MR has no such file, and that of the issue with its number has the same name.
    let read = |it: &str| !it.contains('!') && finding.contains(&source(it));
    let mut all = names_of(one, moves).into_iter();
    all.any(|it| whole(&it) || read(&it))
}

/// What of `text` is larch's own record: each of its comments, and all between one that
/// begins a block and the one that ends it.
fn records(text: &str) -> Vec<&str> {
    let mut all = Vec::new();
    let mut at = 0;
    while let Some(start) = text[at..].find("<!--").map(|it| it + at) {
        let Some(end) = text[start..].find("-->").map(|it| it + start + 3) else {
            // Cut off: the rest may be anything.
            all.push(&text[start..]);
            break;
        };
        at = end;
        let comment = &text[start..end];
        if !["larch", "implement-epic"]
            .iter()
            .any(|it| comment.contains(it))
        {
            continue;
        }
        let begins = [":begin", ":start"].iter().find_map(|it| {
            let name = &comment[..comment.find(it)?];
            Some(format!("{name}:end"))
        });
        if let Some(last) = begins.and_then(|it| text[end..].find(&it)) {
            let last = end + last;
            at = text[last..]
                .find("-->")
                .map_or(text.len(), |it| last + it + 3);
        }
        all.push(&text[start..at]);
    }
    all
}

/// Refuse to put `after` in the place of `before` on a forge of `kind`.
///
/// # Errors
/// What its writer has to change.
pub fn check(before: &ChangeText, after: &ChangeText, kind: ForgeKind) -> Result<(), String> {
    if after.title.chars().count() > TITLE {
        return Err(format!("its title has more than {TITLE} characters"));
    }
    let (most, unit) = limit(kind);
    if size(&after.description, kind) > most {
        return Err(format!("its description has more than {most} {unit}"));
    }
    if let Some(line) = private_key_line(&whole(after)) {
        return Err(format!("its line {line} begins a private key"));
    }
    let plain = |it: &ChangeText| whole(it).replace("\r\n", "\n");
    if records(&plain(before)) != records(&plain(after)) {
        return Err("larch's own comments and blocks have to stay as they are".to_owned());
    }
    Ok(())
}

impl Texts {
    /// The same by the names of today, after the `moves` of projects.
    #[must_use]
    pub fn renamed(mut self, moves: &[(String, String)]) -> Self {
        for one in &mut self.entries {
            for (from, to) in moves {
                one.pr = rename_project(&one.pr, from, to);
            }
        }
        self
    }

    /// What `step` last did with `pr`.
    #[must_use]
    pub fn last(&self, step: &str, pr: &str) -> Option<&Entry> {
        let mut all = self.entries.iter().rev();
        all.find(|it| it.step == step && it.pr == pr)
    }

    /// The last of `step` for each PR, in their first order.
    #[must_use]
    pub fn of(&self, step: &str) -> Vec<&Entry> {
        let mut all: Vec<&Entry> = Vec::new();
        for one in self.entries.iter().filter(|it| it.step == step) {
            match all.iter_mut().find(|it| it.pr == one.pr) {
                Some(known) => *known = one,
                None => all.push(one),
            }
        }
        all
    }

    /// Whether `step` is over with its texts, where `named` has what each finding that it
    /// repairs names. Each PR is replaced or left, and no finding rests on what the owner
    /// kept alone: that would end it by its owner's word.
    #[must_use]
    pub fn is_over(&self, step: &str, named: &[Named]) -> bool {
        let of = |it: &String| self.last(step, it).map(|it| &it.state);
        let over = |it: &String| matches!(of(it), Some(State::Replaced(_) | State::Left(_)));
        let kept = |it: &String| matches!(of(it), Some(State::Left(Why::Kept)));
        let covered = |it: &Named| {
            let mut all = it.prs.iter().chain(&it.others);
            it.prs.iter().all(over) && all.any(|it| over(it) && !kept(it))
        };
        !named.is_empty() && named.iter().all(covered)
    }

    /// Whether the last that `step` did with `pr` is over.
    #[must_use]
    pub fn is_settled(&self, step: &str, pr: &str) -> bool {
        let last = self.last(step, pr);
        last.is_some_and(|it| matches!(it.state, State::Replaced(_) | State::Left(_)))
    }

    /// Put `entry` in the place of its step's last one for the PR. One that was carried
    /// out stays, and `entry` comes after it.
    pub fn put(&mut self, entry: Entry) {
        let mut all = self.entries.iter_mut().rev();
        let last = all.find(|it| it.step == entry.step && it.pr == entry.pr);
        match last.filter(|it| !matches!(it.state, State::Replaced(_))) {
            Some(last) => *last = entry,
            None => self.entries.push(entry),
        }
    }

    /// Settle each write of `pr` that was cut off, by the text that it has `now`.
    pub fn settle(&mut self, pr: &str, now: &ChangeText) {
        for one in self.entries.iter_mut().filter(|it| it.pr == pr) {
            let State::Writing(after) = &one.state else {
                continue;
            };
            one.state = if same(now, after) {
                State::Replaced(now.clone())
            } else if same(now, &one.before) {
                State::Shown
            } else {
                State::Left(Why::Changed)
            };
        }
    }

    /// Whether what `pr` says `now` is not what the run wrote, by the digest that its
    /// landing `recorded` and the repairs since.
    #[must_use]
    pub fn differs(&self, pr: &str, now: &ChangeText, recorded: Option<&str>) -> Option<Why> {
        let mut written = self.entries.iter().rev().filter(|it| it.pr == pr);
        let last = written.find_map(|it| match &it.state {
            State::Replaced(after) => Some(after),
            _ => None,
        });
        let is_own = match (last, recorded) {
            (Some(last), _) => same(last, now),
            (None, Some(recorded)) => digest(&whole(now)) == recorded,
            (None, None) => return Some(Why::Unrecorded),
        };
        (!is_own).then_some(Why::Changed)
    }

    /// What the hand-back of `step` gives as `done_by`, once it [is over](Self::is_over).
    /// No word of a text, and where the finding is private nothing that tells of it.
    #[must_use]
    pub fn done(&self, step: &str, named: &[Named], is_private: bool) -> Option<String> {
        if !self.is_over(step, named) {
            return None;
        }
        let all = self.of(step);
        let left = all.iter().filter_map(|it| match it.state {
            State::Left(why) => Some((&it.pr, why)),
            _ => None,
        });
        // Not by its reference, which would name the PR that did the step's work.
        let left = left.map(|(pr, why)| {
            let number = pr.rsplit(['#', '!', '&']).next().unwrap_or_default();
            let project = pr[..pr.len() - number.len()].trim_end_matches(['#', '!', '&']);
            format!("number {number} of {project}, since {}", why.as_str())
        });
        let left: Vec<String> = left.collect();
        let replaced = all.len() - left.len();
        if is_private {
            return Some(if left.is_empty() {
                "the finding is repaired".to_owned()
            } else {
                "the finding stays open in part, as its owner's account says".to_owned()
            });
        }
        let mut text = format!("larch replaced what {replaced} merged pull request(s) say");
        if replaced > 0 {
            text += ", and the forge may still show readers the text before";
        }
        if !left.is_empty() {
            text += "; left as they are: ";
            text += &left.join("; ");
        }
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(title: &str, description: &str) -> ChangeText {
        ChangeText {
            title: title.to_owned(),
            description: description.to_owned(),
        }
    }

    fn entry(step: &str, pr: &str, state: State) -> Entry {
        Entry {
            step: step.to_owned(),
            pr: pr.to_owned(),
            before: text("One", "old"),
            state,
        }
    }

    #[test]
    fn a_file_has_a_title_and_a_description() {
        assert_eq!(parse("One\r\n\r\na\r\nb\r\n"), Ok(text("One", "a\nb")));
        assert_eq!(parse("One\n"), Ok(text("One", "")));
        assert!(parse("\n\na").is_err());
        assert!(parse("One\na").is_err());
        let it = text("One", "a\n\nb");
        assert_eq!(parse(&whole(&it)), Ok(it));
    }

    #[test]
    fn a_finding_names_a_pr_by_the_file_of_its_words() {
        let moves = [("old/app".to_owned(), "acme/app".to_owned())];
        for (finding, is_named) in [
            ("review/epic/changes/acme~app+12.md:3", true),
            ("epic/changes/old~app+12.md", true),
            ("epic/changes/acme~app+1.md", false),
            ("epic/changes/acme~app+123.md", false),
            ("acme/app#12 did it", false),
        ] {
            assert_eq!(names(finding, "acme/app#12", &moves), is_named, "{finding}");
        }
    }

    #[test]
    fn a_text_keeps_the_records_of_larch() {
        let block = "<!-- larch:x:start -->\nkept\n<!-- larch:x:end -->";
        let before = text("One", &format!("old <!-- a note -->\n{block}\nrest"));
        let is_fine = |description: &str| {
            check(&before, &text("One", description), ForgeKind::GitHub).is_ok()
        };
        assert!(is_fine(&format!("new\n{block}")));
        assert!(!is_fine("new"));
        assert!(!is_fine(&format!("new\n{}", block.replace("kept", "lost"))));
        assert!(!is_fine(&format!("{block}\n{block}")));
    }

    #[test]
    fn a_text_keeps_to_the_limits_of_each_forge() {
        let before = text("One", "old");
        for kind in [ForgeKind::GitHub, ForgeKind::GitLab] {
            let most = limit(kind).0;
            assert!(check(&before, &text("One", &"a".repeat(most)), kind).is_ok());
            assert!(check(&before, &text("One", &"a".repeat(most + 1)), kind).is_err());
            assert!(check(&before, &text(&"a".repeat(TITLE + 1), ""), kind).is_err());
        }
        let key = ["-----BEGIN RSA PRIVATE", " KEY-----"].concat();
        assert!(check(&before, &text("One", &key), ForgeKind::GitHub).is_err());
    }

    #[test]
    fn a_text_is_the_runs_while_it_is_what_was_recorded() {
        let (first, second) = (text("One", "old"), text("One", "new"));
        let recorded = digest(&whole(&first));
        let mut all = Texts::default();
        let pr = "a/b#1";
        let differs = |all: &Texts, now: &ChangeText| all.differs(pr, now, Some(&recorded));
        assert_eq!(all.differs(pr, &first, None), Some(Why::Unrecorded));
        assert_eq!(differs(&all, &first), None);
        assert_eq!(differs(&all, &second), Some(Why::Changed));
        all.put(entry("s", pr, State::Replaced(second.clone())));
        assert_eq!(differs(&all, &second), None);
        // Put back by a person.
        assert_eq!(differs(&all, &first), Some(Why::Changed));
    }

    #[test]
    fn a_write_that_was_cut_off_is_settled_by_the_forge() {
        let after = text("One", "new");
        for (now, state) in [
            (after.clone(), State::Replaced(after.clone())),
            (text("One", "old\r\n"), State::Shown),
            (text("One", "other"), State::Left(Why::Changed)),
        ] {
            let mut all = Texts::default();
            all.put(entry("s", "a/b#1", State::Writing(after.clone())));
            all.settle("a/b#1", &now);
            assert_eq!(all.entries[0].state, state);
        }
    }

    #[test]
    fn a_finding_mentions_a_place_by_its_reference_or_file() {
        let moves = [("old/app".to_owned(), "acme/app".to_owned())];
        for (finding, is_named) in [
            ("epic/sources/acme~app+12.md:3", true),
            ("a comment on acme/app#12, the second", true),
            ("old/app#12", true),
            ("acme/app#123", false),
            ("other/acme/app#12", false),
            ("epic/changes/acme~app+12.md", false),
        ] {
            assert_eq!(
                mentions(finding, "acme/app#12", &moves),
                is_named,
                "{finding}"
            );
        }
    }

    #[test]
    fn a_step_is_over_once_each_text_is_replaced_or_left() {
        let named = |prs: &[&str], others: &[&str]| Named {
            prs: prs.iter().map(|&it| it.to_owned()).collect(),
            others: others.iter().map(|&it| it.to_owned()).collect(),
        };
        let both = [named(&["a/b#1", "a/b!2"], &[])];
        let issue = [named(&[], &["a/b#3"])];
        let after = State::Replaced(text("One", "new"));
        let mut all = Texts::default();
        assert!(!all.is_over("s", &both) && !all.is_over("s", &[]));
        all.put(entry("s", "a/b#1", after));
        // One that was never read, or not settled, is missed.
        assert!(!all.is_over("s", &both));
        all.put(entry("s", "a/b!2", State::Shown));
        all.put(entry("t", "a/b#3", State::Shown));
        assert_eq!(all.done("s", &both, false), None);
        // What the owner keeps stands beside a repair, and ends no finding alone.
        all.put(entry("s", "a/b!2", State::Left(Why::Kept)));
        assert!(all.is_over("s", &both));
        let kept = named(&["a/b!2"], &[]);
        assert!(!all.is_over("s", &[both[0].clone(), kept]));
        // A finding about something else is no text's.
        assert!(!all.is_over("s", &[both[0].clone(), Named::default()]));
        all.put(entry("s", "a/b!2", State::Left(Why::Foreign)));
        let done = all.done("s", &both, false).expect("over");
        assert!(done.contains("1 merged"), "{done}");
        assert!(done.contains("number 2 of a/b, since the forge"), "{done}");
        assert!(!done.contains("a/b!2"), "{done}");
        all.put(entry("t", "a/b#3", State::Left(Why::Issue)));
        let left = all.done("t", &issue, false).expect("over");
        assert!(
            left.contains("number 3 of a/b, since larch replaces no"),
            "{left}"
        );
        let done = all.done("s", &both, true).expect("over");
        assert!(!done.contains("a/b") && !done.contains("text"), "{done}");
        // What was replaced is kept when its step reads the text again.
        all.put(entry("s", "a/b#1", State::Shown));
        assert_eq!(all.entries.len(), 4);
        assert!(!all.is_over("s", &both));
        let moved = all.renamed(&[("a/b".to_owned(), "a/c".to_owned())]);
        assert!(moved.last("s", "a/c#1").is_some());
    }
}
