//! A round of an epic's final review (#9563): from the driver's map to each
//! project's findings.
//!
//! The engine asks the driver for judgments and has the panel called. It takes
//! its subject from its caller, knows no session, state table or forge, and
//! writes nothing outside the folder of the review. That folder holds text and
//! private findings of every project, so nothing of it is posted.
//!
//! Every step is on disk before the next. So [`Review::go_on`] asked again, in
//! another session too, goes on where the last one ended.

use super::{
    discussing::{Held as Discussed, Negotiated, Negotiator, Step},
    driving::{Ledger, Out, keep, load, save, text, written},
    keeping::Keeper,
    local_findings::{Before, Told, known},
    sorting::{self, Begin, CLAIMS, Launcher, SORTED, Sorted, Trees, at_once},
};
use larch_core::{
    OrderedJson,
    implement_epic::{
        epic_snapshot::{
            Pinned, Role, Snapshot, Source,
            map::{Judged, Map},
            renamed,
        },
        grand_result::{GrandResult, unexamined, with_gaps},
        grand_review::Findings,
    },
    review_engine::{
        call::Duty,
        claims::{Inventory, Sorting},
        conversation::{Launched, Missed, RunsOn},
        discussion::{Discussion, Seat},
        ledger::Status,
        left::Gap,
        localizing::project_in,
        panel::{Panel, Reviewer},
        record::{RecordRef, write},
        sorting::{Material, PART_TOKENS},
        subject::{Assignment, Commit, Digest, ItemId, LIMIT, Party, Place, Revision, Unit},
    },
};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// Texts by the paths that a reviewer reads them at.
type Files = Vec<(String, String)>;

/// In every reviewer's material: the map, and what was handed on, whole.
const MAP_READ: &str = "epic/map.json";
const CARRIED: &str = "epic/carried.json";

/// A cycle's checked map, in the folder of its snapshot.
pub const MAP: &str = "map.json";
/// The snapshot's open questions, beside it.
pub const TO_JUDGE: &str = "to-judge.json";
/// The map that the cycle's reviewers read, a copy.
const READ_MAP: &str = "map-read.json";
const RESULT: &str = "result.json";
/// The driver's part in the round.
const DRIVER: &str = "driver";
const GENERIC: &str = "epic-generic";
const JUDGE: &str = "epic-judge";
const PEER: &str = "epic-peer";
const WHOLE: &str = "whole";
/// The questions to the driver, besides those of the panel and the positions.
const ASKED_MAP: &str = "map";
const ASKED_CHOICE: &str = "choice";
const ASKED_WORDS: &str = "words";
const POSITIONS: &str = "positions-";
const PANEL: &str = "panel-";

/// One round, and what it is of.
pub struct Review<'a> {
    /// The folder of the epic's review, with one for each cycle's snapshot.
    pub folder: &'a Path,
    pub snapshot: &'a Snapshot,
    pub id: &'a Digest,
    pub round: u8,
    /// Its unit is the snapshot's cycle.
    pub keeper: &'a Keeper<'a>,
    pub panel: &'a Panel,
    /// Each project's change of name, old and new, in their order: an earlier
    /// cycle may have been written under an older name.
    pub moves: &'a [(String, String)],
}

/// How reviewers are called.
pub struct Calls<'a> {
    /// What a reviewer runs on, or why it can't be called.
    pub runs_on: &'a (dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
    /// As in [`Work::holds`](super::driving::Work::holds).
    pub holds: &'a (dyn Fn(&str) -> Result<bool, String> + Sync),
    pub ledger: Ledger<'a>,
    /// The launches to count as failed attempts, whose end nobody knows. Each is
    /// one that [`Held::Uncertain`] named.
    pub lost: &'a [Launched],
    pub begin: &'a Begin<'a>,
    pub launch: &'a Launcher<'a>,
}

/// Has the whole epic searched once (#9564). Asked again with the same round, it
/// goes on, and repeats no answered call.
pub type Discover<'a> = dyn Fn(&Discovering<'_>) -> Result<Discovered, String> + 'a;

