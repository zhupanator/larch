//! The driver of an epic's final review (#9563): the names it goes by.
//!
//! It is one agent for a cycle. It judges, and the command does the rest.

use crate::review_engine::{
    evidence::{parse_unit, unit_name},
    subject::Unit,
};

/// Its role in requests and costs.
pub const ROLE: &str = "driver";
/// The agent type, the model and the effort that it is asked for with.
pub const ASSIGNED: [&str; 3] = ["larch:epic-driver", "opus", "medium"];

/// The first word of its description.
const NAME: &str = "grand";

/// What stands for a step in the requests of the driver of `cycle`, and the item
/// of its costs: that of the cycle's reviewers. No step has such a name.
#[must_use]
pub fn key(cycle: u8) -> String {
    unit_name(&Unit::Epic { cycle })
}

/// The cycle whose driver `key` names.
#[must_use]
pub fn cycle_of(key: &str) -> Option<u8> {
    match parse_unit(key)? {
        Unit::Epic { cycle } => Some(cycle),
        _ => None,
    }
}

/// The description of the cycle's agent `number`, from 1: `grand <cycle>`, and
/// its number after the first.
#[must_use]
pub fn description(cycle: u8, number: u32) -> String {
    if number > 1 {
        format!("{NAME} {cycle} {number}")
    } else {
        format!("{NAME} {cycle}")
    }
}

/// The [`key`] of the driver that has this [`description`].
#[must_use]
pub fn key_in(text: &str) -> Option<String> {
    let mut words = text.split(' ').skip(1);
    let cycle = words.next()?.parse().ok()?;
    let number = words.next().map_or(Some(1), |word| word.parse().ok())?;
    (description(cycle, number) == text).then(|| key(cycle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_names_the_cycle() {
        for (cycle, number, text) in [(1, 1, "grand 1"), (2, 3, "grand 2 3")] {
            assert_eq!(description(cycle, number), text);
            assert_eq!(key_in(text), Some(key(cycle)));
            assert_eq!(cycle_of(&key(cycle)), Some(cycle));
        }
        for other in ["grand", "grand x", "grand 1 1", "grand 01", "grand 1 own", "a own"] {
            assert_eq!(key_in(other), None, "{other}");
        }
        assert_eq!(cycle_of("a"), None);
    }
}
