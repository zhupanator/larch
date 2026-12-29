use std::fmt::Write as _;

use crate::support;

use support::TempRepo;

fn prepare_repository(repository: &TempRepo) {
    repository.write(
        "crates/larch-lint/migration-ledger/subprocess-via-runner.toml",
        b"rule = \"subprocess-via-runner\"\n",
    );
    repository.write(
        "crates/larch-lint/migration-ledger/gh-argv-literal.toml",
        b"rule = \"gh-argv-literal\"\n",
    );
}

#[test]
fn process_rule_rejects_direct_standard_process_construction() {
    let repository = TempRepo::new();
    prepare_repository(&repository);
    repository.write(
        "crates/larch-lint/src/direct.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"git\"); }\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "subprocess-via-runner"])
        .assert()
        .code(1)
        .stdout("crates/larch-lint/src/direct.rs:2: calls process Command::new; route through the shared runner\ncrates/larch-lint/src/direct.rs:2: gives a program the caller's credentials; withhold them (without_credentials)\n")
        .stderr("");
}

#[test]
fn process_rule_allows_the_shared_runner_owner_and_reasoned_suppression() {
    let repository = TempRepo::new();
    prepare_repository(&repository);
    repository.write(
        "crates/larch-adapters/src/process.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"git\"); }\n",
    );
    repository.write(
        "crates/larch-lint/src/suppressed.rs",
        b"use std::process::Command;\nfn run() { without_credentials(Command::new(\"git\")); } // lint-subprocess-via-runner: ok fixture exercises the documented escape hatch\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "subprocess-via-runner"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

#[test]
fn process_rule_rejects_a_start_that_passes_on_credentials_whatever_its_reason() {
    let repository = TempRepo::new();
    prepare_repository(&repository);
    repository.write(
        "crates/larch-cli/src/starts.rs",
        b"use std::process::Command;
fn bare() { Command::new(\"git\").status(); } // lint-subprocess-via-runner: ok a reason
fn cleared() { Command::new(\"git\").env_clear().status(); } // lint-subprocess-via-runner: ok a reason
fn all() { for one in std::env::vars() { log(one); } }
fn one_of_two() { without_credentials(Command::new(\"git\")).status(); // lint-subprocess-via-runner: ok a reason
Command::new(\"git\").status(); } // lint-subprocess-via-runner: ok a reason
fn cargo() { cargo_metadata::MetadataCommand::new(); }
fn other_block(one: bool) {
if one { let mut command = Command::new(\"git\"); command.status(); } // lint-subprocess-via-runner: ok a reason
let mut command = Command::new(\"git\"); // lint-subprocess-via-runner: ok a reason
command.arg(\"status\").env_clear();
let mut named = Command::new(\"git\"); // lint-subprocess-via-runner: ok a reason
for name in withheld() { named.env_remove(name); }
let mut taken = Command::new(\"git\"); // lint-subprocess-via-runner: ok a reason
withhold_credentials(&mut taken);
let mut twice = Command::new(\"git\"); // lint-subprocess-via-runner: ok a reason
let mut twice = Command::new(\"git\").env_clear(); // lint-subprocess-via-runner: ok a reason
}
use std::env::{self as settings, vars_os as all_of_them};
fn renamed() { settings::vars(); }
use cargo_metadata::MetadataCommand as Metadata;
fn renamed_cargo() { Metadata::new(); }
#[cfg(test)]
mod tests { fn bare() { Command::new(\"git\").status(); } } // lint-subprocess-via-runner: ok a reason
",
    );
    // A file of tests, whose `cfg(test)` stands in the file that names it.
    repository.write(
        "crates/larch-cli/src/starts/tests.rs",
        b"fn bare() { std::process::Command::new(\"git\"); } // lint-subprocess-via-runner: ok a reason\n",
    );
    repository.commit_all();

    let passes_on =
        "gives a program the caller's credentials; withhold them (without_credentials)";
    let reads = "reads the whole environment, which can hold credentials; read settings by name, or count it in READING_ALL";
    let mut expected = String::new();
    for (line, message) in [
        (2, passes_on),
        (4, reads),
        (6, passes_on),
        (7, passes_on),
        (9, passes_on),
        (16, passes_on),
        (19, reads),
        (20, reads),
        (22, passes_on),
    ] {
        writeln!(expected, "crates/larch-cli/src/starts.rs:{line}: {message}").expect("text");
    }
    TempRepo::command_from(repository.path())
        .args(["rule", "subprocess-via-runner"])
        .assert()
        .code(1)
        .stdout(expected)
        .stderr("");
}

#[test]
fn process_rule_rejects_direct_tokio_process_construction() {
    let repository = TempRepo::new();
    prepare_repository(&repository);
    repository.write(
        "crates/larch-core/src/direct.rs",
        b"use tokio::process::Command;\nfn run() { Command::new(\"git\"); }\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "subprocess-via-runner"])
        .assert()
        .code(1)
        .stdout("crates/larch-core/src/direct.rs:2: calls process Command::new; route through the shared runner\ncrates/larch-core/src/direct.rs:2: gives a program the caller's credentials; withhold them (without_credentials)\n")
        .stderr("");
}

#[test]
fn missing_process_suppression_reason_is_a_tool_error() {
    let repository = TempRepo::new();
    prepare_repository(&repository);
    repository.write(
        "crates/larch-lint/src/direct.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"git\"); } // lint-subprocess-via-runner: ok\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "subprocess-via-runner"])
        .assert()
        .code(2)
        .stdout("")
        .stderr("larch-lint: error: suppression lint-subprocess-via-runner lacks a reason\n");
}

#[test]
fn github_rule_rejects_raw_gh_but_allows_its_owner_and_reasoned_suppression() {
    let repository = TempRepo::new();
    prepare_repository(&repository);
    repository.write(
        "crates/larch-lint/src/direct.rs",
        b"use std::process::Command as ProcessCommand;\nfn run() { ProcessCommand::new(\"gh\").arg(\"issue\"); }\n",
    );
    repository.write(
        "crates/larch-lint/src/git/gh.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"gh\"); }\n",
    );
    repository.write(
        "crates/larch-lint/tests/fixture.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"gh\"); } // lint-gh-argv-literal: ok fixture asserts raw argv policy\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "gh-argv-literal"])
        .assert()
        .code(1)
        .stdout("crates/larch-lint/src/direct.rs:2: constructs a raw gh command; use the GitHub wrapper\n")
        .stderr("");
}

#[test]
fn missing_github_suppression_reason_is_a_tool_error() {
    let repository = TempRepo::new();
    prepare_repository(&repository);
    repository.write(
        "crates/larch-lint/src/direct.rs",
        b"use std::process::Command;\nfn run() { Command::new(\"gh\"); } // lint-gh-argv-literal: ok\n",
    );
    repository.commit_all();

    TempRepo::command_from(repository.path())
        .args(["rule", "gh-argv-literal"])
        .assert()
        .code(2)
        .stdout("")
        .stderr("larch-lint: error: suppression lint-gh-argv-literal lacks a reason\n");
}