/// What the panel of a round is given.
pub struct Discovering<'a> {
    pub place: &'a Place,
    /// The round's folder, for the panel's own records.
    pub dir: &'a Path,
    /// The folder of the frozen trees.
    pub trees: &'a Path,
    pub snapshot: &'a Snapshot,
    pub id: &'a Digest,
    /// Checked, and without a blocked obligation.
    pub map: &'a Map,
    /// What the files of the material are, for a reviewer's brief.
    pub scope: &'a str,
    /// What every reviewer reads: see [`material`].
    pub material: &'a [(String, String)],
    /// The sorted claims of the review's earlier rounds, of every cycle.
    pub earlier: &'a [Inventory],
    pub keeper: &'a Keeper<'a>,
    pub panel: &'a Panel,
    pub calls: &'a Calls<'a>,
    pub ask: &'a Ask<'a>,
}

/// Ask the driver the question of this name and text. `None` until it answers,
/// and then the panel gives [`Discovered::Asked`]. Any text that isn't blank is
/// an answer: a new question has a new name.
pub type Ask<'a> = dyn Fn(&str, &str) -> Result<Option<String>, String> + Sync + 'a;

/// How the searches of a round ended.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Discovered {
    /// Undecided, over all areas, with what came of each assigned obligation.
    Searched(Box<Inventory>),
    /// A question of the panel is open.
    Asked,
    Held(Held),
}

/// Why a round can't go on for now. It spends no attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Held {
    /// What nobody examined, after the attempts that are allowed.
    Incomplete(Vec<Gap>),
    /// Without an independent reviewer there is no review (contract 13).
    NoReviewer(Vec<Missed>),
    /// This role and its stand-in took no position, and why.
    NoNegotiator(Party, String),
    SignedOut(Party),
    Stopped,
    NotLaunched(String),
    /// These launches may have run and been paid for, and left no reply.
    Uncertain(Vec<Launched>),
    /// The caller lets no call begin, and why.
    Refused(String),
}

/// A judgment that the driver owes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Question {
    /// What its answer goes by: see [`Review::answer`].
    pub name: String,
    /// The file to read.
    pub file: PathBuf,
}

/// Where a round stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Stand {
    /// It goes on once the driver has answered.
    Asked(Vec<Question>),
    Held(Held),
    Done(Box<GrandResult>),
}

