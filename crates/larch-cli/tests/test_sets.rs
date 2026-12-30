//! Which run each test of this executable is in (`docs/validate.md`).

use larch_test_support::{listed_tests, wrong_marks};

#[test]
fn each_marked_test_is_one_of_this_executable() {
    let wrong = wrong_marks("larch-cli/integration", &listed_tests(&[]));
    assert_eq!(wrong, [""; 0], "test-sets.tsv: ignored, or no test");
}
