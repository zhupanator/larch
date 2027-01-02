//! What a negotiator is asked, and how its answer is read (#9554).
//!
//! A request is made from the records alone. It names no finder, and in
//! exchange 1 it holds nobody's position. Its first line is the digest of the
//! rest, which the answer repeats: so an answer belongs to exactly the items
//! and alternatives that were shown, and whoever kept the request can tell that
//! it wasn't changed.

use super::{
    claims::{BEHIND, Claim},
    conversation::Launch,
    discussion::{Joint, Kept, Table, candidates, led_by, part_of},
    material::{AFRESH, Read, session},
    position::{
        Adequate, Answer, Condition, EXCHANGES, Position, Positions, Refutation, Required, Same,
        StandsFor, View, Wording,
    },
    posted::public,
    repairs::piece,
    settled::{Broken, Candidate, Choices, Chose, Chosen, Settled},
    subject::{ClaimId, ClaimRef, Digest, Evidence, ItemId, Party, Severity},
};
use crate::{
    implement_epic::{
        brief::section,
        panel_answer::{CLOSE, Fault, OPEN, between_markers, no_key_mark, quoted},
    },
    text::balanced_fence_line_indices,
};
use std::fmt::Write as _;

const DISCUSS: &str = include_str!("../../../../skills/shared/review/discuss.md");
const CHOOSE: &str = include_str!("../../../../skills/shared/review/choose.md");

/// One call's or one waking's worth of a discussion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub role: Party,
    /// 0 for the lead's choice of repairs, which is no exchange.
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
    /// What `role` alone is asked about `items`, which is no exchange.
    pub(super) fn new(role: Party, items: Vec<ItemId>, body: &str) -> Self {
        Self {
            role,
            exchange: 0,
            part: 1,
            items,
            text: format!("{}\n\n{body}", binding(body)),
        }
    }

    fn binding(&self) -> &str {
        self.text.lines().next().unwrap_or_default()
    }

    /// The claim that the label of a [`SAME_AS`] line names, by its own id or by
    /// that of the item it leads: `B026` or `C1-R1-B026`. None for an item of
    /// another round than those asked about, and for any other label.
    fn same_as(&self, label: &str) -> Option<ClaimId> {
        let name = label.strip_prefix(SAME_AS)?;
        ClaimId::new(name).ok().or_else(|| {
            let (round, claim) = led_by(name)?;
            let here = |it: &ItemId| {
                led_by(part_of(it).unwrap_or(it.as_str())).is_some_and(|(own, _)| own == round)
            };
            self.items.iter().any(here).then_some(claim)
        })
    }
}

/// Begins the label of an answer on what may be one defect with an item. The
/// name of the claim or item follows.
pub(super) const SAME_AS: &str = "same as ";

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
        session(
            launch,
            &Read {
                goes_on,
                afresh: AFRESH
            },
            refused
        )
    );
    let mut files = vec![
        ("brief.md".to_owned(), brief),
        (REQUEST.to_owned(), request.text.clone()),
    ];
    let review = review.iter();
    files.extend(review.map(|(path, text)| (format!("review/{path}"), text.clone())));
    files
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
pub(crate) fn cited(text: &str) -> String {
    let lines = text.trim().lines().map(|line| format!("> {line}\n"));
    lines.collect()
}

pub(crate) const fn severity(severity: Severity) -> &'static str {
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