impl Review<'_> {
    /// Take the round as far as it goes now. `tell` hears of each question to the
    /// driver before the calls that run beside it, so that nobody waits for the
    /// other.
    ///
    /// # Errors
    /// A snapshot that is not whole, records that don't belong together, and what
    /// the calls refuse.
    pub fn go_on(
        &self,
        calls: &Calls<'_>,
        discover: &Discover<'_>,
        tell: &dyn Fn(&[Question]) -> Result<(), String>,
    ) -> Result<Stand, String> {
        self.check()?;
        let Some(map) = self.map()? else {
            let file = self.cycle().join(TO_JUDGE);
            if !file.is_file() {
                return Err(format!("{} is not there", file.display()));
            }
            return Ok(Stand::Asked(vec![Question {
                name: ASKED_MAP.to_owned(),
                file,
            }]));
        };
        self.hold_map(&map)?;
        let earlier = self.earlier()?;
        let material = material(self.snapshot, &map)?;
        let inventories: Vec<Inventory> = (earlier.iter())
            .map(|it| renamed(&it.claims, it.moves))
            .collect::<Result<_, _>>()?;
        let found = match self.found(&map, (&inventories, &material), calls, discover)? {
            Ok(found) => found,
            Err(stand) => return Ok(stand),
        };
        let sorted = match self.sorted((&map, &found), material.clone(), calls)? {
            Ok(sorted) => sorted,
            Err(stand) => return Ok(stand),
        };
        self.begin_discussion(&sorted, &earlier)?;
        let findings = match self.settled(&sorted, &material, calls, tell)? {
            Ok(findings) => findings,
            Err(stand) => return Ok(stand),
        };
        let result = self.computed(&map, &sorted, &findings)?;
        self.held_to(&result)?;
        save(&self.dir(), RESULT, &result)?;
        Ok(Stand::Done(Box::new(result)))
    }

    /// Take the driver's `answer` to the question `name`. The same answer again
    /// changes nothing.
    ///
    /// # Errors
    /// Its fault, in words for the driver: a question that isn't open, an answer
    /// that can't be read, or another one than was taken.
    pub fn answer(&self, name: &str, answer: &str) -> Result<(), String> {
        self.check()?;
        if name == ASKED_MAP {
            return self.take_map(answer);
        }
        if let Some(own) = name.strip_prefix(PANEL) {
            return self.take_panel(own, answer);
        }
        let sorted = self.on_record(&self.place())?;
        let sorted = sorted.ok_or_else(|| format!("`{name}` is not asked"))?;
        let dir = self.keeper.discussion(self.round);
        let held = Discussed::again(&dir, &sorted)?;
        match name {
            ASKED_CHOICE => held.lead_chooses(answer).map(drop),
            ASKED_WORDS => held.lead_words(answer).map(drop),
            _ => {
                let exchange = name.strip_prefix(POSITIONS).and_then(|it| it.parse().ok());
                let exchange = exchange.ok_or_else(|| format!("`{name}` is not asked"))?;
                held.lead_answers(exchange, answer)
            }
        }
    }

    /// The result of the round, `None` when it isn't done. It is computed again
    /// from the records, so that nobody can write another one.
    ///
    /// # Errors
    /// One that the records don't give.
    pub fn result(&self) -> Result<Option<GrandResult>, String> {
        self.check()?;
        let Some(before) = load::<GrandResult>(&self.dir(), RESULT, &self.place())? else {
            return Ok(None);
        };
        let map = self.map()?.ok_or("the round's map is gone")?;
        let sorted = (self.on_record(&self.place())?).ok_or("the round's claims are gone")?;
        let dir = self.keeper.discussion(self.round);
        let Told::Findings(findings) = Discussed::again(&dir, &sorted)?.told()? else {
            return Err("the round's findings aren't worded".to_owned());
        };
        self.held_to(&self.computed(&map, &sorted, &findings)?)?;
        Ok(Some(before))
    }

    /// Each project's findings of this settled round and of all before it, whole,
    /// by the names that the projects have now. They may be private: only
    /// [`Findings::public`] is for a forge.
    ///
    /// # Errors
    /// A round that isn't settled and worded, and records that don't belong
    /// together.
    pub fn findings(&self) -> Result<Vec<Findings>, String> {
        self.check()?;
        let claims = self.on_record(&self.place())?;
        let mut rounds = self.earlier()?;
        rounds.push(Before {
            dir: self.keeper.discussion(self.round),
            claims: claims.ok_or("the round's claims are gone")?,
            moves: &[],
        });
        let mut all = Vec::new();
        for Before { dir, claims, moves } in &rounds {
            let Told::Findings(findings) = Discussed::again(dir, claims)?.told()? else {
                return Err(format!("the findings of {} aren't worded", claims.place));
            };
            for one in &findings {
                all.push(renamed(one, moves)?);
            }
        }
        Ok(all)
    }

    fn check(&self) -> Result<(), String> {
        let place = &self.snapshot.place;
        if self.keeper.subject != place.subject || *self.keeper.unit != place.unit {
            return Err(format!("the evidence is not kept for {place}"));
        }
        if let Some(missing) = self.snapshot.missing.first() {
            return Err(format!(
                "the snapshot is not whole: {} was not read",
                missing.what
            ));
        }
        self.place().check()
    }

    fn place(&self) -> Place {
        Place {
            round: self.round,
            ..self.snapshot.place.clone()
        }
    }

    fn cycle(&self) -> PathBuf {
        self.folder.join(format!("cycle-{}", self.snapshot.cycle()))
    }

    fn dir(&self) -> PathBuf {
        self.dir_of(&self.place())
    }

    fn dir_of(&self, place: &Place) -> PathBuf {
        let cycle = match place.unit {
            Unit::Epic { cycle } => cycle,
            _ => 0,
        };
        let round = round_dir(place.round);
        self.folder.join(format!("cycle-{cycle}")).join(round)
    }

    fn computed(
        &self,
        map: &Map,
        sorted: &Inventory,
        findings: &[Findings],
    ) -> Result<GrandResult, String> {
        let dir = self.keeper.discussion(self.round);
        let settlement = Discussed::again(&dir, sorted)?.is_settled()?;
        GrandResult::of(map, (sorted, &settlement), findings, &self.generic()?)
    }

    /// Refuse a kept result that is not `result`.
    fn held_to(&self, result: &GrandResult) -> Result<(), String> {
        match load::<GrandResult>(&self.dir(), RESULT, &result.place)? {
            Some(before) if before != *result => Err(format!(
                "{} is not what the round's records give",
                self.dir().join(RESULT).display()
            )),
            _ => Ok(()),
        }
    }

    /// The generic reviewer and its stand-in.
    fn generic(&self) -> Result<Vec<Party>, String> {
        let generic = Party::new(GENERIC)?;
        let substitute = self.panel.substitute(&generic);
        let substitute = substitute.map(|it| Party::new(it.role.id)).transpose()?;
        Ok(std::iter::once(generic).chain(substitute).collect())
    }

    /// The cycle's map, which the driver judged.
    fn map(&self) -> Result<Option<Map>, String> {
        let map = load::<Map>(&self.cycle(), MAP, &self.snapshot.place)?;
        if let Some(map) = &map {
            map.check(self.snapshot, self.id)?;
            nothing_blocked(map)?;
            as_read(&self.cycle(), map)?;
        }
        Ok(map)
    }

    /// Keep the map that the cycle's reviewers read from now on: their answers are
    /// about no other.
    fn hold_map(&self, map: &Map) -> Result<(), String> {
        if self.cycle().join(READ_MAP).exists() {
            return Ok(());
        }
        save(&self.cycle(), READ_MAP, map)
    }

    fn take_map(&self, answer: &str) -> Result<(), String> {
        let trees = self.cycle().join("trees");
        let map = judged_map(answer, self.snapshot, self.id, &trees)?;
        nothing_blocked(&map)?;
        as_read(&self.cycle(), &map)?;
        match self.map()? {
            Some(before) if before == map => Ok(()),
            Some(_) => Err("the map is judged otherwise already".to_owned()),
            None => save(&self.cycle(), MAP, &map),
        }
    }

    /// Keep the driver's `answer` to the panel's question `name`.
    fn take_panel(&self, name: &str, answer: &str) -> Result<(), String> {
        let dir = self.dir().join(DRIVER);
        // It names a file, so it is one that was asked by.
        if Assignment::new(name).is_err() || text(&dir.join(question_file(name)))?.is_none() {
            return Err(format!("`{PANEL}{name}` is not asked"));
        }
        if answer.trim().is_empty() {
            return Err("the answer is blank".to_owned());
        }
        match text(&dir.join(answer_file(name)))? {
            Some(before) if before == answer => Ok(()),
            Some(_) => Err(format!("`{PANEL}{name}` is answered otherwise already")),
            None => keep(&dir, &answer_file(name), answer.as_bytes()),
        }
    }

    /// The answer to the panel's question `name`, or the question, kept.
    fn ask_panel(&self, name: &str, asked: &str) -> Result<Result<String, Question>, String> {
        Assignment::new(name)?;
        let dir = self.dir().join(DRIVER);
        let file = dir.join(question_file(name));
        match text(&file)? {
            None => {
                make(&dir)?;
                keep(&dir, &question_file(name), asked.as_bytes())?;
            }
            Some(before) if before == asked => {}
            Some(_) => return Err(format!("{}: something else was asked", file.display())),
        }
        let name = format!("{PANEL}{name}");
        Ok((text(&dir.join(answer_file(&name[PANEL.len()..])))?).ok_or(Question { name, file }))
    }

    /// The claims of `place` as far as they are decided for good.
    fn on_record(&self, place: &Place) -> Result<Option<Inventory>, String> {
        let dir = self.dir_of(place);
        if let Some(sorted) = load::<Inventory>(&dir, SORTED, place)? {
            return Ok(Some(sorted));
        }
        // Nobody sorts a round without a claim.
        let claims = load::<Inventory>(&dir, CLAIMS, place)?;
        Ok(claims.filter(|it| it.sorting != Sorting::Pending))
    }

    /// The changes of name that lie between `then`, a place as it was written, and
    /// `now`. The latest that do are the names of today.
    fn moved(&self, then: &Place, now: &Place) -> Result<&[(String, String)], String> {
        for count in (0..=self.moves.len()).rev() {
            let moves = &self.moves[..count];
            if renamed(then, moves)? == *now {
                return Ok(moves);
            }
        }
        Err(format!("a record is of {then}, not of {now}"))
    }

    /// The review's earlier rounds.
    fn earlier(&self) -> Result<Vec<Before<'_>>, String> {
        let mut all = Vec::new();
        for cycle in 1..=self.snapshot.cycle() {
            for round in 1..=LIMIT {
                let place = Place {
                    unit: Unit::Epic { cycle },
                    round,
                    ..self.snapshot.place.clone()
                };
                let own = cycle == self.snapshot.cycle();
                if own && round >= self.round {
                    break;
                }
                let done = written::<GrandResult>(&self.dir_of(&place).join(RESULT))?;
                let Some(done) = done else {
                    // An earlier cycle can have ended with an open round.
                    if own {
                        return Err(format!("{place} is not done"));
                    }
                    break;
                };
                let moves = self.moved(&done.place, &place)?;
                let claims = self.on_record(&done.place)?;
                let claims = claims.ok_or_else(|| format!("the claims of {place} are gone"))?;
                let keeper = Keeper {
                    root: self.keeper.root,
                    subject: self.keeper.subject,
                    unit: &place.unit,
                };
                all.push(Before {
                    dir: keeper.discussion(round),
                    claims,
                    moves,
                });
            }
        }
        Ok(all)
    }

    /// The round's claims, undecided.
    fn found(
        &self,
        map: &Map,
        (earlier, material): (&[Inventory], &[(String, String)]),
        calls: &Calls<'_>,
        discover: &Discover<'_>,
    ) -> Result<Result<Inventory, Stand>, String> {
        let (dir, place) = (self.dir(), self.place());
        make(&dir)?;
        if let Some(claims) = load::<Inventory>(&dir, CLAIMS, &place)? {
            return Ok(Ok(claims));
        }
        let open = Mutex::new(Vec::new());
        let ask = |name: &str, asked: &str| {
            let answer = self.ask_panel(name, asked)?;
            Ok(answer
                .map_err(|question| {
                    let mut open = open
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !open.contains(&question) {
                        open.push(question);
                    }
                })
                .ok())
        };
        let discovered = discover(&Discovering {
            place: &place,
            dir: &dir,
            trees: &self.cycle().join("trees"),
            snapshot: self.snapshot,
            id: self.id,
            map,
            scope: SCOPE,
            material,
            earlier,
            keeper: self.keeper,
            panel: self.panel,
            calls,
            ask: &ask,
        })?;
        let open = open
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let inventory = match discovered {
            Discovered::Searched(inventory) => *inventory,
            Discovered::Asked if open.is_empty() => {
                return Err("the panel waits for an answer and asks nothing".to_owned());
            }
            Discovered::Asked => return Ok(Err(Stand::Asked(open))),
            Discovered::Held(held) => return Ok(Err(Stand::Held(held))),
        };
        let read: Vec<Revision> = self
            .snapshot
            .revisions
            .iter()
            .map(Pinned::revision)
            .collect();
        if inventory.place != place || inventory.revisions != read {
            return Err(format!("the panel's claims are not of {place}'s snapshot"));
        }
        let generic = self.generic()?;
        let whole = Assignment::new(WHOLE)?;
        let gaps: Vec<Gap> = unexamined(map, &inventory, &generic)
            .into_iter()
            .map(|what| Gap {
                reviewer: generic[0].clone(),
                assignment: whole.clone(),
                what: Some(what),
                why: "neither it nor its stand-in examined it".to_owned(),
            })
            .collect();
        Ok(if gaps.is_empty() {
            Ok(with_gaps(map, inventory, earlier)?)
        } else {
            Err(Stand::Held(Held::Incomplete(gaps)))
        })
    }

    /// The same claims, decided by the judge.
    fn sorted(
        &self,
        (map, found): (&Map, &Inventory),
        material: Vec<(String, String)>,
        calls: &Calls<'_>,
    ) -> Result<Result<Inventory, Stand>, String> {
        let dir = self.dir();
        let judge = Party::new(JUDGE)?;
        let conversation = |assignment: &Assignment| self.keeper.conversation(&judge, assignment);
        let spec = spec(self.snapshot);
        let spec: Vec<&str> = spec.iter().map(String::as_str).collect();
        let trees = self.trees()?;
        let (material, known_as) = judges(self.snapshot, map, material)?;
        let asked = sorting::Asked {
            dir: &dir,
            conversation: &conversation,
            inventory: found,
            panel: self.panel,
            runs_on: calls.runs_on,
            holds: calls.holds,
            ledger: calls.ledger,
            material: &Material {
                scope: JUDGES_SCOPE,
                files: &material,
                spec: &spec,
                known_as: &known_as,
            },
            lines: &|name| lines(&trees, name),
            limit: PART_TOKENS,
            lost: calls.lost,
            begin: Some(calls.begin),
            restored: None,
        };
        Ok(match sorting::sort(&asked, calls.launch)? {
            Sorted::Done(sorted) => Ok(*sorted),
            Sorted::Stopped => Err(Stand::Held(Held::Stopped)),
            Sorted::SignedOut(party) => Err(Stand::Held(Held::SignedOut(party))),
            Sorted::NotLaunched(why) => Err(Stand::Held(Held::NotLaunched(why))),
            Sorted::Refused(why) => Err(Stand::Held(Held::Refused(why))),
            Sorted::Uncertain(open) => Err(Stand::Held(Held::Uncertain(open))),
        })
    }

    /// The files of each frozen tree at the commits that are read, by its name.
    fn trees(&self) -> Result<Vec<(String, Trees)>, String> {
        let trees = self.cycle().join("trees");
        (self.snapshot.revisions.iter())
            .map(|it| {
                let own = Trees::new(&[(&trees.join(it.tree()), &it.revision())])?;
                Ok((it.tree(), own))
            })
            .collect()
    }

    /// Begin the discussion of the driver, the generic reviewer and its peer.
    fn begin_discussion(&self, sorted: &Inventory, earlier: &[Before<'_>]) -> Result<(), String> {
        let seats = [GENERIC, PEER].map(|role| {
            let role = Party::new(role)?;
            let stand_in = self.panel.substitute(&role);
            Ok(Seat {
                stand_in: stand_in.map(|it| Party::new(it.role.id)).transpose()?,
                role,
            })
        });
        let seats = seats.into_iter().collect::<Result<Vec<_>, String>>()?;
        let claims = RecordRef::of(sorted, &write(sorted)?);
        let discussion = Discussion::new(claims, Party::new(DRIVER)?, seats)?;
        let discussion = discussion.knowing(known(earlier)?)?;
        let dir = self.keeper.discussion(self.round);
        make(&dir)?;
        Discussed::open(&dir, discussion, sorted).map(drop)
    }

    /// Each project's findings of the settled round.
    fn settled(
        &self,
        sorted: &Inventory,
        material: &[(String, String)],
        calls: &Calls<'_>,
        tell: &dyn Fn(&[Question]) -> Result<(), String>,
    ) -> Result<Result<Vec<Findings>, Stand>, String> {
        let dir = self.keeper.discussion(self.round);
        let held = Discussed::again(&dir, sorted)?;
        let asked = |name: &str, file| {
            let name = name.to_owned();
            Ok(Err(Stand::Asked(vec![Question { name, file }])))
        };
        loop {
            let (exchange, lead, others) = match held.next()? {
                Step::Ask {
                    exchange,
                    lead,
                    others,
                } => (exchange, lead, others),
                Step::Choose(file) => return asked(ASKED_CHOICE, file),
                Step::Settled(_) => break,
            };
            let question = lead.map(|file| Question {
                name: format!("{POSITIONS}{exchange}"),
                file,
            });
            if others.is_empty() {
                return Ok(Err(Stand::Asked(question.into_iter().collect())));
            }
            tell(question.as_slice())?;
            if let Some(why) = self.negotiated(&held, (exchange, &others), material, calls)? {
                return Ok(Err(Stand::Held(why)));
            }
        }
        match held.told()? {
            Told::Word(file) => asked(ASKED_WORDS, file),
            Told::Findings(all) => Ok(Ok(all)),
        }
    }

    /// Have the roles `others` answer in `exchange`, all at the same time.
    fn negotiated(
        &self,
        held: &Discussed<'_>,
        (exchange, others): (u8, &[Party]),
        material: &[(String, String)],
        calls: &Calls<'_>,
    ) -> Result<Option<Held>, String> {
        let place = self.place();
        let whole = Assignment::new(WHOLE)?;
        let duty = if exchange == 1 {
            Duty::Position
        } else {
            Duty::Discuss
        };
        let mut batch = Vec::new();
        for role in others {
            let conversation = self.keeper.conversation(role, &whole);
            batch.extend(held.owed(role, &conversation, &whole)?);
        }
        if !batch.is_empty()
            && let Some(why) = (calls.begin)(&batch)?
        {
            return Ok(Some(Held::Refused(why)));
        }
        let ends = at_once(others, |role| {
            let own = (calls.runs_on)(self.panel.reviewer(role)?);
            let stand_in = self.panel.substitute(role).map(calls.runs_on);
            let of = |it: &&Launched| {
                it.call.place == place
                    && it.call.duty == duty
                    && (it.call.reviewer == *role || it.call.stands_for.as_ref() == Some(role))
            };
            let with = Negotiator {
                role,
                conversation: &self.keeper.conversation(role, &whole),
                assignment: &whole,
                runs_on: own.as_ref(),
                stand_in: stand_in.as_ref().map(Result::as_ref),
                holds: &|session| (calls.holds)(session),
                ledger: calls.ledger,
                review: material,
                // The last one counted is the one that is open.
                lost: calls.lost.iter().rev().find(of),
                begin: Some(calls.begin),
            };
            make(with.conversation)?;
            held.negotiate(&with, &mut |call, launch, stage| {
                (calls.launch)(call, launch, stage)
            })
        });
        let mut uncertain = Vec::new();
        let mut other = None;
        for (role, end) in others.iter().zip(ends) {
            let end = match end? {
                Negotiated::Answered => continue,
                Negotiated::Uncertain(open) => {
                    uncertain.push(*open);
                    continue;
                }
                Negotiated::Nobody(why) => Held::NoNegotiator(role.clone(), why),
                Negotiated::Stopped => Held::Stopped,
                Negotiated::SignedOut(party) => Held::SignedOut(party),
                Negotiated::NotLaunched(why) => Held::NotLaunched(why),
                Negotiated::Refused(why) => Held::Refused(why),
            };
            other = other.or(Some(end));
        }
        Ok(if uncertain.is_empty() {
            other
        } else {
            Some(Held::Uncertain(uncertain))
        })
    }
}

