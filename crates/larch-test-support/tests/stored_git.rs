//! The prepared repositories of `test_data/git/`, read without `git`.

use larch_adapters::GixRepository;
use larch_core::{RepositoryRead as _, Revision};
use larch_test_support::{GitRepository, StoredGit, TestWorkspace};

/// The lines of the manifest's section `title`.
fn section<'a>(manifest: &'a str, title: &str) -> Vec<&'a str> {
    manifest
        .lines()
        .skip_while(|line| *line != title)
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .map(str::trim)
        .collect()
}

#[test]
fn each_stored_repository_is_what_its_manifest_says() {
    for scenario in StoredGit::ALL {
        for part in scenario.parts() {
            let workspace = TestWorkspace::new().expect("workspace");
            let directory = workspace.root().join(part);
            scenario
                .unpack(part, &directory, workspace.root())
                .expect("unpack");
            let repository = GixRepository::open(&directory).expect("open");
            let refs = section(scenario.manifest(), &format!("{part}: refs"));
            assert!(!refs.is_empty(), "{} {part}", scenario.name());
            for line in refs {
                let (id, name) = line.split_once(' ').expect("a ref");
                assert_eq!(
                    repository
                        .resolve_revision(&Revision::new(name))
                        .expect(name)
                        .to_hex(),
                    id,
                    "{} {part} {name}",
                    scenario.name()
                );
            }
        }
    }
}

#[test]
fn a_remote_leads_to_the_workspace_of_its_test() {
    let workspace = TestWorkspace::new().expect("workspace");
    let clone = workspace.root().join("elsewhere");
    StoredGit::ReviewStack
        .unpack("clone", &clone, workspace.root())
        .expect("unpack");
    let config = std::fs::read_to_string(clone.join(".git/config")).expect("config");
    let url = format!("url = {}/served.git\n", workspace.root().display());
    assert!(config.contains(&url), "{config}");
}

#[test]
fn a_change_of_one_copy_stays_in_it() {
    let [one, other] =
        [(); 2].map(|()| GitRepository::stored(StoredGit::Refs).expect("repository"));
    one.write("tracked.txt", b"changed\n").expect("write");
    assert_eq!(
        std::fs::read(other.root().join("tracked.txt")).expect("read"),
        b"base\n"
    );
}
