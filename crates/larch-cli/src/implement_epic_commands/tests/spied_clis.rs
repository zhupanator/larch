//! The environment that each reviewer CLI is given (#9785). That its process has
//! no other variable is what `panel_call.rs` of larch-adapters' integration tests asks
//! of real processes.

use super::super::{
    bindings::{env_os, set_test_var},
    review_cli::{CallSetup, call_environment, review_cli},
};
use super::{
    World, block_on,
    review_cli::review_cli_tests::programs::{Called, Programs},
};
use crate::implement_epic_commands::{Outcome, ReviewCliArgs, Verb};
use larch_core::implement_epic::{
    panel_pins::{PanelPins, SHIPPED},
    settings::cli_limits,
};
use std::{
    fs,
    sync::{Arc, Mutex},
};

pub const OPENAI: &str = "sentinel-openai";
pub const CURSOR: &str = "sentinel-cursor";
/// No program is looked for on it.
const PATH: &str = "/nowhere";

/// The shipped pins and the Cursor pins of earlier releases, whose calls
/// and records the command still knows.
pub fn known_pins() -> PanelPins {
    let cursor: String = ["review", "discuss", "check"]
        .map(|role| format!("{role}\tcursor\tcomposer-2.5\t-\n"))
        .concat();
    let shipped = SHIPPED;
    PanelPins::parse(&format!("{shipped}{cursor}")).expect("pins")
}

/// Call through [`call_environment`], with both keys set, the first to
/// `openai`.
pub fn call(world: &World, clis: &Programs, openai: &str, args: &ReviewCliArgs) -> Outcome {
    try_call(world, clis, openai, args).expect("a call")
}

/// [`call`], which may be refused.
pub fn try_call(world: &World, clis: &Programs, openai: &str, args: &ReviewCliArgs) -> Verb {
    set_test_var("PATH", PATH);
    set_test_var("OPENAI_API_KEY", openai);
    set_test_var("CURSOR_API_KEY", CURSOR);
    let given = call_environment();
    let setup = CallSetup {
        runner: clis,
        pins: &known_pins(),
        limits: &cli_limits(|_| None).expect("limits"),
        environment: &given.variables,
        codex_env_key: given.codex_env_key,
        codex_route: given.codex_route,
        account: None,
    };
    let stop = std::future::pending();
    block_on(review_cli(
        world.dyn_forge(),
        &world.run,
        args,
        &setup,
        stop,
    ))
}

/// The calls of a CLI since the last look.
#[derive(Clone, Default)]
pub struct Spied(Arc<Mutex<Vec<(&'static str, Called)>>>);

impl Spied {
    /// Have `name` say its keys on its error output, whatever it answers.
    pub fn on(&self, clis: &Programs, name: &'static str) {
        let calls = self.0.clone();
        clis.watch(name, move |called, mut reply| {
            let given = called.environment.iter();
            let keys: Vec<&str> = given
                .filter_map(|variable| {
                    ["OPENAI_API_KEY=", "CURSOR_API_KEY="]
                        .iter()
                        .find_map(|key| variable.strip_prefix(key))
                })
                .collect();
            reply.stderr = format!("{}\n{}", keys.join(" "), reply.stderr);
            calls.lock().expect("calls").push((name, called.clone()));
            reply
        });
    }

    /// Take the calls: each one's program and arguments. Each must have been
    /// given exactly the allowed variables, and `key` alone of the keys.
    pub fn take(&self, key: Option<(&str, &str)>) -> Vec<String> {
        let home = env_os("HOME").expect("home").into_string().expect("home");
        let mut want = vec![
            format!("HOME={home}"),
            "NO_OPEN_BROWSER=1".to_owned(),
            format!("PATH={PATH}"),
        ];
        want.extend(key.map(|(name, value)| format!("{name}={value}")));
        want.sort();
        let calls = std::mem::take(&mut *self.0.lock().expect("calls"));
        assert!(!calls.is_empty(), "no call");
        calls
            .into_iter()
            .map(|(name, called)| {
                let line = format!("{name} {}", called.arguments.join(" "));
                assert_eq!(called.environment, want, "{line}");
                assert!(called.given_only, "{line}");
                line
            })
            .collect()
    }
}

/// No sentinel is in `said`, on the forge, or in a file under the run
/// directory, the reviewers' clones and raw output included.
pub fn no_sentinel(world: &World, said: &[String]) {
    let mut texts = said.to_vec();
    for change in world.forge.state().changes.values() {
        texts.extend(change.comments.iter().map(|comment| comment.body.clone()));
    }
    let mut left = vec![world.run.dir.clone()];
    while let Some(path) = left.pop() {
        let kind = fs::symlink_metadata(&path).expect("entry").file_type();
        if kind.is_dir() {
            let entries = fs::read_dir(&path).expect("directory");
            left.extend(entries.map(|entry| entry.expect("entry").path()));
        } else if kind.is_file() {
            let bytes = fs::read(&path).expect("file");
            texts.push(format!(
                "{}: {}",
                path.display(),
                String::from_utf8_lossy(&bytes)
            ));
        }
    }
    for text in texts {
        assert!(!text.contains("sentinel-"), "{text}");
    }
}