/// The map of `snapshot`, whose id is `id` and whose frozen trees are in `trees`,
/// as `text` judges it.
///
/// # Errors
/// A judgment that leaves something out, names something twice, or names what
/// isn't there.
pub fn judged_map(
    text: &str,
    snapshot: &Snapshot,
    id: &Digest,
    trees: &Path,
) -> Result<Map, String> {
    OrderedJson::parse_unique(text).map_err(|error| error.to_string())?;
    let judged: Judged = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let map = Map::of(snapshot, id, judged)?;
    map.check_paths(snapshot, |path| {
        fs::symlink_metadata(trees.join(path.as_str())).is_ok()
    })?;
    Ok(map)
}

/// Refuse `map` as that of the cycle in `dir` when the cycle's reviewers read
/// another one, or when a round began and what they read is gone: their answers
/// are about that.
///
/// # Errors
/// That refusal, and a copy that can't be read.
pub fn as_read(dir: &Path, map: &Map) -> Result<(), String> {
    match written::<Map>(&dir.join(READ_MAP))? {
        Some(read) if read != *map => {
            let [now, read] = [MAP, READ_MAP].map(|it| dir.join(it));
            Err(format!(
                "{} is not the map that the cycle's reviewers read: that is {}, and only it counts",
                now.display(),
                read.display()
            ))
        }
        None if dir.join(round_dir(1)).exists() => Err(format!(
            "{} is gone, and nothing else says which map the cycle's reviewers read",
            dir.join(READ_MAP).display()
        )),
        _ => Ok(()),
    }
}

