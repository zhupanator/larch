//! Recovery-path porcelain filtering contracts.

use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt as _, sync::Barrier};

use larch_core::{
    RecoveryPorcelainInputs, compute_recovery_paths, load_digest_map, parse_porcelain_z,
    rel_under_tmp, replace_file, resolve_tmpdir_path, sha256_file, tmpdir_rel_in_repo, write_bytes_atomic,
    write_digest_map,
};
use tempfile::TempDir;

/// Writers of one file at once (#9998).
#[test]
fn every_writer_of_one_file_at_once_succeeds() {
    const WRITERS: usize = 8;
    for write in [replace_file, write_bytes_atomic] {
        let root = TempDir::new().expect("temp");
        let target = root.path().join("record");
        let texts: Vec<String> = (0..WRITERS)
            .map(|writer| format!("{writer}\n").repeat(5_000))
            .collect();
        let barrier = Barrier::new(WRITERS);
        std::thread::scope(|scope| {
            for text in &texts {
                scope.spawn(|| {
                    barrier.wait();
                    for _ in 0..20 {
                        write(&target, text.as_bytes()).expect("a write");
                        let now = fs::read_to_string(&target).expect("the target");
                        assert!(texts.contains(&now), "a partial text");
                    }
                });
            }
        });
        let names: Vec<_> = fs::read_dir(root.path())
            .expect("directory")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["record"]);
    }
}

/// The temporary file's name is no longer than the target's may be.
#[test]
fn a_file_with_the_longest_name_is_replaced() {
    let root = TempDir::new().expect("temp");
    let target = root.path().join("n".repeat(255));
    for (write, text) in [(replace_file as fn(&_, &_) -> _, "one"), (write_bytes_atomic, "two")] {
        write(&target, text.as_bytes()).expect("a write");
        assert_eq!(fs::read_to_string(&target).expect("the target"), text);
    }
}

#[test]
fn a_replaced_file_has_an_ordinary_mode_and_a_failed_write_leaves_nothing() {
    let root = TempDir::new().expect("temp");
    let plain = root.path().join("plain");
    fs::write(&plain, "").expect("plain");
    let mode = |path: &std::path::Path| fs::metadata(path).expect("metadata").permissions().mode();
    let directory = root.path().join("directory");
    for write in [replace_file, write_bytes_atomic] {
        let target = root.path().join("record");
        write(&target, b"text").expect("write");
        assert_eq!(mode(&target), mode(&plain));
        fs::remove_file(&target).expect("remove");
        fs::create_dir_all(&directory).expect("directory");
        write(&directory, b"text").expect_err("a directory");
        assert_eq!(fs::read_dir(root.path()).expect("directory").count(), 2);
    }
}

#[test]
fn resolve_tmpdir_path_rebases_absolute_outside_tmpdir() {
    let root = TempDir::new().expect("temp");
    let tmp = root.path().join("impl");
    fs::create_dir_all(&tmp).expect("tmpdir");
    let resolved = resolve_tmpdir_path(&tmp, "/elsewhere/step2-out.nul", "default.nul");
    assert_eq!(resolved, tmp.join("elsewhere/step2-out.nul"));
}

#[test]
fn empty_candidates_write_empty_nul_file() {
    let root = TempDir::new().expect("temp");
    let repo = root.path().join("repo");
    let tmp = root.path().join("tmp");
    fs::create_dir_all(&repo).expect("repo");
    fs::create_dir_all(&tmp).expect("tmp");
    let pre = tmp.join("pre.nul");
    let post = tmp.join("post.nul");
    let digests = tmp.join("digests.txt");
    let out = tmp.join("out.nul");
    write_bytes_atomic(&pre, b"").expect("pre");
    write_bytes_atomic(&post, b"").expect("post");
    fs::write(&digests, "").expect("digests");
    let ok = compute_recovery_paths(
        &repo,
        &tmp,
        &RecoveryPorcelainInputs {
            prelaunch_porcelain: pre,
            postlaunch_porcelain: post,
            prelaunch_digests: digests,
        },
        &out,
    )
    .expect("compute");
    assert!(!ok);
    assert_eq!(fs::read(&out).expect("out"), b"");
}

#[test]
fn rename_source_is_parsed_as_delete() {
    let root = TempDir::new().expect("temp");
    let path = root.path().join("p.nul");
    write_bytes_atomic(&path, b"R  new.txt\0old.txt\0").expect("write");
    let parsed = parse_porcelain_z(&path);
    assert!(parsed.paths.contains("old.txt"));
    assert!(
        parsed
            .tuples
            .contains(&("D ".to_owned(), "old.txt".to_owned()))
    );
}

#[test]
fn resolve_tmpdir_path_keeps_relative_and_inside_absolute() {
    let root = TempDir::new().expect("temp");
    let tmp = root.path().join("impl");
    fs::create_dir_all(&tmp).expect("tmpdir");
    assert_eq!(
        resolve_tmpdir_path(&tmp, "", "default.nul"),
        tmp.join("default.nul")
    );
    assert_eq!(
        resolve_tmpdir_path(&tmp, "nested/out.nul", "default.nul"),
        tmp.join("nested/out.nul")
    );
    let inside = tmp.join("inside.nul");
    assert_eq!(
        resolve_tmpdir_path(&tmp, inside.to_str().expect("utf8"), "default.nul"),
        inside
    );
}

#[test]
fn digest_map_round_trip_and_sha() {
    let root = TempDir::new().expect("temp");
    let repo = root.path().join("repo");
    fs::create_dir_all(&repo).expect("repo");
    fs::write(repo.join("a.txt"), b"abc").expect("file");
    let digests_path = root.path().join("digests.txt");
    let mut digests = BTreeMap::new();
    digests.insert("a.txt".to_owned(), sha256_file(&repo, "a.txt"));
    write_digest_map(&digests_path, &digests).expect("write");
    let loaded = load_digest_map(&digests_path);
    assert_eq!(loaded.get("a.txt"), digests.get("a.txt"));
    assert_eq!(sha256_file(&repo, "missing.txt"), "missing");
}

#[test]
fn tmpdir_rel_and_under_tmp_helpers() {
    let root = TempDir::new().expect("temp");
    let repo = root.path().join("repo");
    let tmp = repo.join(".tmp");
    fs::create_dir_all(&tmp).expect("tmpdir");
    let rel = tmpdir_rel_in_repo(&repo, &tmp).expect("rel");
    assert_eq!(rel, ".tmp");
    assert!(rel_under_tmp(".tmp/noise", Some(".tmp")));
    assert!(rel_under_tmp(".tmp", Some(".tmp")));
    assert!(!rel_under_tmp("outside", Some(".tmp")));
    assert!(!rel_under_tmp("outside", None));
}
