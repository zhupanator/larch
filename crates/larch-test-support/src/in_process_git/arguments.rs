//! The closed list of switches and options of each command.

use super::unsupported;

/// The arguments of a command, checked against what it carries out.
pub struct Parsed<'a> {
    pub switches: Vec<&'a str>,
    options: Vec<(&'a str, &'a str)>,
    /// What is no switch, up to a `--`.
    pub names: Vec<&'a str>,
    /// What follows a `--`.
    pub paths: Option<Vec<&'a str>>,
}

impl<'a> Parsed<'a> {
    pub fn has(&self, switch: &str) -> bool {
        self.switches.contains(&switch)
    }

    pub fn value(&self, option: &str) -> Option<&'a str> {
        self.values(option).last()
    }

    pub fn values<'s>(&'s self, option: &'s str) -> impl Iterator<Item = &'a str> + 's {
        self.options
            .iter()
            .filter(move |(name, _)| *name == option)
            .map(|(_, value)| *value)
    }

    /// The names, for a command that takes no paths here.
    #[track_caller]
    pub fn only_names(&self) -> &[&'a str] {
        if self.paths.is_some() {
            unsupported("paths after -- here");
        }
        &self.names
    }

    /// The names and the paths, for a command that treats them alike.
    pub fn all(&self) -> Vec<&'a str> {
        let paths = self.paths.iter().flatten();
        self.names.iter().chain(paths).copied().collect()
    }
}

/// The one spelling that the commands use of a switch with several.
fn short(argument: &str) -> &str {
    match argument {
        "--quiet" => "-q",
        "--all" => "-A",
        "--force" => "-f",
        "--initial-branch" => "-b",
        "--message" => "-m",
        "--annotate" => "-a",
        "--set-upstream" => "-u",
        other => other,
    }
}

/// Read `arguments` of `verb`, which knows `switches` and, each with a value,
/// `options`. It refuses all others.
#[track_caller]
pub fn parse<'a>(
    verb: &str,
    arguments: &'a [&'a str],
    switches: &'static [&'static str],
    options: &'static [&'static str],
) -> Parsed<'a> {
    let mut parsed = Parsed {
        switches: Vec::new(),
        options: Vec::new(),
        names: Vec::new(),
        paths: None,
    };
    let known = |argument: &str| switches.contains(&argument);
    let mut rest = arguments.iter().copied();
    while let Some(argument) = rest.next() {
        let refuse = || -> ! { unsupported(&format!("{verb} {argument}")) };
        if argument == "--" {
            parsed.paths = Some(rest.collect());
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            parsed.names.push(argument);
        } else if known(short(argument)) {
            parsed.switches.push(short(argument));
        } else if options.contains(&short(argument)) {
            let Some(value) = rest.next() else { refuse() };
            parsed.options.push((short(argument), value));
        } else if let option = argument
            && let Some((option, value)) = option.split_once('=')
            && options.contains(&short(option))
        {
            parsed.options.push((short(option), value));
        } else if let Some(letters) = argument.strip_prefix('-')
            && letters.is_ascii()
            && !letters.starts_with('-')
        {
            // `-qm <message>` or `-n1`.
            let mut at = 0;
            while at < letters.len() {
                let letter = &letters[at..=at];
                at += 1;
                if let Some(switch) = switches
                    .iter()
                    .find(|switch| switch.strip_prefix('-') == Some(letter))
                {
                    parsed.switches.push(switch);
                } else if let Some(option) = options
                    .iter()
                    .find(|option| option.strip_prefix('-') == Some(letter))
                {
                    let value = if at < letters.len() {
                        &letters[at..]
                    } else {
                        rest.next().unwrap_or_else(|| refuse())
                    };
                    parsed.options.push((option, value));
                    at = letters.len();
                } else {
                    refuse();
                }
            }
        } else {
            refuse();
        }
    }
    parsed
}