fn round_dir(round: u8) -> String {
    format!("round-{round}")
}

/// The most lines of the file `name`. Below a tree's name it is a file of that
/// tree alone, and otherwise of any.
fn lines(trees: &[(String, Trees)], name: &str) -> Result<usize, String> {
    for (tree, files) in trees {
        let own = name.split_once(tree.as_str());
        let own = own.filter(|(before, _)| before.is_empty() || before.ends_with('/'));
        if let Some(path) = own.and_then(|(_, rest)| rest.strip_prefix('/')) {
            return files.exactly(path);
        }
    }
    if name.split('/').any(|it| project_in(it).is_some()) {
        // It names a tree that was not frozen.
        return Ok(0);
    }
    let mut all = trees.iter().map(|(_, files)| files.lines(name));
    all.try_fold(0, |most, one| Ok(most.max(one?)))
}

/// Refuse a map that says of an obligation that it could not be examined.
fn nothing_blocked(map: &Map) -> Result<(), String> {
    if map.ledger.summary().is_complete() {
        return Ok(());
    }
    let blocked = (map.ledger.obligations.iter())
        .filter(|it| it.status == Status::Blocked)
        .map(|it| it.id.as_str());
    Err(format!(
        "not examined: {}. Nothing is reviewed before each obligation is",
        blocked.collect::<Vec<_>>().join(", ")
    ))
}

