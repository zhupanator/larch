//! The recovery steps of a release: undo its draft, or put back its tag.

use larch_adapters::{GitRef, TagMutationRequest, github::RepoSlug};
use larch_core::ReleaseSourceCommit;

use crate::{
    release_common::{ProductionReleaseServices, release_tag},
    release_publish::sole_remote_commit,
};

const STABLE: &str = "refs/heads/stable";

trait Services {
    /// Whether the tag's Release is a draft, when there is one.
    fn release_is_draft(&self, tag: &str) -> Result<Option<bool>, String>;
    /// Delete the draft Release, then the remote tag.
    fn delete_draft_and_tag(&self, tag: &str) -> Result<(), String>;
    fn local_tag_exists(&self, tag: &str) -> Result<bool, String>;
    fn delete_local_tag(&self, tag: &str) -> Result<(), String>;
    fn stable_commit(&self) -> Result<Option<String>, String>;
    fn tag_commit(&self, tag: &str) -> Result<Option<String>, String>;
    fn fetch(&self, commit: &str) -> Result<(), String>;
    fn push(&self, refspec: &str) -> Result<(), String>;
}

/// The repository that `origin` names, so that a Release and its tag are
/// always those of one repository.
fn repository(services: &ProductionReleaseServices) -> Result<RepoSlug, String> {
    let name = services.origin_repo()?;
    let (owner, repo) = name
        .split_once('/')
        .ok_or("origin names no owner/repo repository")?;
    RepoSlug::parse(owner, repo).map_err(|error| error.to_string())
}

impl Services for ProductionReleaseServices {
    fn release_is_draft(&self, tag: &str) -> Result<Option<bool>, String> {
        self.remove_unfinished_assets(&repository(self)?, tag)?;
        self.release_operations(
            |operations, repo| {
                self.runtime
                    .block_on(operations.release_for_tag(&repo, tag))
            },
            &repository(self)?,
        )
        .map(|release| release.map(|release| release.is_draft()))
        .map_err(|error| error.to_string())
    }

    fn delete_draft_and_tag(&self, tag: &str) -> Result<(), String> {
        let repo = repository(self)?;
        self.release_operations(
            |operations, repo| {
                self.runtime.block_on(async {
                    let release = operations
                        .release_for_tag(&repo, tag)
                        .await
                        .map_err(|error| error.to_string())?
                        .ok_or("the Release is gone")?;
                    operations
                        .roll_back_draft(&repo, &release)
                        .await
                        .map_err(|error| error.to_string())
                })
            },
            &repo,
        )
    }

    fn local_tag_exists(&self, tag: &str) -> Result<bool, String> {
        crate::release_stage::local_tag(&self.repository, tag).map(|commit| commit.is_some())
    }

