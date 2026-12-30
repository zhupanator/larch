#[cfg(test)]
mod handback_tests {
    use super::super::*;

    #[test]
    fn worker_counts_match_their_files() {
        let findings = "## 1. blocking: a\nx\n## 2. not blocking: b\n## 3. blocking: c\n";
        let claim = WorkerClaim::Findings {
            blocking: 2,
            not_blocking: 1,
        };
        assert_eq!(check_worker(findings, claim), Ok(()));
        assert!(
            check_worker(
                findings,
                WorkerClaim::Findings {
                    blocking: 1,
                    not_blocking: 1
                }
            )
            .is_err()
        );
        assert_eq!(
            check_worker(
                "",
                WorkerClaim::Findings {
                    blocking: 0,
                    not_blocking: 0
                }
            ),
            Ok(())
        );
        assert!(check_worker("## 1. blocking: a\n## 1. blocking: b\n", claim).is_err());
        assert!(check_worker("## 1. maybe: a\n", claim).is_err());
        // #9363: a `## ` line with no `<n>. ` number is text.
        assert_eq!(
            check_worker(
                "## x. blocking: a\n## blocking\n",
                WorkerClaim::Findings {
                    blocking: 0,
                    not_blocking: 0
                }
            ),
            Ok(())
        );
    }
}
