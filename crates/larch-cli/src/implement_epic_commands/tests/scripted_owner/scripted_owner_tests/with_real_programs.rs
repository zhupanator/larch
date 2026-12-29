//! The scripted owner with the installed git and with started CLIs, which are
//! scripts. These are integration tests in kind, and stay here because no
//! other test binary reaches this harness. Everything else about the owner is
//! tested with [`super::programs`]. Only these owners, and those
//! that hand on to a fixer, run the repo's checks before their first push
//! (#10053).
#[cfg(test)]
mod with_real_programs_tests {
    use super::super::{
        Owner, a_step_to_its_landing,
        first_job::{RETRIED, a_failing_panel, ready_by},
    };
    use larch_core::implement_epic::forge::ForgeKind;

    /// No fake proves that larch's clones, a reviewer's checkouts, the pushed fix
    /// and the clean-up fit together.
    #[test]
    fn a_scripted_owner_lands_its_step_on_github() {
        let _starts = larch_unit_test_starts::starting_programs();
        a_step_to_its_landing(Owner::real(ForgeKind::GitHub));
    }

    /// No fake proves that a CLI's own exit status and output reach the round, and
    /// that a judge finds its claims by its prompt.
    #[test]
    fn a_failed_call_is_made_again_on_gitlab() {
        let _starts = larch_unit_test_starts::starting_programs();
        a_failing_panel(&ready_by(Owner::real(ForgeKind::GitLab)), RETRIED);
    }
}
