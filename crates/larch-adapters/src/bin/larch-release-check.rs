//! The three commands of `larch release` that the signing workflow needs, with
//! the same command lines: `asset-candidate`, `collect-assets` and `validate-assets`.
//!
//! The workflow compiles its own validator from the tagged commit, without a
//! cache. This program needs neither larch's command line nor the clients of the
//! object stores, so it is ready much sooner. It is never released.

use std::{collections::BTreeMap, env, ffi::OsString, path::PathBuf, process::ExitCode, sync::Arc};

use larch_adapters::{
    NoopProcessObserver, TokioProcessRunner,
    release_assets::{
        CandidateArguments, CollectArguments, ValidateArguments, asset_candidate, collect_assets,
        validate_assets,
    },
};

/// The options that take no value.
const FLAGS: [&str; 2] = ["--verify-checkout", "--verify-attestations"];

struct Options(BTreeMap<String, String>);

impl Options {
    fn parse(words: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut words = words.into_iter();
        let mut options = BTreeMap::new();
        while let Some(name) = words.next() {
            let value = if FLAGS.contains(&name.as_str()) {
                String::new()
            } else {
                words
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| format!("{name} has no value"))?
            };
            if options.insert(name.clone(), value).is_some() {
                return Err(format!("{name} is given twice"));
            }
        }
        Ok(Self(options))
    }

    fn take(&mut self, name: &str) -> Result<String, String> {
        self.0
            .remove(name)
            .ok_or_else(|| format!("{name} is missing"))
    }

    fn path(&mut self, name: &str) -> Result<PathBuf, String> {
        self.take(name).map(PathBuf::from)
    }

    fn flag(&mut self, name: &str) -> bool {
        self.0.remove(name).is_some()
    }

    fn end(self) -> Result<(), String> {
        self.0
            .into_keys()
            .next()
            .map_or(Ok(()), |name| Err(format!("{name} is unknown")))
    }
}

fn run() -> Result<ExitCode, String> {
    let words: Result<Vec<_>, _> = env::args_os().skip(1).map(OsString::into_string).collect();
    let mut words = words
        .map_err(|word| format!("not UTF-8: {}", word.display()))?
        .into_iter();
    let command = [words.next(), words.next()]
        .map(Option::unwrap_or_default)
        .join(" ");
    let mut options = Options::parse(words)?;
    Ok(match command.as_str() {
        "release asset-candidate" => {
            let arguments = CandidateArguments {
                repo_root: options.path("--repo-root")?,
                tag: options.take("--tag")?,
                source_commit: options.take("--source-commit")?,
                verify_checkout: options.flag("--verify-checkout"),
            };
            options.end()?;
            asset_candidate(&arguments)
        }
        "release collect-assets" => {
            let arguments = CollectArguments {
                version: options.take("--version")?,
                tag: options.take("--tag")?,
                source_commit: options.take("--source-commit")?,
                input_dir: options.path("--input-dir")?,
                output_dir: options.path("--output-dir")?,
                license: options.path("--license")?,
            };
            options.end()?;
            collect_assets(&arguments)
        }
        "release validate-assets" => {
            let arguments = ValidateArguments {
                version: options.take("--version")?,
                tag: options.take("--tag")?,
                source_commit: options.take("--source-commit")?,
                asset_dir: options.path("--asset-dir")?,
                license: options.path("--license")?,
                verify_attestations: options.flag("--verify-attestations"),
            };
            options.end()?;
            validate_assets(
                &arguments,
                &TokioProcessRunner::new(Arc::new(NoopProcessObserver)),
            )
        }
        _ => return Err(format!("unknown command: {command:?}")),
    })
}

fn main() -> ExitCode {
    run().unwrap_or_else(|error| {
        eprintln!("ERROR={error}");
        ExitCode::from(2)
    })
}
