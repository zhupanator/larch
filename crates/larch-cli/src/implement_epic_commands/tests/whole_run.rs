//! Whole runs under protocol 2 (#9210) on both fake forges: a scripted
//! harness plays the loop driver, the session agent and each owner by the
//! v2 briefs' rules, through `implement-epic` verbs alone, with Codex and
//! Claude answered in the test's process and git by its stored answers. Each
//! scenario is a fixed script; the coverage gate checks that every verb the
//! v2 briefs name is called by some scenario.
#[cfg(test)]
mod admission;
#[cfg(test)]
mod baseline;
#[cfg(test)]
mod body_cap;
#[cfg(test)]
mod checks;
#[cfg(test)]
mod children;
#[cfg(test)]
mod coverage;
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod harness;
#[cfg(test)]
mod host_calls;
#[cfg(test)]
mod landing_cases;
#[cfg(test)]
mod landing_command;
#[cfg(test)]
mod landing_model;
#[cfg(test)]
mod landing_play;
#[cfg(test)]
mod lost_answers;
#[cfg(test)]
mod merged_by_hand;
mod migrated;
#[cfg(test)]
pub mod panel;
mod panel_by_role;
#[cfg(test)]
mod plan_to_done;
#[cfg(test)]
mod play;
#[cfg(test)]
mod recorded;
#[cfg(test)]
mod records;
#[cfg(test)]
mod review_calls;
#[cfg(test)]
mod round_kinds;
#[cfg(test)]
mod rounds;
#[cfg(test)]
mod scenario_a;
#[cfg(test)]
mod scenario_b;
#[cfg(test)]
mod scenario_c;
#[cfg(test)]
mod scenario_d;
#[cfg(test)]
mod scenario_e;
#[cfg(test)]
mod scenario_f;
#[cfg(test)]
mod scenario_g;
#[cfg(test)]
mod scenario_h;
#[cfg(test)]
mod scenario_i;
#[cfg(test)]
mod scenario_j;
#[cfg(test)]
pub(in crate::implement_epic_commands::tests) mod scenario_k;
#[cfg(test)]
mod served;
#[cfg(test)]
mod stored_answers;
#[cfg(test)]
mod transferred;
