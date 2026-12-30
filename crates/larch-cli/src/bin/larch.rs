//! The larch executable. It alone reads the release commits at compile time, so
//! that a release compiles only this file again once they exist (#10227).

use std::process::ExitCode;

fn main() -> ExitCode {
    larch_cli::main(
        option_env!("LARCH_RELEASE_PROJECTION_COMMIT"),
        option_env!("LARCH_RELEASE_SOURCE_COMMIT"),
    )
}
