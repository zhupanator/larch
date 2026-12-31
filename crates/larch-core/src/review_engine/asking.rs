//! What a negotiator is asked, and how its answer is read (#9554).
//!
//! A request is made from the records alone. It names no finder, and in
//! exchange 1 it holds nobody's position. Its first line is the digest of the
//! rest, which the answer repeats: so an answer belongs to exactly the items
//! and alternatives that were shown, and whoever kept the request can tell that
//! it wasn't changed.

use super::{
    claims::Claim,
    conversation::Launch,
    discussion::{Joint, Kept, Table},
    material::session,
    position::{
        Condition, EXCHANGES, Position, Positions, Refutation, Required, Same, StandsFor, View,
        Wording,
    },
    posted::public,
    repairs::piece,
    subject::{ClaimId, ClaimRef, Digest, Evidence, ItemId, Party, Severity},
};
use crate::{
    implement_epic::{
        brief::shared_text,
        panel_answer::{CLOSE, Fault, OPEN, between_markers, no_key_mark, quoted},
    },
    text::balanced_fence_line_indices,
};
use std::fmt::Write as _;

const DISCUSS: &str = include_str!("../../../../skills/shared/review/discuss.md");

/// One call's or one waking's worth of a discussion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub role: Party,
    pub exchange: u8,
    /// From 1.
    pub part: u32,
    pub items: Vec<ItemId>,
    pub text: String,
}

/// The first line of a request whose rest is `body`.
fn binding(body: &str) -> String {
    format!("request: {}", &Digest::of(body).as_str()[..16])
}

impl Request {
    fn binding(&self) -> &str {
        self.text.lines().next().unwrap_or_default()
    }
}

/// The request's file beside a reviewer's brief.
pub const REQUEST: &str = "request.md";

/// The files of a reviewer's call for `request`, launched as `launch`.
/// `review` is the full material of the review, and `refused` why the last
/// answer could not be read.
#[must_use]
pub fn files(
    request: &Request,
    review: &[(String, String)],
    launch: &Launch,
    refused: Option<&str>,
) -> Vec<(String, String)> {
    let goes_on = "Its material is in `review/` where you need it again.";
    let brief = format!(
        "# Take your positions\n\nRead `{REQUEST}` beside this brief whole, and answer it as it says. Your working directory is a clone at the reviewed commit. Reach no network, and change and write no file.\n\n{}",
        session(launch, goes_on, refused)
    );
    let mut files = vec![
        ("brief.md".to_owned(), brief),
        (REQUEST.to_owned(), request.text.clone()),
    ];
    let review = review.iter();
    files.extend(review.map(|(path, text)| (format!("review/{path}"), text.clone())));
    files
}

/// The part of the shared text under `heading`, the example in it whole.
fn section(heading: &str) -> Result<String, String> {
    let lines: Vec<&str> = shared_text(DISCUSS).lines().collect();
    let fenced = balanced_fence_line_indices(&lines);
    let starts = |at: &usize| lines[*at].starts_with("## ") && !fenced.contains(at);
    let first = (0..lines.len())
        .filter(starts)
        .find(|at| lines[*at][3..].trim() == heading)
        .ok_or_else(|| format!("skills/shared/review/discuss.md has no section `{heading}`"))?;
    let end = (first + 1..lines.len()).find(starts);
    let own = &lines[first + 1..end.unwrap_or(lines.len())];
    Ok(own.join("\n").trim().to_owned())
}

/// The sections of the shared text that a request is made of.
const SECTIONS: [&str; 5] = [
    "What you decide",
    "The first exchange",
    "The second exchange",
    "Splitting and joining",
    "Your answer",
];

/// `text` as a quotation, so that no line of it is a heading or a label.
fn cited(text: &str) -> String {
    let lines = text.trim().lines().map(|line| format!("> {line}\n"));
    lines.collect()
}

const fn severity(severity: Severity) -> &'static str {
    match severity {
        Severity::Critical => "critical",
        Severity::Blocking => "blocking",
    }
}

