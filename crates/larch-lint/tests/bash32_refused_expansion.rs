use crate::support;

use predicates::prelude::*;
use support::TempRepo;

const REFUSED: &str = concat!(
    "Prose with `${X:+\"$X\"}` is no command.\n",
    "```text\n${X:-$(pwd)}\n```\n",
    "```bash\n",
    "tool --root \"${ROOT:-$(pwd -P)}\" \\\n",
    "  --skill \"/<skill>\" \\\n",
    "  ${X:+--flag \"$X\"}\n",
    "```\n",
);

#[test]
fn rejects_refused_expansions_in_the_fences_agents_run() {
    let repository = TempRepo::new();
    for path in [
        "skills/example/SKILL.md",
        ".claude/skills/example/SKILL.md",
        "agents/example.md",
        "docs/example.md",
    ] {
        repository.write(path, REFUSED.as_bytes());
    }
    repository.write(
        "skills/fixed/SKILL.md",
        b"```bash\ntool --root \"${ROOT:-$PWD}\" --flag \"$X\"\n```\n",
    );
    repository.commit_all();

    let message = "Claude Code refuses to run a quoted string, $(...) or ${...} inside ${...} on Bash 3.2; see BASH_AUTHORING.md section 3";
    let expected: String = [
        ".claude/skills/example/SKILL.md",
        "agents/example.md",
        "skills/example/SKILL.md",
    ]
    .iter()
    .flat_map(|path| [6, 8].map(|line| format!("{path}:{line}: {message}\n")))
    .collect();
    TempRepo::command_from(repository.path())
        .args(["rule", "bash32-refused-expansion"])
        .assert()
        .failure()
        .stdout(predicate::eq(expected));
}