    fn delete_local_tag(&self, tag: &str) -> Result<(), String> {
        let request = TagMutationRequest::Delete {
            name: GitRef::new(tag).map_err(|error| error.to_string())?,
        };
        self.runtime
            .block_on(self.git_cli().tag_mutation(request, &self.cancellation))
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    fn stable_commit(&self) -> Result<Option<String>, String> {
        sole_remote_commit(&self.origin_refs(&[STABLE.to_owned()])?, STABLE)
    }

    fn tag_commit(&self, tag: &str) -> Result<Option<String>, String> {
        self.origin_tag(tag)
    }

    fn fetch(&self, commit: &str) -> Result<(), String> {
        self.fetch_origin_commit(commit)
    }

    fn push(&self, refspec: &str) -> Result<(), String> {
        self.push_origin_ref(refspec)
    }
}

fn checked_tag(version: &str) -> Result<String, String> {
    release_tag(version).ok_or_else(|| "the version is not MAJOR.MINOR.PATCH".to_owned())
}

/// Delete an unpublished release: its draft, its remote tag, its local tag.
pub fn roll_back_draft(version: &str) -> Result<(), String> {
    println!("{}", roll_back(&production()?, version)?);
    Ok(())
}

/// Print the commits that the remote `stable` branch and the release tag name.
pub fn pin_state(version: &str) -> Result<(), String> {
    println!("{}", pins(&production()?, version)?);
    Ok(())
}

/// Put a missing release tag back at `commit`.
pub fn restore_tag(version: &str, commit: &str) -> Result<(), String> {
    println!("{}", restore(&production()?, version, commit)?);
    Ok(())
}

fn production() -> Result<ProductionReleaseServices, String> {
    ProductionReleaseServices::new()
}

fn roll_back(services: &impl Services, version: &str) -> Result<String, String> {
    let tag = checked_tag(version)?;
    match services.release_is_draft(&tag)? {
        Some(true) => {}
        Some(false) => return Err(format!("refusing: {tag} is not a draft")),
        None => return Err(format!("refusing: {tag} has no Release")),
    }
    services.delete_draft_and_tag(&tag).map_err(|error| {
        format!("the draft {tag} and its remote tag were not both deleted: {error}")
    })?;
    let local = services.local_tag_exists(&tag)?;
    if local {
        services.delete_local_tag(&tag)?;
    }
    Ok(format!("ROLLED_BACK={tag}\nLOCAL_TAG_DELETED={local}"))
}

fn pins(services: &impl Services, version: &str) -> Result<String, String> {
    let tag = checked_tag(version)?;
    let pin = services
        .stable_commit()?
        .ok_or("the remote has no stable branch")?;
    let named = services.tag_commit(&tag)?;
    Ok(format!(
        "PIN_OID={pin}\nTAG_OID={}",
        named.as_deref().unwrap_or("missing")
    ))
}

fn restore(services: &impl Services, version: &str, commit: &str) -> Result<String, String> {
    let tag = checked_tag(version)?;
    let commit = ReleaseSourceCommit::parse(commit).map_err(|error| error.to_string())?;
    let commit = commit.as_str();
    if let Some(named) = services.tag_commit(&tag)? {
        return Err(format!("refusing: {tag} is there and names {named}"));
    }
    services.fetch(commit)?;
    services.push(&format!("{commit}:refs/tags/{tag}"))?;
    Ok(format!("TAG_RESTORED={commit}"))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::{Services, pins, restore, roll_back};

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    #[derive(Default)]
    struct Fake {
        draft: Option<bool>,
        local: bool,
        stable: Option<String>,
        tag: Option<String>,
        /// The call that fails.
        fails: &'static str,
        calls: RefCell<Vec<String>>,
    }

    impl Fake {
        fn call(&self, name: &str, with: &str) -> Result<(), String> {
            if name == self.fails {
                return Err(format!("{name} failed"));
            }
            self.calls.borrow_mut().push(format!("{name} {with}"));
            Ok(())
        }
    }

    impl Services for Fake {
        fn release_is_draft(&self, _tag: &str) -> Result<Option<bool>, String> {
            Ok(self.draft)
        }
        fn delete_draft_and_tag(&self, tag: &str) -> Result<(), String> {
            self.call("delete", tag)
        }
        fn local_tag_exists(&self, _tag: &str) -> Result<bool, String> {
            Ok(self.local)
        }
        fn delete_local_tag(&self, tag: &str) -> Result<(), String> {
            self.call("local", tag)
        }
        fn stable_commit(&self) -> Result<Option<String>, String> {
            self.call("stable", "").map(|()| self.stable.clone())
        }
        fn tag_commit(&self, tag: &str) -> Result<Option<String>, String> {
            self.call("tag", tag).map(|()| self.tag.clone())
        }
        fn fetch(&self, commit: &str) -> Result<(), String> {
            self.call("fetch", commit)
        }
        fn push(&self, refspec: &str) -> Result<(), String> {
            self.call("push", refspec)
        }
    }

    #[test]
    fn only_a_draft_is_rolled_back() {
        for local in [true, false] {
            let fake = Fake {
                draft: Some(true),
                local,
                ..Fake::default()
            };
            assert_eq!(
                roll_back(&fake, "1.2.3"),
                Ok(format!("ROLLED_BACK=v1.2.3\nLOCAL_TAG_DELETED={local}"))
            );
            assert_eq!(fake.calls.borrow().len(), 1 + usize::from(local));
        }
        for draft in [Some(false), None] {
            let fake = Fake {
                draft,
                ..Fake::default()
            };
            assert!(roll_back(&fake, "1.2.3").unwrap_err().contains("refusing"));
            assert!(fake.calls.borrow().is_empty());
        }
        for fails in ["delete", "local"] {
            let fake = Fake {
                draft: Some(true),
                local: true,
                fails,
                ..Fake::default()
            };
            assert!(roll_back(&fake, "1.2.3").is_err(), "{fails}");
        }
        assert!(roll_back(&Fake::default(), "").is_err());
    }

    #[test]
    fn the_pin_and_a_missing_tag_are_printed() {
        let mut fake = Fake {
            stable: Some(COMMIT.to_owned()),
            ..Fake::default()
        };
        assert_eq!(
            pins(&fake, "1.2.3"),
            Ok(format!("PIN_OID={COMMIT}\nTAG_OID=missing"))
        );
        fake.tag = Some(COMMIT.to_owned());
        assert_eq!(
            pins(&fake, "1.2.3"),
            Ok(format!("PIN_OID={COMMIT}\nTAG_OID={COMMIT}"))
        );
        for fails in ["stable", "tag"] {
            fake.fails = fails;
            assert_eq!(pins(&fake, "1.2.3"), Err(format!("{fails} failed")));
        }
        assert!(pins(&Fake::default(), "1.2.3").is_err());
    }

    #[test]
    fn a_missing_tag_is_put_back() {
        let fake = Fake::default();
        assert_eq!(
            restore(&fake, "1.2.3", COMMIT),
            Ok(format!("TAG_RESTORED={COMMIT}"))
        );
        assert_eq!(
            fake.calls.borrow().last(),
            Some(&format!("push {COMMIT}:refs/tags/v1.2.3"))
        );
        let there = Fake {
            tag: Some(COMMIT.to_owned()),
            ..Fake::default()
        };
        assert!(restore(&there, "1.2.3", COMMIT).is_err());
        for fails in ["tag", "fetch", "push"] {
            let fake = Fake {
                fails,
                ..Fake::default()
            };
            assert_eq!(
                restore(&fake, "1.2.3", COMMIT),
                Err(format!("{fails} failed"))
            );
        }
        for commit in ["", "stable", &COMMIT[..12]] {
            assert!(restore(&fake, "1.2.3", commit).is_err(), "{commit}");
        }
    }
}