/// The view as an answer's heading gives it.
fn heading(view: &View) -> String {
    match view {
        View::Repair { severity: it, .. } => format!("repair {}", severity(*it)),
        View::Older { severity: it } => format!("older {}", it.map_or("minor", severity)),
        View::NotNeeded { why, .. } => format!("not needed: {why}"),
        View::NoDefect => "no defect".to_owned(),
    }
}

fn shown(evidence: &Evidence) -> String {
    format!(
        "{} {}: {}",
        evidence.kind.word(),
        evidence.reference,
        evidence.shows
    )
}

impl Table<'_> {
    /// Every request to `role` in `exchange`: one for the lead, and for another
    /// negotiator as many as its items need. None when nothing is asked.
    ///
    /// # Errors
    /// An exchange 2 before every position of exchange 1 is in, and a third.
    pub fn requests(&self, role: &Party, exchange: u8) -> Result<Vec<Request>, String> {
        if !self.discussion.roles().any(|it| it == role) {
            return Err(format!("{role} takes no position here"));
        }
        let shown: Vec<(ItemId, Vec<&ItemId>, String)> = match exchange {
            1 => (self.kept.iter())
                .map(|it| (it.id.clone(), it.kin.iter().collect(), first(it)))
                .collect(),
            2 => (self.disputed()?.iter())
                .map(|it| Ok((it.id.clone(), Vec::new(), self.second(it)?)))
                .collect::<Result<_, String>>()?,
            _ => {
                return Err(format!(
                    "there are {EXCHANGES} exchanges, and no {exchange}"
                ));
            }
        };
        let leads = *role == self.discussion.lead;
        let limit = if leads {
            usize::MAX
        } else {
            self.discussion.part_chars
        };
        let parts = packed(&shown, limit);
        let count = parts.len();
        (1..)
            .zip(parts)
            .map(|(part, items)| {
                let texts: Vec<&str> = (shown.iter())
                    .filter(|(id, ..)| items.contains(id))
                    .map(|(_, _, text)| text.as_str())
                    .collect();
                let body = body(role, exchange, (part, count), leads, &texts)?;
                Ok(Request {
                    role: role.clone(),
                    exchange,
                    part,
                    items,
                    text: format!("{}\n\n{body}", binding(&body)),
                })
            })
            .collect()
    }

    /// A disputed item with every position on it.
    fn second(&self, joint: &Joint<'_>) -> Result<String, String> {
        let first = &self.kept[joint.of[0]];
        let mut text = format!("## {}. {}\n\n", joint.id, one_line(&first.claims[0].title));
        if let Some(why) = joint.regrouped {
            let of: Vec<&str> = joint
                .of
                .iter()
                .map(|at| self.kept[*at].id.as_str())
                .collect();
            let held: Vec<&str> = joint.claims.iter().map(|it| it.claim.as_str()).collect();
            let _ = writeln!(
                text,
                "{} made this item of {}, with claims {}, because:\n\n{}",
                self.discussion.lead,
                of.join(" and "),
                held.join(", "),
                cited(why)
            );
        }
        for at in &joint.of {
            claims(&mut text, &self.kept[*at]);
        }
        for role in self.discussion.roles() {
            for (_, position) in self.firsts(role, joint) {
                let _ = writeln!(text, "### {role} on {}\n", position.item);
                text.push_str(&self.taken(position)?);
                text.push('\n');
            }
        }
        Ok(text)
    }

    /// A position as it was taken, its condition's text in full.
    fn taken(&self, position: &Position) -> Result<String, String> {
        let mut text = heading(&position.view) + "\n";
        if let View::Repair { condition, .. } = &position.view {
            let condition = self.resolved(condition)?;
            let _ = writeln!(text, "failure: {}", condition.failure);
            if let Required::Text(required) = &condition.required {
                let _ = writeln!(text, "required: {required}");
            }
            for case in &condition.cases {
                let _ = writeln!(text, "case: {case}");
            }
            let _ = writeln!(text, "proof: {}", condition.proof);
            if let Some(contract) = &condition.contract {
                let _ = writeln!(text, "changes contract: {contract}");
            }
        }
        for one in &position.evidence {
            let _ = writeln!(text, "evidence: {}", shown(one));
        }
        for it in &position.refutations {
            let _ = writeln!(text, "refuted: {}", shown(&it.evidence));
            let _ = writeln!(text, "judgment: {}", it.judgment);
        }
        for one in &position.same {
            let answer = if one.one_defect { "yes" } else { "no" };
            let _ = writeln!(text, "same as {}: {answer}", one.claim.claim);
        }
        Ok(cited(&text))
    }

    /// Read `answer` to `request` as positions, in the order of its headings.
    /// They count once [`Table::admit`] has taken the record they are put in.
    ///
    /// # Errors
    /// Every fault of its form, in words that can be told to its author.
    pub fn read(&self, request: &Request, answer: &str) -> Result<Vec<Position>, Fault> {
        no_key_mark(answer)?;
        let lines = between_markers(answer).map_err(Fault::new)?;
        if lines[0].trim() != request.binding() {
            return Err(Fault::new(format!(
                "the first line is not `{}`: it answers another request",
                request.binding()
            )));
        }
        let body = &lines[1..];
        let fenced = balanced_fence_line_indices(body);
        let mut faults = Vec::new();
        let mut sections: Vec<(&str, Fields)> = Vec::new();
        for (at, line) in body.iter().enumerate() {
            let plain = !fenced.contains(&at);
            if let Some(heading) = line.strip_prefix("## ").filter(|_| plain) {
                sections.push((heading, Fields::default()));
                continue;
            }
            match sections.last_mut() {
                Some((heading, fields)) => {
                    if !fields.line(line, plain) {
                        faults.push(format!(
                            "line {} of the answer, below {}, begins with no label of the form, and a further line of a text is set in by two spaces: {}",
                            at + 2,
                            quoted(heading),
                            quoted(line)
                        ));
                    }
                }
                None if line.trim().is_empty() => {}
                None => faults.push(format!("text before the first item: {}", quoted(line))),
            }
        }
        let mut positions: Vec<Position> = Vec::new();
        for (heading, fields) in sections {
            let mut own = Vec::new();
            let one = self.one(request, heading, &fields, &mut own);
            if own.is_empty()
                && let Some(one) = one
            {
                if positions.iter().any(|it| it.item == one.item) {
                    faults.push(format!("{} is answered twice", one.item));
                }
                positions.push(one);
            }
            faults.extend(own);
        }
        let leads = request.role == self.discussion.lead && request.exchange == 1;
        if faults.is_empty() && !leads {
            let missing = |item: &&ItemId| !positions.iter().any(|it| it.item == **item);
            let missing = request.items.iter().filter(missing);
            faults.extend(missing.map(|item| format!("{item} has no position")));
        }
        if faults.is_empty() {
            Ok(positions)
        } else {
            Err(Fault::new(faults.join("; ")))
        }
    }

    /// The position below one heading. A part of it that has a fault is told in
    /// `faults`.
    fn one(
        &self,
        request: &Request,
        heading: &str,
        fields: &Fields,
        faults: &mut Vec<String>,
    ) -> Option<Position> {
        let Some((names, verdict)) = heading.split_once(". ") else {
            faults.push(format!("{} is no `<item>. <view>`", quoted(heading)));
            return None;
        };
        let names: Vec<&str> = names.split('+').map(str::trim).collect();
        let Ok(item) = ItemId::new(names[0]) else {
            faults.push(format!("{} names no item", quoted(heading)));
            return None;
        };
        let what = item.to_string();
        let asked = |name: &str| request.items.iter().any(|it| it.as_str() == name);
        let first_of_lead = request.role == self.discussion.lead && request.exchange == 1;
        let whole = names[0].trim_end_matches(|last: char| last.is_ascii_lowercase());
        let split = first_of_lead && !asked(names[0]);
        for name in names
            .iter()
            .skip(1)
            .chain([if split { &whole } else { &names[0] }])
        {
            if !asked(name) {
                faults.push(format!("{} is no item asked about", quoted(name)));
            }
        }
        if names.len() > 1 && (split || !first_of_lead) {
            faults.push(format!("{what} can't be joined here"));
        }
        if !faults.is_empty() {
            return None;
        }
        let of: Vec<&Kept<'_>> = (names.iter())
            .filter_map(|name| {
                let name = if split { whole } else { *name };
                self.kept.iter().find(|it| it.id.as_str() == name)
            })
            .collect();
        let claims = self.about(
            request,
            (&item, &of),
            fields.one("claims", &what, faults).filter(|_| split),
            faults,
        )?;
        let regrouped = match (split, names.len() > 1) {
            (true, _) => Some("split"),
            (_, true) => Some("joined"),
            _ => None,
        }
        .map(|label| fields.needed(label, &what, faults));
        let view = self.view(request, &item, verdict, fields, faults)?;
        fields.fit(
            &view,
            request.exchange,
            (split, names.len() > 1),
            &what,
            faults,
        );
        let evidence = |label: &str, faults: &mut Vec<String>| {
            let text = fields.one(label, &what, faults)?;
            let read = piece(&text);
            if read.is_none() {
                faults.push(no_piece(&what, label));
            }
            read
        };
        let refutations = fields.refutations(&what, faults);
        let same = self.same(&what, fields, faults);
        let position = Position {
            item,
            claims,
            regrouped,
            view,
            repairs: Vec::new(),
            evidence: fields.pieces("evidence", &what, faults),
            refutations,
            against: fields.pieces("against", &what, faults),
            changed: evidence("changed by", faults),
            same,
        };
        if faults.is_empty()
            && let Err(why) = position.check()
        {
            faults.push(why);
        }
        Some(position)
    }

    fn named(&self, claim: &ClaimId) -> ClaimRef {
        ClaimRef {
            place: self.discussion.place.clone(),
            claim: claim.clone(),
        }
    }

    /// The claims that the position on `item` is about: those `given` for a part
    /// of a split item, else all `of` them.
    fn about(
        &self,
        request: &Request,
        (item, of): (&ItemId, &[&Kept<'_>]),
        given: Option<String>,
        faults: &mut Vec<String>,
    ) -> Option<Vec<ClaimRef>> {
        Some(if request.exchange == 2 {
            let disputed = self.disputed().ok()?;
            disputed.iter().find(|it| it.id == *item)?.claims.to_vec()
        } else if let Some(given) = given {
            (given.split(','))
                .filter_map(|id| match ClaimId::new(id.trim()) {
                    Ok(id) => Some(self.named(&id)),
                    Err(why) => {
                        faults.push(format!("{item}: {why}"));
                        None
                    }
                })
                .collect()
        } else {
            of.iter()
                .flat_map(|it| &it.claims)
                .map(|it| self.named(&it.id))
                .collect()
        })
    }

    /// The answers on the claims beside the item.
    fn same(&self, what: &str, fields: &Fields, faults: &mut Vec<String>) -> Vec<Same> {
        let mut same = Vec::new();
        for (label, answer) in &fields.0 {
            let Some(id) = label.strip_prefix("same as ") else {
                continue;
            };
            match (ClaimId::new(id), answer.trim()) {
                (Ok(id), "yes" | "no") => same.push(Same {
                    claim: self.named(&id),
                    one_defect: answer.trim() == "yes",
                }),
                _ => faults.push(format!("{what}: `same as {id}` is neither yes nor no")),
            }
        }
        same
    }

    fn view(
        &self,
        request: &Request,
        item: &ItemId,
        verdict: &str,
        fields: &Fields,
        faults: &mut Vec<String>,
    ) -> Option<View> {
        let what = item.to_string();
        let grade = |word: &str| match word {
            "critical" => Some(Severity::Critical),
            "blocking" => Some(Severity::Blocking),
            _ => None,
        };
        let verdict = verdict.trim();
        if verdict == "no defect" {
            return Some(View::NoDefect);
        }
        if let Some(why) = verdict.strip_prefix("not needed:") {
            return Some(View::NotNeeded {
                severity: None,
                why: why.trim().to_owned(),
            });
        }
        if let Some(word) = verdict.strip_prefix("older ") {
            let severity = grade(word);
            if severity.is_some() || word == "minor" {
                return Some(View::Older { severity });
            }
        }
        let Some(severity) = verdict.strip_prefix("repair ").and_then(grade) else {
            faults.push(format!(
                "{what}: {} is none of `repair critical`, `repair blocking`, `older critical`, `older blocking`, `older minor`, `not needed: <why>` and `no defect`",
                quoted(verdict)
            ));
            return None;
        };
        if let Some(taken) = fields.one("condition", &what, faults) {
            let name = taken.trim().strip_prefix("as ").unwrap_or_default();
            let (role, on) = match name.split_once(" on ") {
                Some((role, on)) => (role, Some(on)),
                None => (name, None),
            };
            let named = |(of, wording): &&(&Party, Wording)| {
                let from = |on: &str| matches!(wording, Wording::Position { item, .. } if item.as_str() == on);
                of.as_str() == role && on.is_none_or(from)
            };
            let disputed = (request.exchange == 2)
                .then(|| self.disputed().ok())
                .flatten();
            let joint = disputed.iter().flatten().find(|it| it.id == *item);
            let all = joint.map_or_else(Vec::new, |joint| self.alternatives(joint));
            let mut fitting = all.iter().filter(named);
            if let (Some((_, wording)), None) = (fitting.next(), fitting.next()) {
                return Some(View::Repair {
                    severity,
                    condition: wording.clone(),
                });
            }
            faults.push(format!(
                "{what}: {} is no one condition shown to you",
                quoted(&taken)
            ));
            return None;
        }
        let required = fields.needed("required", &what, faults);
        let required = match required.strip_prefix("as B") {
            None => Required::Text(required),
            Some(rest) => {
                let named = rest.split_once('.').and_then(|(claim, text)| {
                    let claim = ClaimId::new(&format!("B{claim}")).ok()?;
                    let text = text.trim().parse::<usize>().ok()?.checked_sub(1)?;
                    Some(Required::Proposal { claim, text })
                });
                if named.is_none() {
                    faults.push(format!("{what}: {} is no proposal", quoted(&required)));
                }
                named?
            }
        };
        Some(View::Repair {
            severity,
            condition: Wording::Text(Box::new(Condition {
                failure: fields.needed("failure", &what, faults),
                required,
                cases: fields.all("case").map(str::to_owned).collect(),
                proof: fields.needed("proof", &what, faults),
                contract: fields.one("changes contract", &what, faults),
            })),
        })
    }

    /// The positions that `by` gives in `answer` to `request`, checked against
    /// what is known.
    ///
    /// # Errors
    /// What is wrong with them, in words that can be told to their author.
    pub fn take(
        &self,
        request: &Request,
        (by, stands_for): (&Party, Option<StandsFor>),
        answer: &str,
    ) -> Result<Positions, Fault> {
        let items = self.read(request, answer)?;
        let positions = self.record((by, stands_for), request.exchange, items);
        self.admit(&positions).map_err(Fault::new)?;
        public(&positions)
    }

    /// The record of what `by` answered in `exchange`, all its parts together.
    #[must_use]
    pub fn record(
        &self,
        (by, stands_for): (&Party, Option<StandsFor>),
        exchange: u8,
        items: Vec<Position>,
    ) -> Positions {
        Positions {
            place: self.discussion.place.clone(),
            exchange,
            by: by.clone(),
            calls: Vec::new(),
            stands_for,
            claims: self.discussion.claims.clone(),
            shown: self.shown(exchange),
            items,
        }
    }
}

fn no_piece(what: &str, label: &str) -> String {
    format!("{what}'s `{label}` is no `<test, contract, code or run> <where>: <what it shows>`")
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn proposals(text: &mut String, what: &str, claim: &Claim) {
    let _ = writeln!(text, "{what}, {}:\n", one_line(&claim.at));
    for (at, one) in claim.texts.iter().enumerate() {
        let _ = writeln!(text, "Proposal {}.{}\n\n{}", claim.id, at + 1, cited(one));
    }
    if let Some(older) = &claim.older {
        let _ = writeln!(text, "Its finder calls it older:\n\n{}", cited(older));
    }
}

fn body(
    role: &Party,
    exchange: u8,
    (part, count): (u32, usize),
    leads: bool,
    items: &[&str],
) -> Result<String, String> {
    let [decide, first, second, regroup, answer] = SECTIONS;
    let mut text = format!("# Positions, exchange {exchange}\n\nYou speak as `{role}`.");
    if count > 1 {
        let _ = write!(
            text,
            " These are too many items for one request: this is part {part} of {count}."
        );
    }
    let own = match (exchange, leads) {
        (1, true) => vec![decide, first, regroup],
        (1, false) => vec![decide, first],
        _ => vec![decide, second],
    };
    for heading in own.into_iter().chain([answer]) {
        let _ = write!(text, "\n\n{}", section(heading)?);
    }
    text = text.replace("{{open}}", OPEN).replace("{{close}}", CLOSE);
    let _ = write!(text, "\n\n# The items\n\n{}", items.concat());
    Ok(text)
}

/// An item as nobody has judged it.
fn first(item: &Kept<'_>) -> String {
    let mut text = format!("## {}. {}\n\n", item.id, one_line(&item.claims[0].title));
    claims(&mut text, item);
    text
}

/// The claims of `item`, with what may be the same defect.
fn claims(text: &mut String, item: &Kept<'_>) {
    if item.unfiltered {
        text.push_str("The judge gave no decision on this item.\n\n");
    }
    for claim in &item.claims {
        proposals(text, &format!("Claim {}", claim.id), claim);
    }
    for other in &item.kin {
        let _ = writeln!(text, "It may be the same defect as {other}.\n");
    }
    for group in &item.beside {
        let head = &group[0].id;
        let _ = writeln!(
            text,
            "Claim {head} goes to an issue of its own, unless it is this very defect. Answer that with `same as {head}: yes` or `no`, and judge nothing else about it.\n"
        );
        for claim in group {
            let _ = writeln!(text, "Claim {}, {}:\n", claim.id, one_line(&claim.at));
            for one in &claim.texts {
                let _ = writeln!(text, "{}", cited(one));
            }
        }
    }
}

/// Items put into parts of at most `limit` characters, in their order. Those
/// that may be one defect stay together, whatever their size.
fn packed(items: &[(ItemId, Vec<&ItemId>, String)], limit: usize) -> Vec<Vec<ItemId>> {
    let mut together: Vec<Vec<usize>> = Vec::new();
    for (at, (id, kin, _)) in items.iter().enumerate() {
        let near = |of: &usize| {
            let (other, others, _) = &items[*of];
            kin.contains(&other) || others.contains(&id)
        };
        let (own, rest): (Vec<_>, Vec<_>) =
            (together.into_iter()).partition(|group| group.iter().any(near));
        together = rest;
        let mut group: Vec<usize> = own.into_iter().flatten().collect();
        group.push(at);
        together.push(group);
    }
    together.sort_by_key(|group| group.iter().min().copied());
    let mut parts: Vec<(usize, Vec<usize>)> = Vec::new();
    for group in together {
        let size: usize = group.iter().map(|at| items[*at].2.chars().count()).sum();
        match parts.last_mut() {
            Some((held, part)) if held.saturating_add(size) <= limit => {
                *held += size;
                part.extend(group);
            }
            _ => parts.push((size, group)),
        }
    }
    let ids = |(_, mut part): (usize, Vec<usize>)| {
        part.sort_unstable();
        part.into_iter().map(|at| items[at].0.clone()).collect()
    };
    parts.into_iter().map(ids).collect()
}

/// The labelled lines below a heading, a further line joined to the one before.
#[derive(Default)]
struct Fields(Vec<(String, String)>);

pub(super) const LABELS: [&str; 14] = [
    "failure",
    "required",
    "case",
    "proof",
    "changes contract",
    "condition",
    "evidence",
    "refuted",
    "judgment",
    "against",
    "changed by",
    "split",
    "joined",
    "claims",
];

impl Fields {
    /// Take one line, unless it neither has a label nor goes on with a text.
    fn line(&mut self, line: &str, plain: bool) -> bool {
        if plain
            && let Some((label, rest)) = line.split_once(':')
            && (LABELS.contains(&label) || label.starts_with("same as B"))
        {
            self.0.push((label.to_owned(), rest.trim().to_owned()));
            return true;
        }
        let blank = line.trim().is_empty();
        let Some((_, last)) = self.0.last_mut() else {
            return blank;
        };
        last.push('\n');
        last.push_str(line.strip_prefix("  ").unwrap_or(line));
        blank || !plain || line.starts_with("  ")
    }

    /// The evidence of every line with `label`.
    fn pieces(&self, label: &str, what: &str, faults: &mut Vec<String>) -> Vec<Evidence> {
        let read = |text| {
            let read = piece(text);
            if read.is_none() {
                faults.push(no_piece(what, label));
            }
            read
        };
        self.all(label).filter_map(read).collect()
    }

    /// Each `refuted:` line with the `judgment:` line that follows it.
    fn refutations(&self, what: &str, faults: &mut Vec<String>) -> Vec<Refutation> {
        let mut all: Vec<Refutation> = Vec::new();
        let mut open = false;
        for (label, text) in &self.0 {
            match label.as_str() {
                "refuted" if open => faults.push(format!(
                    "{what} needs a `judgment:` line for each `refuted:` line, below it"
                )),
                "refuted" => match piece(text.trim()) {
                    Some(evidence) => {
                        open = true;
                        all.push(Refutation {
                            evidence,
                            judgment: String::new(),
                        });
                    }
                    None => faults.push(no_piece(what, "refuted")),
                },
                "judgment" => match all.last_mut().filter(|_| open) {
                    Some(last) => {
                        open = false;
                        text.trim().clone_into(&mut last.judgment);
                    }
                    None => faults.push(format!(
                        "{what} has a `judgment:` line with no `refuted:` line before it"
                    )),
                },
                _ => {}
            }
        }
        if open {
            faults.push(format!(
                "{what} needs a `judgment:` line for each `refuted:` line, below it"
            ));
        }
        all
    }

    /// Fault each line that the position doesn't take as it stands.
    fn fit(
        &self,
        view: &View,
        exchange: u8,
        (split, joined): (bool, bool),
        what: &str,
        faults: &mut Vec<String>,
    ) {
        let has = |label: &str| self.all(label).next().is_some();
        let repair = matches!(view, View::Repair { .. });
        for (label, _) in &self.0 {
            let applies = match label.as_str() {
                "failure" | "required" | "case" | "proof" | "changes contract" => {
                    repair && !has("condition")
                }
                "condition" => repair,
                "against" | "changed by" => exchange == 2,
                "split" | "claims" => split,
                "joined" => joined,
                _ => true,
            };
            if !applies {
                // One of [`LABELS`], and so no text of the answer's own.
                faults.push(format!("{what} takes no `{label}:` line as it stands"));
            }
        }
    }

    fn all<'f>(&'f self, label: &'f str) -> impl Iterator<Item = &'f str> {
        (self.0.iter())
            .filter(move |(of, _)| of == label)
            .map(|(_, text)| text.trim())
    }

    fn one(&self, label: &str, what: &str, faults: &mut Vec<String>) -> Option<String> {
        let mut all = self.all(label);
        let first = all.next().map(str::to_owned);
        if all.next().is_some() {
            faults.push(format!("{what} has more than one `{label}:` line"));
        }
        first
    }

    fn needed(&self, label: &str, what: &str, faults: &mut Vec<String>) -> String {
        let text = self.one(label, what, faults).unwrap_or_default();
        if text.is_empty() {
            faults.push(format!("{what} needs a `{label}:` line"));
        }
        text
    }
}
