//! The release asset commands, which start programs as larch does.

use std::{
    io,
    path::Path,
    process::{Command, ExitCode, Output},
};

use larch_adapters::release_assets;
pub use larch_adapters::release_assets::{
    CandidateArguments, CollectArguments, PackageArguments, ValidateArguments, asset_candidate,
    collect_assets, is_commit, is_semver, read_packaged, release_asset_names, sha256_bytes,
    validate_downloaded_assets, verify_candidate_checkout, write_packaged,
};

use crate::{
    child_credentials::{Needs, without_credentials},
    programs::programs,
};

pub fn package_asset(arguments: &PackageArguments) -> ExitCode {
    release_assets::package_asset(arguments, ask_version)
}

pub fn package(arguments: &PackageArguments) -> Result<(String, String), String> {
    release_assets::package(arguments, ask_version)
}

pub fn validate_assets(arguments: &ValidateArguments) -> ExitCode {
    release_assets::validate_assets(arguments, &programs())
}

fn ask_version(binary: &Path) -> io::Result<Output> {
    let mut command = without_credentials(Command::new(binary), Needs::Nothing); // lint-subprocess-via-runner: ok release packaging smokes the staged target binary --version contract
    crate::commands::output(command.arg("--version"))
}
