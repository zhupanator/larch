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
    any::TypeId,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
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

/// `form` as the holder of a handle writes it, whose handle `names_step` or
/// stands for the run alone.
fn with_handle(form: &str, names_step: bool) -> String {
    const HANDLE: &str = "--handle <handle>";
    if !names_step {
        return form.replacen("--run <run>", HANDLE, 1);
    }
    let long = [
        "--run <run> --step <step>",
        "--run <run>",
        "--dir <step-dir>",
    ];
    let found = long.iter().find(|long| form.contains(*long));
    let short = found.map_or_else(|| form.to_owned(), |long| form.replacen(long, HANDLE, 1));
    // It stands for the step, needed or not.
    short.replacen(" [--step <step>]", "", 1)
}

/// The call forms of `role`, as its agent writes them.
pub(super) fn forms_for(role: Role) -> Vec<String> {
    let own = FORMS.iter().filter(|(roles, _)| roles.contains(&role));
    let shown = own.map(|(_, form)| match role {
        Role::Owner => with_handle(form, true),
        Role::Session => with_handle(form, false),
        // It is given no handle.
        Role::Skill => (*form).to_owned(),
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
        let mut waits = items.last_mut();
        // A quoted word is one more value of the option before it.
        if bare.starts_with('\'')
            && let Some(value) = waits.as_mut().and_then(|last| last.value.as_mut())
        {
            *value = format!("{value} {bare}");
            continue;
        }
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

/// `items`, each with its option, or its place among those without one.
fn keyed(items: &[Item]) -> Vec<(String, &Item)> {
    let mut place = 0;
    let key = |item: &Item| {
        item.flag.clone().unwrap_or_else(|| {
            place += 1;
            place.to_string()
        })
    };
    items.iter().map(key).zip(items).collect()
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
        while let Some(arg) = words.next() {
            if arg == "--" {
                given.places.extend(words.cloned());
                break;
            }
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
                _ => (arg.as_str(), None),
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
                    given.places.push(arg.clone());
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
    /// The arguments that take one of some words, and got none of them, by
    /// their option or place, with their names.
    wrong: BTreeMap<String, String>,
}

impl Fit {
    fn of(form: &'static str, given: &Given, all: &BTreeSet<String>) -> Self {
        let items = items(form);
        let (mut missing, mut other, mut wrong) = (Vec::new(), Vec::new(), BTreeMap::new());
        let begun = |group: usize| {
            let mut own = items.iter().filter(|item| item.group == Some(group));
            own.any(|item| item.flag.as_ref().is_some_and(|flag| given.has(flag)))
        };
        let mut places = given.places.iter();
        for (key, item) in keyed(&items) {
            let value = item.flag.as_ref().map_or_else(
                || places.next().map(|value| Some(value.as_str())),
                |flag| {
                    let found = given.flags.iter().find(|(name, _)| name == flag);
                    found.map(|(_, value)| value.as_deref())
                },
            );
            let choices = item.choices();
            match value {
                None if item.group.is_none_or(begun) => missing.push(item.name()),
                Some(Some(value)) if !choices.is_empty() && !choices.contains(&value) => {
                    wrong.insert(key, item.name());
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
}

/// What is wrong with a call, by the names of its arguments.
#[derive(Default)]
struct Faults {
    /// What it lacks and what it has too much, by each form that it can be of.
    fits: Vec<(Vec<String>, Vec<String>)>,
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
        let says = |what: &str, names: &str| match names {
            "" => String::new(),
            names => format!("{what}: {names}"),
        };
        let mut said = Vec::new();
        let mut others = self.fits.iter().map(|(_, other)| other);
        let first = others.next().map(|other| other.join(", "));
        let other = first.unwrap_or_default();
        if others.all(|names| names.join(", ") == other) {
            let missing = self.fits.iter().map(|(missing, _)| missing.join(", "));
            let missing: Vec<String> = missing.filter(|names| !names.is_empty()).collect();
            said.push(says("missing", &missing.join("; or ")));
            said.push(says("not in this call", &other));
        } else {
            // Each form keeps other arguments of the call.
            let fits = self.fits.iter().map(|(missing, other)| {
                let missing = says("missing", &missing.join(", "));
                let other = says("not in this call", &other.join(", "));
                let both = [missing, other].into_iter().filter(|text| !text.is_empty());
                both.collect::<Vec<_>>().join(", ")
            });
            said.push(fits.collect::<Vec<_>>().join("; or "));
        }
        let named = [
            ("without a value", self.empty.join(", ")),
            ("given twice", self.twice.join(", ")),
            ("with a value it doesn't take", self.wrong.join(", ")),
        ];
        said.extend(named.map(|(what, names)| says(what, &names)));
        said.retain(|text| !text.is_empty());
        if self.unknown > 0 {
            said.push(format!("arguments it doesn't have: {}", self.unknown));
        }
        said.join("; ")
    }

    /// The faults and the forms, without the word `refused`; `handle` says whether the call's handle names a step, and
    /// is `None` for a call without one.
    fn lines(&self, verb: &str, handle: Option<bool>) -> Vec<String> {
        let forms = self.forms.iter().map(|form| {
            let form = handle.map_or_else(|| form.clone(), |step| with_handle(form, step));
            format!("form: implement-epic {form}")
        });
        std::iter::once(format!("{verb}: {}", self.said()))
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

/// The forms of `verb`, or of the verbs below it, each with whether a role of
/// protocol 3 has it.
fn forms_of(verb: &str) -> Vec<(bool, &'static str)> {
    let of = |form: &str| {
        form.strip_prefix(verb)
            .is_some_and(|it| it.is_empty() || it.starts_with(' '))
    };
    let forms = FORMS.iter().map(|(roles, form)| (!roles.is_empty(), *form));
    forms.filter(|(_, form)| of(form)).collect()
}

/// The form of a verb that [`FORMS`] lacks, as its parser tells it.
fn made_form(verb: &str, command: &Command) -> String {
    let mut form = verb.to_owned();
    for argument in command.get_arguments().filter(|it| !it.is_hide_set()) {
        let id = argument.get_id().as_str().replace('_', "-");
        let names = argument.get_value_names().unwrap_or_default();
        let value = if names.len() > 1 {
            let names = names
                .iter()
                .map(|name| format!("<{}>", name.to_lowercase()));
            names.collect::<Vec<_>>().join(" ")
        } else {
            format!("<{id}>")
        };
        let text = match argument.get_long() {
            None => value,
            Some(long) if argument.get_action().takes_values() => format!("--{long} {value}"),
            Some(long) => format!("--{long}"),
        };
        let text = if argument.is_required_set() {
            text
        } else {
            format!("[{text}]")
        };
        form.push(' ');
        form.push_str(&text);
    }
    form
}

/// What only a call for the work of an operator's question has.
const WORK: [&str; 2] = ["--work", "--inputs"];

/// Whether the forms of `fits` differ in the word of an argument that `given`
/// lacks, as `--kind`.
fn undecided(fits: &[Fit], given: &Given) -> bool {
    let mut choices: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for item in fits.iter().flat_map(|fit| &fit.items) {
        if let (Some(flag), Some(value)) = (&item.flag, &item.value)
            && item.group.is_none()
            && !item.choices().is_empty()
        {
            choices.entry(flag).or_default().insert(value);
        }
    }
    let mut choices = choices.into_iter();
    choices.any(|(flag, values)| values.len() > 1 && !given.has(flag))
}

/// The forms that a call can be of: those that have the words it chose, and of
/// these the ones that lack least of what it gave. One of protocol 2 alone is
/// meant only where no other has an argument of the call.
fn candidates(verb: &str, given: &Given) -> Vec<Fit> {
    let forms = forms_of(verb);
    let flags_of = |used_alone: bool| -> BTreeSet<String> {
        let forms = forms.iter().filter(|(used, _)| *used || !used_alone);
        let items = forms.flat_map(|(_, form)| items(form));
        items.filter_map(|item| item.flag).collect()
    };
    let (all, used) = (flags_of(false), flags_of(true));
    let mut fits: Vec<(bool, Fit)> = forms
        .iter()
        .map(|(used, form)| (*used, Fit::of(form, given, &all)))
        .collect();
    // Work outside the steps is told by its question or inputs, whatever else is
    // given, before a wrong word chooses among the forms.
    if WORK
        .iter()
        .any(|name| all.contains(*name) && given.has(name))
    {
        fits.retain(|(_, fit)| {
            fit.items
                .iter()
                .any(|item| item.flag.as_deref() == Some(WORK[0]))
        });
    }
    // A word that some form has picks its forms; one that none has is wrong.
    let wrong = fits.iter().flat_map(|(_, fit)| fit.wrong.keys().cloned());
    let wrong: BTreeSet<String> = wrong.collect();
    for key in wrong {
        let takes = |fit: &Fit| {
            let has = keyed(&fit.items).iter().any(|(own, _)| *own == key);
            has && !fit.wrong.contains_key(&key)
        };
        if fits.iter().any(|(_, fit)| takes(fit)) {
            fits.retain(|(_, fit)| !fit.wrong.contains_key(&key));
        }
    }
    let of_two = |(name, _): &(String, Option<String>)| all.contains(name) && !used.contains(name);
    if fits.iter().any(|(used, _)| *used) && !given.flags.iter().any(of_two) {
        fits.retain(|(used, _)| *used);
    }
    let least = fits.iter().map(|(_, fit)| fit.other.len()).min();
    let fits = fits.into_iter().map(|(_, fit)| fit);
    let mut fits: Vec<Fit> = fits.filter(|fit| Some(fit.other.len()) == least).collect();
    let is_whole = |fit: &Fit| fit.missing.is_empty() && fit.wrong.is_empty();
    if let Some(at) = fits.iter().position(is_whole) {
        fits = vec![fits.swap_remove(at)];
    }
    fits
}

/// What is wrong with the call `words` of `verb`, as its forms tell it: no form
/// for a verb that has none.
fn judged(verb: &str, words: &[String], command: &Command) -> Faults {
    let mut faults = Faults::default();
    let given = Given::read(words, command);
    let fits = candidates(verb, &given);
    if let Some(first) = fits.first() {
        let one_way = fits.iter().all(|fit| fit.other == first.other);
        faults.fits = if one_way && undecided(&fits, &given) {
            let of_all = |name: &&String| fits.iter().all(|fit| fit.missing.contains(name));
            let missing = first.missing.iter().filter(of_all).cloned().collect();
            vec![(missing, first.other.clone())]
        } else {
            let both = |fit: &Fit| (fit.missing.clone(), fit.other.clone());
            fits.iter().map(both).collect()
        };
        faults.fits.dedup();
        faults.wrong = first.wrong.values().cloned().collect();
        if !first.form.ends_with("...") {
            let places = first.items.iter().filter(|item| item.flag.is_none());
            faults.unknown = given.places.len().saturating_sub(places.count());
        }
        faults.forms = fits.iter().map(|fit| fit.form.to_owned()).collect();
    }
    faults.unknown += given.unknown;
    faults.empty = given.empty;
    faults.twice = given.twice;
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
        // What the argument's own check says, or the words that it takes.
        let why = std::error::Error::source(error).map(ToString::to_string);
        let words = named(error, ContextKind::ValidValue).join("|");
        let why = one_line(&hide_values(&why.unwrap_or(words)));
        for name in named(error, ContextKind::InvalidArg) {
            if faults.wrong.contains(&name) {
                continue;
            }
            let told = if why.is_empty() {
                name.clone()
            } else {
                format!("{name} ({why})")
            };
            match faults.empty.iter_mut().find(|empty| **empty == name) {
                Some(empty) => *empty = told,
                None => faults.wrong.push(told),
            }
        }
    }
    if !faults.any() {
        match kind {
            ErrorKind::MissingRequiredArgument => {
                faults.fits = vec![(named(error, ContextKind::InvalidArg), Vec::new())];
            }
            ErrorKind::ArgumentConflict => {
                let mut other = named(error, ContextKind::InvalidArg);
                other.extend(named(error, ContextKind::PriorArg));
                faults.fits = vec![(Vec::new(), other)];
            }
            _ => faults.unknown = 1,
        }
    }
    if faults.forms.is_empty() {
        faults.forms = vec![made_form(&verb, &command)];
    }
    let mut lines = faults.lines(&verb, handles::given_step());
    lines[0].insert_str(0, "refused ");
    Some(lines)
}

/// Beside the refusal of a verb itself, or of the call's handle: what the call
/// lacks or has too much by the verb's own forms. `said`: the refusal
/// has said `refused` on stderr already. A verb that refuses with a result of
/// its own, on stdout, has not.
pub fn beside(said: bool) -> Vec<String> {
    let mut words = CALL.with_borrow(Clone::clone);
    let mut handle = handles::given_step();
    // A handle that was refused stands in the call still.
    let raw = words.iter().position(|arg| {
        arg.strip_prefix(handles::FLAG)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    });
    if let Some(at) = raw {
        let width = if words[at] == handles::FLAG { 2 } else { 1 };
        let name = words.drain(at..(at + width).min(words.len())).next_back();
        // A session's names no step.
        let of_session = |name: &str| name.trim_start_matches("--handle=").starts_with("-.");
        handle = Some(!name.as_deref().is_some_and(of_session));
    }
    let (verb, command, rest) = verb_of(&words);
    let mut faults = judged(&verb, rest, &command);
    if raw.is_some() {
        let stood = |name: &str| match name {
            "--run" => true,
            "--step" | "--dir" => handle == Some(true),
            _ => false,
        };
        for (missing, _) in &mut faults.fits {
            missing.retain(|name| !stood(name));
        }
    }
    if faults.forms.is_empty() || !faults.any() {
        return Vec::new();
    }
    let mut lines = faults.lines(&verb, handle);
    if !said {
        lines[0].insert_str(0, "refused ");
    }
    lines
}

/// Whether `value` may be a sentence of somebody: several words, also where
/// `IGNORE_THE_BRIEF!` joins them, in a part of a path too.
fn is_text(value: &str) -> bool {
    let is_word = |word: &&str| !word.is_empty() && word.chars().all(char::is_alphabetic);
    let is_joined = |part: &str| {
        let words = part.split(|letter: char| !letter.is_alphanumeric());
        words.filter(is_word).count() > 2
    };
    value.contains(char::is_whitespace) || value.split('/').any(is_joined)
}

/// `why`, a verb's refusal, with a placeholder for each value of the call, or
/// part of one, that [reads as text](is_text). A name stays, since it is what the
/// refusal is about.
pub(super) fn hide_values(why: &str) -> String {
    let words = CALL.with_borrow(Clone::clone);
    let (_, command, _) = verb_of(&words);
    let takes_path = |name: &str| {
        let own = command
            .get_arguments()
            .find(|own| own.get_long() == name.strip_prefix("--"));
        own.is_some_and(|own| own.get_value_parser().type_id() == TypeId::of::<PathBuf>())
    };
    let mut texts: Vec<(&str, String)> = Vec::new();
    let mut option = "text";
    for arg in &words {
        let (name, value) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, value),
            _ => (option, arg.as_str()),
        };
        if arg.starts_with("--") {
            option = arg;
        }
        // A path that is there names what the refusal is about.
        if takes_path(name) && Path::new(value).exists() {
            continue;
        }
        // A part of a path is looked for only where the whole isn't told: it could
        // be words of the refusal too.
        let told = |form: &str| !form.is_empty() && why.contains(form);
        let whole = told(value) || told(&value.escape_debug().to_string());
        let parts = value.split(|sign| matches!(sign, ',' | '=') || (sign == '/' && !whole));
        for text in std::iter::once(value).chain(parts).map(str::trim) {
            if is_text(text) {
                let forms = [
                    text.to_owned(),
                    text.escape_debug().to_string(),
                    one_line(text),
                ];
                texts.extend(forms.map(|text| (name, text)));
            }
        }
    }
    // The whole before its parts.
    texts.sort_by_key(|(_, text)| std::cmp::Reverse(text.len()));
    texts.into_iter().fold(why.to_owned(), |why, (name, text)| {
        why.replace(&text, &format!("<{}>", name.trim_start_matches('-')))
    })
}