/// [`SCOPE`] with what the handed-on items are.
macro_rules! scope {
    ($carried:literal) => {
        concat!(
            "The subject is a whole epic as it stands after all its children landed. \
`epic/sources/` has the texts that its requirements come from, frozen: the epic, its children and what \
they name. `epic/map.json` has the ledger of the obligations with their evidence, the interfaces, the \
carried items and the areas. ",
            $carried,
            " `epic/changes.md` names each PR with the tree and the commits of its change."
        )
    };
}

/// What the files of [`material`] are, for a reviewer's brief.
const SCOPE: &str = scope!(
    "`epic/carried.json` has what the children's reviews and the last cycle handed on, whole: last \
repairs that nobody checked, disagreements, serious defects that are open and gaps."
);

/// The same for the judge, who may know no earlier judgment.
const JUDGES_SCOPE: &str = scope!(
    "`epic/carried.md` has the facts and the evidence of what the children's reviews and the last \
cycle handed on. None of it is settled for you."
);

/// `material` for the judge: of what was handed on it has the facts alone, by
/// [`Handed::facts`]. An item's id tells how it was judged and by whom, so the
/// items have numbers here. The second part has these names, by the ids, for the
/// claims that cite them.
///
/// [`Handed::facts`]: larch_core::implement_epic::epic_snapshot::Handed::facts
fn judges(
    snapshot: &Snapshot,
    map: &Map,
    mut material: Vec<(String, String)>,
) -> Result<(Files, Files), String> {
    let mut handed = String::from("# Handed on\n");
    let mut names = BTreeMap::new();
    for (number, one) in (1..).zip(&snapshot.gathered.carried) {
        let name = format!("carried-{number}");
        let from = one.step.as_deref().unwrap_or("the last cycle");
        let _ = writeln!(handed, "\n## {name}, from {from}\n");
        for fact in one.what.facts() {
            let _ = writeln!(handed, "- {}", fact.replace('\n', "\n  "));
        }
        names.insert(one.id.clone(), ItemId::new(&name)?);
    }
    material.retain(|(name, _)| !matches!(&**name, CARRIED | MAP_READ));
    material.push(("epic/carried.md".to_owned(), handed));
    let own = map.clone().with_items(&names);
    material.push((MAP_READ.to_owned(), write(&own)?));
    // A requirement can have the name of an item, and keeps it.
    let is_other = |id: &ItemId| {
        let mut obligations = map.ledger.obligations.iter();
        obligations.any(|it| it.id == id.as_str())
    };
    let known_as = names.iter().filter(|(id, _)| !is_other(id));
    let known_as = known_as.map(|(id, name)| (id.to_string(), name.to_string()));
    Ok((material, known_as.collect()))
}

