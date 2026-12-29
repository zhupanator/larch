#[cfg(test)]
mod publish_tests {
    use super::super::{publish_new, publish_with};
    use std::{
        fs, io,
        os::unix::fs::{MetadataExt as _, symlink},
        path::Path,
        sync::{
            Barrier,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    type Publish = dyn Fn(&Path, &Path) -> io::Result<()>;

    /// Check every way to publish, each in a folder of its own: as this system does
    /// it, and by the link after each kind of refusal of the rename.
    fn each_way(check: impl Fn(&Path, &Publish)) {
        let folder = tempfile::tempdir().expect("folder"); // lint-tempfile-dir: ok a disposable folder per test
        check(folder.path(), &publish_new);
        for refusal in [
            io::ErrorKind::Unsupported,
            io::ErrorKind::InvalidInput,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::Other,
        ] {
            let folder = tempfile::tempdir().expect("folder"); // lint-tempfile-dir: ok a disposable folder per test
            check(folder.path(), &move |written, path| {
                publish_with(written, path, |_, _| Err(refusal.into()))
            });
        }
    }

    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(folder)
            .expect("folder")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("name")
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_free_name_gets_the_written_file_itself() {
        each_way(|folder, publish| {
            let (written, path) = (folder.join("written"), folder.join("lock"));
            fs::write(&written, "line").expect("write");
            let inode = fs::metadata(&written).expect("metadata").ino();
            publish(&written, &path).expect("published");
            assert_eq!(fs::read_to_string(&path).expect("read"), "line");
            assert_eq!(fs::metadata(&path).expect("metadata").ino(), inode);
            assert_eq!(names(folder), ["lock"]);
        });
    }

    #[test]
    fn no_entry_of_any_kind_is_replaced() {
        each_way(|folder, publish| {
            let written = folder.join("written");
            fs::write(folder.join("file"), "first").expect("write");
            symlink("nowhere", folder.join("dangling")).expect("symlink");
            symlink("file", folder.join("link")).expect("symlink");
            fs::create_dir(folder.join("directory")).expect("directory");
            for name in ["file", "dangling", "link", "directory"] {
                fs::write(&written, "second").expect("write");
                let error = publish(&written, &folder.join(name)).expect_err(name);
                assert_eq!(error.kind(), io::ErrorKind::AlreadyExists, "{name}");
            }
            assert_eq!(names(folder), ["dangling", "directory", "file", "link"]);
            assert_eq!(
                fs::read_to_string(folder.join("file")).expect("read"),
                "first"
            );
            for (name, target) in [("dangling", "nowhere"), ("link", "file")] {
                assert_eq!(
                    fs::read_link(folder.join(name)).expect(name),
                    Path::new(target)
                );
            }
            assert!(folder.join("directory").is_dir());
        });
    }

    /// Without this the tests above would pass on links alone.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_local_volume_of_macos_takes_the_rename() {
        let folder = tempfile::tempdir().expect("folder"); // lint-tempfile-dir: ok a disposable folder per test
        let (written, path) = (folder.path().join("written"), folder.path().join("lock"));
        fs::write(&written, "line").expect("write");
        super::super::rename_new(&written, &path).expect("renamed");
        assert_eq!(names(folder.path()), ["lock"]);
        fs::write(&written, "second").expect("write");
        let error = super::super::rename_new(&written, &path).expect_err("there");
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(names(folder.path()), ["lock", "written"]);
        assert_eq!(fs::read_to_string(&path).expect("read"), "line");
    }

    #[test]
    fn of_many_writers_one_wins_and_no_reader_sees_a_part() {
        const WRITERS: usize = 8;
        let line = |writer: usize| writer.to_string().repeat(20_000);
        for round in 0..20 {
            let folder = tempfile::tempdir().expect("folder"); // lint-tempfile-dir: ok a disposable folder per test
            let path = folder.path().join("lock");
            let (start, ended) = (Barrier::new(WRITERS + 1), AtomicUsize::new(0));
            for writer in 0..WRITERS {
                fs::write(path.with_extension(writer.to_string()), line(writer)).expect("write");
            }
            let publish = |writer: usize| {
                let written = path.with_extension(writer.to_string());
                start.wait();
                // Links race the renames, as when a rename is refused to some.
                let published = if writer % 2 == round % 2 {
                    publish_new(&written, &path)
                } else {
                    publish_with(&written, &path, |_, _| Err(io::ErrorKind::Other.into()))
                };
                ended.fetch_add(1, Ordering::SeqCst);
                published
            };
            let (published, seen) = thread::scope(|scope| {
                let publish = &publish;
                let writers: Vec<_> = (0..WRITERS)
                    .map(|writer| scope.spawn(move || publish(writer)))
                    .collect();
                start.wait();
                let mut seen = Vec::new();
                while ended.load(Ordering::SeqCst) < WRITERS
                    && !writers.iter().all(thread::ScopedJoinHandle::is_finished)
                {
                    seen.extend(fs::read_to_string(&path));
                }
                let published: Vec<_> = writers
                    .into_iter()
                    .map(|writer| writer.join().expect("writer"))
                    .collect();
                (published, seen)
            });
            let winners: Vec<_> = (0..WRITERS).filter(|n| published[*n].is_ok()).collect();
            let [winner] = winners[..] else {
                panic!("{winners:?} won: {published:?}");
            };
            for error in published.into_iter().filter_map(Result::err) {
                assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            }
            let whole = line(winner);
            assert!(
                seen.iter().all(|text| *text == whole),
                "not the winner's line"
            );
            assert_eq!(fs::read_to_string(&path).expect("read"), whole);
            assert_eq!(names(folder.path()), ["lock"]);
        }
    }
}
