//! The call forms of the verbs (#9558): `forms` lists those of a role, and a
//! refused call is told every argument that it lacks or doesn't take at once,
//! with the whole form it should have had.
//!
//! The values of a refused call can be text of anybody, so none is repeated:
//! an argument goes by its name, and a form has placeholders.

use super::{ImplementEpicCommand, Outcome, handles};
use clap::{
    ArgAction, Args, Command, Subcommand as _, ValueEnum,
    error::{ContextKind, ContextValue, ErrorKind},
};
use larch_core::implement_epic::table::one_line;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
};

#[derive(Args)]
pub struct FormsArgs {
    /// Whose calls to list.
    role: Role,
}

/// Who makes a call under protocol 3.
#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
pub enum Role {
    /// The owner of a step.
    Owner,
    /// The session agent.
    Session,
    /// The agent of a skill step.
    Skill,
}

mod table;
pub(super) use table::FORMS;

/// What stands for `--handle <handle>` in a form, the longest first.
const BY_HANDLE: [&str; 3] = [
    "--run <run> --step <step>",
    "--run <run>",
    "--dir <step-dir>",
];

/// `form` as a caller with a handle writes it.
pub(super) fn with_handle(form: &str) -> String {
    let found = BY_HANDLE.iter().find(|long| form.contains(*long));
    found.map_or_else(
        || form.to_owned(),
        |long| form.replacen(long, "--handle <handle>", 1),
    )
}

/// The call forms of `role`, as its agent writes them.
pub(super) fn forms_for(role: Role) -> Vec<String> {
    let own = FORMS.iter().filter(|(roles, _)| roles.contains(&role));
    let shown = own.map(|(_, form)| {
        // The agent of a skill step is given no handle.
        if role == Role::Skill {
            (*form).to_owned()
        } else {
            with_handle(form)
        }
    });
    shown.collect()
}

/// `forms <role>`: the call forms of that role, one a line.
pub(super) fn forms(args: &FormsArgs) -> Outcome {
    Outcome::ok(forms_for(args.role))
}

/// One argument of a form.
#[derive(Clone, Debug)]
pub(super) struct Item {
    /// Its option, with the dashes; `None` for one that its place names.
    pub(super) flag: Option<String>,
    /// What it takes, `None` for an option without a value.
    pub(super) value: Option<String>,
    /// The brackets it stands in, by their number.
    pub(super) group: Option<usize>,
}

impl Item {
    fn name(&self) -> String {
        let value = || self.value.clone().unwrap_or_default();
        self.flag.clone().unwrap_or_else(value)
    }

    /// The plain words that it takes, none for a free value.
    fn choices(&self) -> Vec<&str> {
        self.value
            .as_deref()
            .filter(|value| !value.contains('<'))
            .map_or_else(Vec::new, |value| value.split('|').collect())
    }
}

/// The arguments of `form`, its verb's words left out.
pub(super) fn items(form: &str) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let (mut group, mut groups, mut open) = (None, 0, 0);
    let is_verb = |word: &&str| !word.starts_with(['-', '[', '<']) && !word.contains('|');
    for word in form.split(' ').skip_while(is_verb) {
        let opens = word.starts_with('[');
        if opens {
            groups += 1;
            open += 1;
            group = Some(groups);
        }
        let word = word.trim_start_matches('[').trim_end_matches("...");
        let bare = word.trim_end_matches(']');
        let waits = items.last_mut();
        let waits = waits.filter(|last| last.flag.is_some() && last.value.is_none() && !opens);
        if bare.starts_with("--") {
            items.push(Item {
                flag: Some(bare.to_owned()),
                value: None,
                group,
            });
        } else if let Some(option) = waits {
            option.value = Some(bare.to_owned());
        } else {
            items.push(Item {
                flag: None,
                value: Some(bare.to_owned()),
                group,
            });
        }
        open -= word.len() - bare.len();
        if open == 0 {
            group = None;
        }
    }
    items
}

/// What a call gave.
#[derive(Default)]
struct Given {
    flags: Vec<(String, Option<String>)>,
    places: Vec<String>,
    /// The options without the value they need.
    empty: Vec<String>,
    /// How many options its verb doesn't know.
    unknown: usize,
    twice: Vec<String>,
}

