//! `docs/implement-epic-rationale.md` gives the reason for each rule the
//! `/implement-epic` briefs state without one (#9212, rule 8). Each reason
//! has its own section and is stated without pointing anywhere else.

const PAGE: &str = include_str!("../../../docs/implement-epic-rationale.md");

/// The reasons, one section each: those of both protocols or of protocol 3,
/// then those of protocol 2 alone.
const REASONS: [&str; 19] = [
    "Why the owner writes its own code",
    "Why a panel of other vendors",
    "Why the review runs beside CI",
    "Why one session a member a step",
    "Why nobody votes",
    "Why two rounds and one last resort",
    "Why the epic is reviewed as a whole",
    "Why round files are trusted from the run's account alone",
    "Why a lift needs the operator's recorded word",
    "Why a protocol is pinned to the epic",
    "Protocol 2: why a judge filters new findings",
    "Protocol 2: why only contested items are discussed",
    "Protocol 2: why the caps of 2 and 3",
    "Protocol 2: why one check after agreement",
    "Protocol 2: why decisions are taken alone and none escalated",
    "Protocol 2: why the fixer and successor limits",
    "Protocol 2: why one wait a message",
    "Protocol 2: why nothing is left running",
    "Protocol 2: why the session agent never stops an owner",
];

/// Each `## ` section of the page: its heading and its text.
fn sections(page: &str) -> Vec<(&str, String)> {
    let mut sections: Vec<(&str, String)> = Vec::new();
    for line in page.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            sections.push((heading.trim(), String::new()));
        } else if let Some((_, text)) = sections.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    sections
}

#[test]
fn every_reason_has_its_own_section() {
    let headings: Vec<&str> = sections(PAGE).iter().map(|(heading, _)| *heading).collect();
    assert_eq!(headings, REASONS);
}

#[test]
fn every_reason_stands_alone() {
    for (heading, text) in sections(PAGE) {
        assert!(!text.trim().is_empty(), "{heading}: no reason given");
        let lower = text.to_lowercase();
        for pointer in ["](", "<http", "§", "see ", "#9", ".md"] {
            assert!(
                !lower.contains(pointer),
                "{heading}: points elsewhere with {pointer:?}"
            );
        }
    }
}
