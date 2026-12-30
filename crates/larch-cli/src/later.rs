//! A command family whose parser is built when the family is called, not at each
//! start.
//!
//! Every start of larch builds the parser of its commands. Building all
//! families was most of the work that a short command did.

use clap::{ArgMatches, Command, Error, FromArgMatches, Subcommand};

/// The commands `T` of one family.
pub struct Later<T>(pub T);

impl<T: FromArgMatches> FromArgMatches for Later<T> {
    fn from_arg_matches(matches: &ArgMatches) -> Result<Self, Error> {
        T::from_arg_matches(matches).map(Self)
    }

    fn from_arg_matches_mut(matches: &mut ArgMatches) -> Result<Self, Error> {
        T::from_arg_matches_mut(matches).map(Self)
    }

    fn update_from_arg_matches(&mut self, matches: &ArgMatches) -> Result<(), Error> {
        self.0.update_from_arg_matches(matches)
    }

    fn update_from_arg_matches_mut(&mut self, matches: &mut ArgMatches) -> Result<(), Error> {
        self.0.update_from_arg_matches_mut(matches)
    }
}

impl<T: Subcommand> Subcommand for Later<T> {
    fn augment_subcommands(family: Command) -> Command {
        family.defer(commands::<T>)
    }

    fn augment_subcommands_for_update(family: Command) -> Command {
        T::augment_subcommands_for_update(family)
    }

    fn has_subcommand(name: &str) -> bool {
        T::has_subcommand(name)
    }
}

/// Add the commands of `T`. What the family says of itself stays: clap's derive
/// sets it after the commands, and so over what `T` says.
fn commands<T: Subcommand>(family: Command) -> Command {
    let about = family.get_about().cloned();
    let long_about = family.get_long_about().cloned();
    let family = T::augment_subcommands(family);
    match (about, long_about) {
        (None, _) => family,
        (Some(about), None) => family.about(about).long_about(None),
        (Some(about), Some(long_about)) => family.about(about).long_about(long_about),
    }
}