impl Given {
    fn read(words: &[String], command: &Command) -> Self {
        let mut given = Self::default();
        let mut words = words.iter().peekable();
        while let Some(word) = words.next() {
            if word == "--" {
                given.places.extend(words.cloned());
                break;
            }
            let (name, inline) = match word.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
                _ => (word.as_str(), None),
            };
            let long = name.strip_prefix("--");
            let short = name.strip_prefix('-').and_then(|name| name.parse().ok());
            let own = command.get_arguments().find(|argument| {
                long.is_some_and(|name| argument.get_long() == Some(name))
                    || short.is_some_and(|name: char| argument.get_short() == Some(name))
            });
            let Some(argument) = own else {
                if long.is_some() {
                    given.unknown += 1;
                } else {
                    given.places.push(word.clone());
                }
                continue;
            };
            let name = argument
                .get_long()
                .map_or_else(|| name.to_owned(), |long| format!("--{long}"));
            if given.has(&name) && !matches!(argument.get_action(), ArgAction::Append) {
                given.twice.push(name.clone());
            }
            let mut value = inline;
            if value.is_none() && argument.get_action().takes_values() {
                let most = argument
                    .get_num_args()
                    .map_or(1, |range| range.max_values());
                let dashed = argument.is_allow_hyphen_values_set();
                for _ in 0..most {
                    let next = words.next_if(|next| dashed || !next.starts_with("--"));
                    let Some(next) = next else { break };
                    value = Some(next.clone());
                }
                if value.is_none() {
                    given.empty.push(name.clone());
                }
            }
            given.flags.push((name, value));
        }
        given
    }

    fn has(&self, flag: &str) -> bool {
        self.flags.iter().any(|(name, _)| name == flag)
    }
}

/// How far a call is from a form.
struct Fit {
    form: &'static str,
    items: Vec<Item>,
    missing: Vec<String>,
    other: Vec<String>,
    /// The arguments that take one of some words, and got none of them.
    wrong: Vec<String>,
}

impl Fit {
    fn of(form: &'static str, given: &Given, all: &BTreeSet<String>) -> Self {
        let items = items(form);
        let (mut missing, mut other, mut wrong) = (Vec::new(), Vec::new(), Vec::new());
        let begun = |group: usize| {
            let mut own = items.iter().filter(|item| item.group == Some(group));
            own.any(|item| item.flag.as_ref().is_some_and(|flag| given.has(flag)))
        };
        let mut places = given.places.iter();
        for item in &items {
            let value = match &item.flag {
                Some(flag) => {
                    let found = given.flags.iter().find(|(name, _)| name == flag);
                    found.map(|(_, value)| value.as_deref())
                }
                None => places.next().map(|value| Some(value.as_str())),
            };
            let choices = item.choices();
            match value {
                None if item.group.is_none_or(begun) => missing.push(item.name()),
                Some(Some(value)) if !choices.is_empty() && !choices.contains(&value) => {
                    wrong.push(item.name());
                }
                _ => {}
            }
        }
        for (name, _) in &given.flags {
            let own = items.iter().any(|item| item.flag.as_ref() == Some(name));
            if !own && all.contains(name) && !other.contains(name) {
                other.push(name.clone());
            }
        }
        Self {
            form,
            items,
            missing,
            other,
            wrong,
        }
    }

    /// An argument too many was typed on purpose, so it tells more of what was
    /// meant than one that is missing.
    fn cost(&self) -> usize {
        self.missing.len() + 2 * self.other.len()
    }
}

/// What is wrong with a call, by the names of its arguments.
#[derive(Default)]
struct Faults {
    missing: Vec<String>,
    other: Vec<String>,
    wrong: Vec<String>,
    empty: Vec<String>,
    twice: Vec<String>,
    unknown: usize,
    forms: Vec<String>,
}

impl Faults {
    fn any(&self) -> bool {
        !self.said().is_empty()
    }

    fn said(&self) -> String {
        let named = [
            ("missing", &self.missing),
            ("not in this call", &self.other),
            ("without a value", &self.empty),
            ("given twice", &self.twice),
            ("with a value it doesn't take", &self.wrong),
        ];
        let mut said: Vec<String> = named
            .into_iter()
            .filter(|(_, names)| !names.is_empty())
            .map(|(what, names)| format!("{what}: {}", names.join(", ")))
            .collect();
        if self.unknown > 0 {
            said.push(format!("arguments it doesn't have: {}", self.unknown));
        }
        said.join("; ")
    }

