use super::{publish_new, publish_with};
use rustix::io::Errno;
use std::{
    fs, io,
    os::unix::fs::{MetadataExt as _, symlink},
    path::Path,
    sync::Barrier,
    thread,
};

/// Every way to publish: the system's rename, and the hard link after each
/// refusal of a file system or kernel without it.
fn each_way(check: impl Fn(&Path, &dyn Fn(&Path, &Path) -> io::Result<()>)) {
    let folder = tempfile::tempdir().expect("folder");
    check(folder.path(), &publish_new);
    for refusal in [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP] {
        let folder = tempfile::tempdir().expect("folder");
        check(folder.path(), &|written, path| {
            publish_with(written, path, |_, _| Err(refusal))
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

#[test]
fn another_error_is_no_reason_to_link() {
    let folder = tempfile::tempdir().expect("folder");
    let (written, path) = (folder.path().join("written"), folder.path().join("lock"));
    fs::write(&written, "line").expect("write");
    let error = publish_with(&written, &path, |_, _| Err(Errno::IO)).expect_err("an error");
    assert_eq!(error.raw_os_error(), Some(Errno::IO.raw_os_error()));
    assert_eq!(names(folder.path()), [""; 0]);
}

#[test]
fn of_many_writers_one_wins_and_no_reader_sees_a_part() {
    const WRITERS: usize = 8;
    let line = |writer: usize| writer.to_string().repeat(20_000);
    for round in 0..20 {
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("lock");
        let start = Barrier::new(WRITERS + 1);
        let winners: Vec<usize> = thread::scope(|scope| {
            let writers: Vec<_> = (0..WRITERS)
                .map(|writer| {
                    let (path, start, line) = (&path, &start, &line);
                    scope.spawn(move || {
                        let written = path.with_extension(writer.to_string());
                        fs::write(&written, line(writer)).expect("write");
                        start.wait();
                        // Writers whose file system has no such rename race the others.
                        let published = if writer % 2 == round % 2 {
                            publish_new(&written, path)
                        } else {
                            publish_with(&written, path, |_, _| Err(Errno::NOTSUP))
                        };
                        match published {
                            Ok(()) => Some(writer),
                            Err(error) => {
                                assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
                                None
                            }
                        }
                    })
                })
                .collect();
            start.wait();
            let seen = loop {
                if let Ok(seen) = fs::read_to_string(&path) {
                    break seen;
                }
            };
            assert!(
                (0..WRITERS).any(|writer| seen == line(writer)),
                "a part was seen"
            );
            writers
                .into_iter()
                .filter_map(|writer| writer.join().expect("writer"))
                .collect()
        });
        let [winner] = winners[..] else {
            panic!("{winners:?} won");
        };
        assert_eq!(fs::read_to_string(&path).expect("read"), line(winner));
        assert_eq!(names(folder.path()), ["lock"]);
    }
}