pub(crate) fn shown(evidence: &Evidence) -> String {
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
                let mut body = body(role, exchange, (part, count), leads)?;
                if self.discussion.chooses() {
                    let _ = write!(body, "\n\n{}", section(CHOOSE, "The repair")?);
                }
                if !self.discussion.earlier.is_empty() {
                    let _ = write!(body, "\n\n{}\n", section(CHOOSE, "The earlier defects")?);
                    for one in &self.discussion.earlier {
                        let text = format!("{}\n{}", one.failure, one.required);
                        let title = one_line(&one.title);
                        let _ = write!(body, "\n`{}`. {title}\n\n{}", one.id, cited(&text));
                    }
                }
                let _ = write!(body, "\n\n# The items\n\n{}", texts.concat());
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
        let named = candidates(&self.sides(joint, false));
        if !named.is_empty() {
            let _ = writeln!(text, "### The repairs named\n");
            numbered(&mut text, &named);
        }
        Ok(text)
    }

    /// What the lead is asked when some repair has no two supporters, `None`
    /// when nothing is left to it.
    ///
    /// # Errors
    /// As [`Table::settle`].
    pub fn choice_request(&self) -> Result<Option<Request>, String> {
        let due = self.unchosen()?;
        if due.is_empty() {
            return Ok(None);
        }
        let lead = &self.discussion.lead;
        let mut body = format!(
            "# Repairs to choose\n\nYou speak as `{lead}`.\n\n{}\n\n# The items\n\n",
            section(CHOOSE, "The driver's choice")?
        )
        .replace("{{open}}", OPEN)
        .replace("{{close}}", CLOSE);
        for item in &due {
            let Settled::Repair {
                severity: grade,
                condition,
                ..
            } = &item.outcome
            else {
                continue;
            };
            let _ = writeln!(body, "## {}. {}\n", item.id, severity(*grade));
            let mut text = String::new();
            condition_lines(&mut text, &self.resolved(condition)?);
            let _ = writeln!(body, "{}", cited(&text));
            let named = self.named_for(&item.id)?;
            if named.is_empty() {
                body.push_str("Nobody named a repair that meets it.\n\n");
            }
            numbered(&mut body, &named);
        }
        let items = due.into_iter().map(|it| it.id).collect();
        Ok(Some(Request::new(lead.clone(), items, &body)))
    }

    /// The choices that the lead gives in `answer` to `request`.
    ///
    /// # Errors
    /// Every fault of its form, or a choice that isn't left to the lead.
    pub fn take_choices(&self, request: &Request, answer: &str) -> Result<Choices, Fault> {
        no_key_mark(answer)?;
        let (sections, mut faults) = sections(request, answer)?;
        let mut items: Vec<Chose> = Vec::new();
        for id in &request.items {
            let own = |it: &&Section<'_>| {
                (it.0.split_once(". ")).is_some_and(|(name, _)| name == id.as_str())
            };
            let mut all = sections.iter().filter(own);
            let (Some((heading, fields)), None) = (all.next(), all.next()) else {
                faults.push(format!("{id} needs one heading `## {id}. <choice>`"));
                continue;
            };
            let verdict = heading.split_once(". ").map_or("", |(_, it)| it.trim());
            let written = verdict == "written";
            let infeasible = verdict.strip_prefix("infeasible:");
            let takes = |label: &str| match label {
                "repair" => written,
                "breaks" => written || infeasible.is_some(),
                _ => false,
            };
            for (label, _) in fields.0.iter().filter(|(label, _)| !takes(label)) {
                faults.push(format!("{id} takes no `{label}:` line as it stands"));
            }
            let mut breaks = Vec::new();
            for line in fields.all("breaks") {
                match Broken::parse(line) {
                    Some(one) => breaks.push(one),
                    None => faults.push(format!(
                        "{id}: {} is no `<number> <architecture file>:<line>: <why>`",
                        quoted(line)
                    )),
                }
            }
            let chosen = if written {
                let repair = fields.needed("repair", id.as_str(), &mut faults);
                if refers(&repair) {
                    faults.push(format!(
                        "{id}: write the repair out, and not as {}",
                        quoted(&repair)
                    ));
                }
                Some(Chosen::Written { repair, breaks })
            } else if let Some(why) = infeasible {
                Some(Chosen::Infeasible {
                    why: why.trim().to_owned(),
                    breaks,
                })
            } else {
                number(verdict).map(|candidate| Chosen::ByDriver { candidate })
            };
            match chosen {
                Some(chosen) => items.push(Chose {
                    item: id.clone(),
                    chosen,
                }),
                None => faults.push(format!(
                    "{id}: {} is none of `as <number>`, `written` and `infeasible: <why>`",
                    quoted(verdict)
                )),
            }
        }
        if sections.len() > request.items.len() {
            faults.push("an item that wasn't asked about is answered".to_owned());
        }
        if !faults.is_empty() {
            return Err(Fault::new(faults.join("; ")));
        }
        let choices = Choices {
            place: self.discussion.place.clone(),
            claims: self.discussion.claims.clone(),
            positions: self.records(),
            by: self.discussion.lead.clone(),
            items,
        };
        public(&choices)
    }

    /// A position as it was taken, its condition's text in full.
    fn taken(&self, position: &Position) -> Result<String, String> {
        let mut text = heading(&position.view) + "\n";
        if let View::Repair { condition, .. } = &position.view {
            condition_lines(&mut text, &self.resolved(condition)?);
        }
        for one in &position.evidence {
            let _ = writeln!(text, "evidence: {}", shown(one));
        }
        for it in &position.refutations {
            let label = if it.grade { "refuted grade" } else { "refuted" };
            let _ = writeln!(text, "{label}: {}", shown(&it.evidence));
            let _ = writeln!(text, "judgment: {}", it.judgment);
        }
        if let Some(known) = &position.known {
            let _ = writeln!(text, "known: {known}");
        }
        for one in &position.same {
            let answer = if one.one_defect { "yes" } else { "no" };
            let _ = writeln!(text, "{SAME_AS}{}: {answer}", one.claim.claim);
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
        let (sections, mut faults) = sections(request, answer)?;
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
            (split, names.len() > 1, self.discussion.chooses()),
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
        let same = self.same(request, &what, fields, faults);
        let repairs = self.repairs(request, (&item, &claims), fields, faults);
        let known = fields.one("known", &what, faults).and_then(|id| {
            let read = ItemId::new(&id).ok();
            if read.is_none() {
                faults.push(format!("{what}: {} is no defect's name", quoted(&id)));
            }
            read
        });
        let position = Position {
            item,
            claims,
            regrouped,
            view,
            repairs,
            evidence: fields.pieces("evidence", &what, faults),
            refutations,
            against: fields.against(&what, faults),
            changed: evidence("changed by", faults),
            same,
            known,
        };
        if faults.is_empty()
            && let Err(why) = position.check()
        {
            faults.push(why);
        }
        Some(position)
    }

    /// The repairs named below `item`, which is about `claims`, each by its text.
    fn repairs(
        &self,
        request: &Request,
        (item, claims): (&ItemId, &[ClaimRef]),
        fields: &Fields,
        faults: &mut Vec<String>,
    ) -> Vec<Adequate> {
        let shown = || {
            let disputed = self.disputed().ok().filter(|_| request.exchange == 2)?;
            let joint = disputed.iter().find(|it| it.id == *item)?;
            Some(candidates(&self.sides(joint, false)))
        };
        let what = item.to_string();
        let wanted = fields.one("repair", &what, faults);
        let all = (wanted.iter().map(|text| (text.as_str(), true)))
            .chain(fields.all("adequate").map(|text| (text, false)));
        let mut repairs = Vec::new();
        for (text, supported) in all {
            let proposal = text.strip_prefix("as B").filter(|it| !it.contains(' '));
            let repair = match (number(text), proposal) {
                (Some(number), _) => shown().and_then(|all| Some(all.get(number)?.repair.clone())),
                (None, Some(proposal)) => self.proposed(claims, proposal),
                (None, None) => Some(text.to_owned()).filter(|it| !refers(it)),
            };
            match repair {
                Some(repair) => repairs.push(Adequate { repair, supported }),
                None => faults.push(format!(
                    "{what}: {} is no repair shown to you for it",
                    quoted(text)
                )),
            }
        }
        repairs
    }

    /// The repair that the finder of one of the item's `claims` proposed, by `001.1`. That
    /// of another claim would come without what is known of that one, so it is refused, as
    /// a demand is.
    fn proposed(&self, claims: &[ClaimRef], proposal: &str) -> Option<String> {
        let (claim, text) = proposal.split_once('.')?;
        let at = text.parse::<usize>().ok()?.checked_sub(1)?;
        let own = |it: &&&Claim| it.id.as_str().strip_prefix('B') == Some(claim);
        let of_item = |it: &&&Claim| claims.iter().any(|one| one.claim == it.id);
        let mut all = self.kept.iter().flat_map(|it| &it.claims);
        let text = all.find(|it| own(it) && of_item(it))?.texts.get(at)?;
        let mut lines = text.lines().skip_while(|it| !it.starts_with("Repair:"));
        let first = lines.next()?.strip_prefix("Repair:")?;
        let rest = lines.take_while(|line| !BEHIND.iter().any(|label| line.starts_with(label)));
        let repair = std::iter::once(first)
            .chain(rest)
            .collect::<Vec<_>>()
            .join("\n");
        Some(repair.trim().to_owned()).filter(|it| !it.is_empty())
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

    /// The answers on what may be one defect with the item.
    fn same(
        &self,
        request: &Request,
        what: &str,
        fields: &Fields,
        faults: &mut Vec<String>,
    ) -> Vec<Same> {
        let mut same = Vec::new();
        for (label, answer) in &fields.0 {
            let Some(id) = request.same_as(label) else {
                continue;
            };
            match answer.trim() {
                "yes" | "no" => same.push(Same {
                    claim: self.named(&id),
                    one_defect: answer.trim() == "yes",
                }),
                _ => faults.push(format!("{what}: `{SAME_AS}{id}` is neither yes nor no")),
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
        // A list of names alone. What else is refused can hold the answer's text.
        self.admit_same(&positions.items).map_err(Fault::whole)?;
        self.admit(&positions).map_err(Fault::of_content)?;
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

/// A heading and the lines below it.
pub(super) type Section<'a> = (&'a str, Fields);

/// The answer's headings with the lines below each, and what is no line of the
/// form.
pub(super) fn sections<'a>(
    request: &Request,
    answer: &'a str,
) -> Result<(Vec<Section<'a>>, Vec<String>), Fault> {
    let known = |label: &str| {
        LABELS.contains(&label) || REPAIRS.contains(&label) || request.same_as(label).is_some()
    };
    labelled(request, answer, &known)
}

/// Refuse an answer whose `lines` say, above every heading, that something needed could
/// not be read.
pub(super) fn was_read(lines: &[&str]) -> Result<(), Fault> {
    let fenced = balanced_fence_line_indices(lines);
    let plain = (lines.iter().enumerate()).filter(|(at, _)| !fenced.contains(at));
    let mut above = plain.take_while(|(_, line)| !line.starts_with("## "));
    if above.any(|(_, line)| line.starts_with("unread:")) {
        return Err(Fault::new(
            "you could not read what you need to judge".to_owned(),
        ));
    }
    Ok(())
}

/// As [`sections`], for a form whose labels are those `known`.
pub(super) fn labelled<'a>(
    request: &Request,
    answer: &'a str,
    known: &dyn Fn(&str) -> bool,
) -> Result<(Vec<Section<'a>>, Vec<String>), Fault> {
    let lines = between_markers(answer).map_err(Fault::new)?;
    if lines[0].trim() != request.binding() {
        return Err(Fault::new(format!(
            "the first line is not `{}`: it answers another request",
            request.binding()
        )));
    }
    let body = &lines[1..];
    was_read(body)?;
    let fenced = balanced_fence_line_indices(body);
    let mut faults = Vec::new();
    let mut sections: Vec<Section<'_>> = Vec::new();
    for (at, line) in body.iter().enumerate() {
        let plain = !fenced.contains(&at);
        if let Some(heading) = line.strip_prefix("## ").filter(|_| plain) {
            sections.push((heading, Fields::default()));
            continue;
        }
        match sections.last_mut() {
            Some((heading, fields)) => {
                if !fields.line(line, plain, known) {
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
    Ok((sections, faults))
}

/// Whether `text` means a repair by its number or its proposal, well formed or
/// not.
fn refers(text: &str) -> bool {
    let name = text
        .trim()
        .strip_prefix("as ")
        .unwrap_or_default()
        .trim_start();
    (name.strip_prefix(['B', 'b']).unwrap_or(name))
        .starts_with(|first: char| first.is_ascii_digit())
}

/// The place in a list, from 0, that `as 2` names.
fn number(text: &str) -> Option<usize> {
    let digits = text.trim().strip_prefix("as ")?;
    digits.parse::<usize>().ok()?.checked_sub(1)
}

/// `repairs` as they are named by their number.
fn numbered(text: &mut String, repairs: &[Candidate]) {
    let names = |of: &[Party]| {
        let names: Vec<&str> = of.iter().map(Party::as_str).collect();
        if names.is_empty() {
            "nobody".to_owned()
        } else {
            names.join(", ")
        }
    };
    for (at, one) in repairs.iter().enumerate() {
        let _ = writeln!(
            text,
            "Repair {}, wanted by {}, adequate to {}:\n\n{}",
            at + 1,
            names(&one.supported_by),
            names(&one.adequate_to),
            cited(&one.repair)
        );
    }
}

pub(super) fn condition_lines(text: &mut String, condition: &Condition) {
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

fn no_piece(what: &str, label: &str) -> String {
    format!("{what}'s `{label}` is no `<test, contract, code or run> <where>: <what it shows>`")
}

pub(super) fn one_line(text: &str) -> String {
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
    if let Some(beside) = &claim.beside {
        let _ = writeln!(
            text,
            "It lies beside the repairs that were checked, and its finder calls it ultra-serious:\n\n{}\n\nIt is repaired only when the code shows that: then it is `repair critical`. One that is real and smaller is `not needed: smaller`.\n",
            cited(beside)
        );
    }
}

fn body(
    role: &Party,
    exchange: u8,
    (part, count): (u32, usize),
    leads: bool,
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
        let _ = write!(text, "\n\n{}", section(DISCUSS, heading)?);
    }
    Ok(text.replace("{{open}}", OPEN).replace("{{close}}", CLOSE))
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
        for own in &claim.carried {
            let _ = writeln!(
                text,
                "Claim {} says that `{own}`, which an earlier review handed on, still fails. That review settled what it is and what has to hold. Say whether it holds now.\n",
                claim.id
            );
        }
        if claim.unseen.is_some() {
            let _ = writeln!(
                text,
                "Claim {} says only that nobody could examine this, so it counts as not shown to be met. Look yourself, and take one of three views. `no defect`, with evidence that it is met. A repair, with evidence of a defect that you saw: that nobody could look is none. Or `not needed: nobody could examine it`, with where you looked: then it stays open by its name, and nobody repairs anything for it.\n",
                claim.id
            );
        }
        proposals(text, &format!("Claim {}", claim.id), claim);
    }
    for other in &item.kin {
        let _ = writeln!(
            text,
            "It may be the same defect as {other}. That is a hint, and needs no answer.\n"
        );
    }
    for group in &item.beside {
        let head = &group[0].id;
        let _ = writeln!(
            text,
            "Claim {head} goes to an issue of its own, unless it is this very defect. That needs an answer: say `{SAME_AS}{head}: yes` or `no`, and judge nothing else about it.\n"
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
pub(super) struct Fields(pub(super) Vec<(String, String)>);

pub(super) const LABELS: [&str; 16] = [
    "failure",
    "required",
    "case",
    "proof",
    "changes contract",
    "condition",
    "evidence",
    "refuted",
    "refuted grade",
    "judgment",
    "against",
    "answers",
    "changed by",
    "split",
    "joined",
    "claims",
];

/// The labels that an answer has only in the review of an epic.
const REPAIRS: [&str; 5] = ["repair", "adequate", "known", "title", "breaks"];

impl Fields {
    /// Take one line, unless it neither has a label nor goes on with a text.
    fn line(&mut self, line: &str, plain: bool, known: &dyn Fn(&str) -> bool) -> bool {
        if plain
            && let Some((label, rest)) = line.split_once(':')
            && known(label)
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
    pub(super) fn pieces(
        &self,
        label: &str,
        what: &str,
        faults: &mut Vec<String>,
    ) -> Vec<Evidence> {
        let read = |text| {
            let read = piece(text);
            if read.is_none() {
                faults.push(no_piece(what, label));
            }
            read
        };
        self.all(label).filter_map(read).collect()
    }

    /// Each `against:` line with the `answers:` line that follows it.
    fn against(&self, what: &str, faults: &mut Vec<String>) -> Vec<Answer> {
        let mut all: Vec<Answer> = Vec::new();
        for (label, text) in &self.0 {
            match (label.as_str(), all.last_mut()) {
                ("against", _) => match piece(text.trim()) {
                    Some(evidence) => all.push(Answer {
                        to: String::new(),
                        evidence,
                    }),
                    None => faults.push(no_piece(what, "against")),
                },
                ("answers", Some(last)) if last.to.is_empty() => {
                    text.trim().clone_into(&mut last.to);
                }
                ("answers", _) => faults.push(format!(
                    "{what} has an `answers:` line with no `against:` line before it"
                )),
                _ => {}
            }
        }
        if all.iter().any(|it| it.to.is_empty()) {
            faults.push(format!(
                "{what} needs an `answers:` line for each `against:` line, below it"
            ));
        }
        all
    }

    /// Each `refuted:` line with the `judgment:` line that follows it.
    fn refutations(&self, what: &str, faults: &mut Vec<String>) -> Vec<Refutation> {
        let mut all: Vec<Refutation> = Vec::new();
        let mut open = false;
        for (label, text) in &self.0 {
            match label.as_str() {
                "refuted" | "refuted grade" if open => faults.push(format!(
                    "{what} needs a `judgment:` line for each `refuted:` line, below it"
                )),
                "refuted" | "refuted grade" => match piece(text.trim()) {
                    Some(evidence) => {
                        open = true;
                        all.push(Refutation {
                            evidence,
                            grade: label == "refuted grade",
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
        (split, joined, chooses): (bool, bool, bool),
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
                "repair" | "adequate" => repair && chooses,
                "known" => chooses,
                // Of a finding's words for one project, and of the driver's choice.
                "title" | "breaks" => false,
                "against" | "answers" | "changed by" => exchange == 2,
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

    pub(super) fn all<'f>(&'f self, label: &'f str) -> impl Iterator<Item = &'f str> {
        (self.0.iter())
            .filter(move |(of, _)| of == label)
            .map(|(_, text)| text.trim())
    }

    pub(super) fn one(&self, label: &str, what: &str, faults: &mut Vec<String>) -> Option<String> {
        let mut all = self.all(label);
        let first = all.next().map(str::to_owned);
        if all.next().is_some() {
            faults.push(format!("{what} has more than one `{label}:` line"));
        }
        first
    }

    pub(super) fn needed(&self, label: &str, what: &str, faults: &mut Vec<String>) -> String {
        let text = self.one(label, what, faults).unwrap_or_default();
        if text.is_empty() {
            faults.push(format!("{what} needs a `{label}:` line"));
        }
        text
    }
}