    fn lines(&self, verb: &str, by_handle: bool) -> Vec<String> {
        let forms = self.forms.iter().map(|form| {
            let form = if by_handle {
                with_handle(form)
            } else {
                form.clone()
            };
            format!("form: implement-epic {form}")
        });
        std::iter::once(format!("refused {verb}: {}", self.said()))
            .chain(forms)
            .collect()
    }
}

/// The verb that `words` begin with, its command and its arguments.
fn verb_of(words: &[String]) -> (String, Command, &[String]) {
    let mut command = ImplementEpicCommand::augment_subcommands(Command::new("implement-epic"));
    let mut at = 0;
    while let Some(next) = words
        .get(at)
        .and_then(|word| command.find_subcommand(word))
        .cloned()
    {
        command = next;
        at += 1;
    }
    (words[..at].join(" "), command, &words[at..])
}

/// The forms of `verb`, or of the verbs below it.
fn forms_of(verb: &str) -> Vec<&'static str> {
    let of = |form: &&str| {
        form.strip_prefix(verb)
            .is_some_and(|it| it.starts_with(' '))
    };
    FORMS.iter().map(|(_, form)| *form).filter(of).collect()
}

/// The form of a verb that [`FORMS`] lacks, as its parser tells it.
fn made_form(verb: &str, command: &Command) -> String {
    let mut form = verb.to_owned();
    for argument in command.get_arguments().filter(|it| !it.is_hide_set()) {
        let id = argument.get_id().as_str().replace('_', "-");
        let text = match argument.get_long() {
            None => format!("<{id}>"),
            Some(long) if argument.get_action().takes_values() => format!("--{long} <{id}>"),
            Some(long) => format!("--{long}"),
        };
        form.push(' ');
        form.push_str(&if argument.is_required_set() {
            text
        } else {
            format!("[{text}]")
        });
    }
    form
}

/// The argument whose choice tells the forms of `fits` apart, when `given` lacks
/// it.
fn undecided(fits: &[Fit], given: &Given) -> Option<String> {
    let mut choices: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for item in fits.iter().flat_map(|fit| &fit.items) {
        if let (Some(flag), Some(value)) = (&item.flag, &item.value)
            && item.group.is_none()
            && !item.choices().is_empty()
        {
            choices.entry(flag).or_default().insert(value);
        }
    }
    let open = choices
        .into_iter()
        .find(|(flag, values)| values.len() > 1 && !given.has(flag));
    open.map(|(flag, _)| flag.to_owned())
}

/// What is wrong with the call `words` of `verb`, as its forms tell it: no form
/// for a verb that has none.
fn judged(verb: &str, words: &[String], command: &Command) -> Faults {
    let forms = forms_of(verb);
    let given = Given::read(words, command);
    let all: BTreeSet<String> = forms
        .iter()
        .flat_map(|form| items(form))
        .filter_map(|item| item.flag)
        .collect();
    let mut fits: Vec<Fit> = forms
        .iter()
        .map(|form| Fit::of(form, &given, &all))
        .collect();
    let mut faults = Faults {
        empty: given.empty.clone(),
        twice: given.twice.clone(),
        unknown: given.unknown,
        ..Faults::default()
    };
    let whole = |fits: &[Fit]| fits.iter().map(|fit| fit.form.to_owned()).collect();
    // The words that a call chose pick its forms.
    if fits.iter().any(|fit| fit.wrong.is_empty()) {
        fits.retain(|fit| fit.wrong.is_empty());
    } else if let Some(fit) = fits.first() {
        faults.wrong.clone_from(&fit.wrong);
        faults.forms = whole(&fits);
        return faults;
    }
    if let Some(name) = undecided(&fits, &given) {
        faults.missing = vec![name];
        faults.forms = whole(&fits);
        return faults;
    }
    if let Some(best) = fits.into_iter().min_by_key(Fit::cost) {
        let places = best.items.iter().filter(|item| item.flag.is_none()).count();
        if !best.form.ends_with("...") {
            faults.unknown += given.places.len().saturating_sub(places);
        }
        faults.missing = best.missing;
        faults.other = best.other;
        faults.forms = vec![best.form.to_owned()];
    }
    faults
}