/// What every reviewer of the epic reads: paths beside its brief, and texts.
///
/// # Errors
/// A map that can't be written.
pub fn material(snapshot: &Snapshot, map: &Map) -> Result<Vec<(String, String)>, String> {
    let mut files: Vec<(String, String)> = (snapshot.gathered.sources.iter())
        .map(|it| {
            let text = format!("# {}: {}\n\n{}\n", it.reference, it.title, it.body);
            (source_file(it), text)
        })
        .collect();
    files.push((MAP_READ.to_owned(), write(map)?));
    let carried = serde_json::to_string_pretty(&snapshot.gathered.carried);
    let carried = carried.map_err(|error| error.to_string())?;
    files.push((CARRIED.to_owned(), format!("{carried}\n")));
    let mut changes = String::new();
    for one in &snapshot.gathered.changes {
        let commit = |it: &Option<Commit>| it.as_ref().map_or("?", Commit::as_str).to_owned();
        let (before, last) = (commit(&one.before), commit(&one.last));
        let _ = writeln!(
            changes,
            "- {} for {}: {} {before}..{last}, {}, {}",
            one.pr, one.child, one.tree, one.sure, one.standing
        );
    }
    files.push(("epic/changes.md".to_owned(), changes));
    Ok(files)
}

fn source_file(source: &Source) -> String {
    let name = source.reference.replace(['/', '#', '&', '!'], "~");
    format!("epic/sources/{name}.md")
}

/// The files of [`material`] whose sentences are requirements. An issue that is
/// only named demands nothing by itself.
fn spec(snapshot: &Snapshot) -> Vec<String> {
    let sources = snapshot.gathered.sources.iter();
    let demands = sources.filter(|it| it.role != Role::Reference);
    demands.map(source_file).collect()
}

fn question_file(name: &str) -> String {
    format!("ask-{name}.md")
}

fn answer_file(name: &str) -> String {
    format!("answer-{name}.md")
}

fn make(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))
}
