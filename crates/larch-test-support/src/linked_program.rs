use std::{fs, io, path::Path};

/// Install the program `built` at `at` as a symbolic link, in the place of what
/// is there.
///
/// macOS checks an executable file when it first runs, by its size, and the
/// test build of larch takes seconds. A copy is a new file. A hard link is
/// no way out: making one changes the file, so macOS checks the built program
/// again under all its names. A symbolic link leaves it alone.
///
/// Never write to `at` afterwards: that would write the program Cargo built.
/// Remove the link first, as this does.
///
/// # Errors
/// When `built` is no regular file, or the link can't be made.
pub fn link_program(built: &Path, at: &Path) -> io::Result<()> {
    if !built.is_absolute() || !fs::symlink_metadata(built)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is no absolute path of a program", built.display()),
        ));
    }
    match fs::remove_file(at) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    std::os::unix::fs::symlink(built, at)
}

#[cfg(test)]
mod tests {
    use super::link_program;
    use std::{
        fs,
        os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    };

    #[test]
    fn a_linked_program_is_replaced_without_changing_the_built_one() {
        let root = tempfile::tempdir().expect("root");
        let [one, two, at] = ["one", "two", "at"].map(|name| root.path().join(name));
        for built in [&one, &two] {
            fs::write(built, built.display().to_string()).expect("built");
            fs::set_permissions(built, fs::Permissions::from_mode(0o755)).expect("mode");
        }
        let state = || {
            [&one, &two].map(|built| {
                let meta = fs::metadata(built).expect("built");
                let changed = (meta.ctime(), meta.ctime_nsec());
                (fs::read(built).expect("built"), meta.ino(), changed)
            })
        };
        let before = state();

        // In the place of nothing, of a link, and of a file.
        link_program(&one, &at).expect("link");
        link_program(&two, &at).expect("link");
        assert_eq!(fs::read_link(&at).expect("link"), two);
        fs::remove_file(&at).expect("remove");
        fs::write(&at, "own").expect("own file");
        link_program(&one, &at).expect("link");
        assert_eq!(fs::read_link(&at).expect("link"), one);

        // Neither one was written, or changed so that macOS checks it again.
        assert_eq!(state(), before);
        for wrong in [at.as_path(), "relative".as_ref(), root.path()] {
            link_program(wrong, &root.path().join("other")).expect_err("no program");
        }
    }
}