/// The names of the arguments that clap's `error` is about, without a value.
fn named(error: &clap::Error, kind: ContextKind) -> Vec<String> {
    let names = match error.get(kind) {
        Some(ContextValue::String(name)) => vec![name.clone()],
        Some(ContextValue::Strings(names)) => names.clone(),
        _ => Vec::new(),
    };
    // clap writes `--head <HEAD>`, and `<STEP>` for one that its place names.
    let first = |name: &String| name.split([' ', '=']).next().map(str::to_owned);
    names.iter().filter_map(first).collect()
}

thread_local! {
    /// The words of the call under way, from its verb on.
    static CALL: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Keep the words of a call.
pub(super) fn keep(words: &[OsString]) {
    let words = words.iter();
    CALL.set(
        words
            .map(|word| word.to_string_lossy().into_owned())
            .collect(),
    );
}

/// The lines that refuse the call that clap's `error` is about; `None` where a
/// help text answers it.
pub fn refusal(error: &clap::Error) -> Option<Vec<String>> {
    let kind = error.kind();
    if !error.use_stderr() || kind == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
        return None;
    }
    let words = CALL.with_borrow(Clone::clone);
    let (verb, command, rest) = verb_of(&words);
    if verb.is_empty() {
        let why = "refused: no such verb; `implement-epic forms owner|session|skill` lists the calls of a role";
        return Some(vec![why.to_owned()]);
    }
    let mut faults = judged(&verb, rest, &command);
    if matches!(kind, ErrorKind::InvalidValue | ErrorKind::ValueValidation) {
        for name in named(error, ContextKind::InvalidArg) {
            if !faults.empty.contains(&name) && !faults.wrong.contains(&name) {
                faults.wrong.push(name);
            }
        }
    }
    if !faults.any() {
        match kind {
            ErrorKind::MissingRequiredArgument => {
                faults.missing = named(error, ContextKind::InvalidArg);
            }
            ErrorKind::ArgumentConflict => {
                faults.other = named(error, ContextKind::InvalidArg);
                faults.other.extend(named(error, ContextKind::PriorArg));
            }
            _ => faults.unknown = 1,
        }
    }
    if faults.forms.is_empty() {
        faults.forms = vec![made_form(&verb, &command)];
    }
    Some(faults.lines(&verb, handles::is_given()))
}

/// Beside the refusal of a verb itself, or of the call's handle: what the call
/// lacks or has too much by the verb's own forms.
pub fn beside() -> Vec<String> {
    let mut words = CALL.with_borrow(Clone::clone);
    // A handle that was refused stands in the call still.
    let raw = words.iter().position(|word| {
        word.strip_prefix(handles::FLAG)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    });
    if let Some(at) = raw {
        let width = if words[at] == handles::FLAG { 2 } else { 1 };
        words.drain(at..(at + width).min(words.len()));
    }
    let (verb, command, rest) = verb_of(&words);
    let mut faults = judged(&verb, rest, &command);
    if raw.is_some() {
        let stood = |name: &str| ["--run", "--step", "--dir"].contains(&name);
        faults.missing.retain(|name| !stood(name));
    }
    if faults.forms.is_empty() || !faults.any() {
        return Vec::new();
    }
    faults.lines(&verb, raw.is_some() || handles::is_given())
}

/// `why`, a verb's refusal, with a placeholder for each value of the call that
/// is more than one word: such a one is text of somebody. A name or a path stays,
/// since the refusal is about it.
pub(super) fn hide_values(why: &str) -> String {
    let words = CALL.with_borrow(Clone::clone);
    let mut why = why.to_owned();
    let mut option = "text";
    for word in &words {
        let (name, value) = match word.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, value),
            _ => (option, word.as_str()),
        };
        if value.trim().contains(char::is_whitespace) {
            let name = format!("<{}>", name.trim_start_matches('-'));
            let escaped = value.escape_debug().to_string();
            for text in [value, value.trim(), &escaped, &one_line(value)] {
                why = why.replace(text, &name);
            }
        }
        if word.starts_with("--") {
            option = word;
        }
    }
    why
}
