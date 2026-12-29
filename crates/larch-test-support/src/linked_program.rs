use std::{
    fs, io,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    path::Path,
};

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
/// When `built` is no executable file, `at` is that file itself, or the link
/// can't be made.
pub fn link_program(built: &Path, at: &Path) -> io::Result<()> {
    let refused = |why: &str| {
        let why = format!("{} {why}", built.display());
        Err(io::Error::new(io::ErrorKind::InvalidInput, why))
    };
    let program = fs::symlink_metadata(built)?;
    if !built.is_absolute() || !program.is_file() || program.permissions().mode() & 0o111 == 0 {
        return refused("is no absolute path of a program");
    }
    match fs::symlink_metadata(at) {
        Ok(own) if (own.dev(), own.ino()) == (program.dev(), program.ino()) => {
            return refused("would be removed for a link to itself");
        }
        Ok(_) => fs::remove_file(at)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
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
        let plain = root.path().join("plain");
        fs::write(&plain, "no program").expect("plain");
        for wrong in [at.as_path(), "relative".as_ref(), root.path(), &plain] {
            link_program(wrong, &root.path().join("other")).expect_err("no program");
        }

        // The built one is never removed for a link to itself.
        let folder = root.path().join("folder");
        std::os::unix::fs::symlink(root.path(), &folder).expect("folder link");
        for itself in [one.clone(), folder.join("one")] {
            link_program(&one, &itself).expect_err("itself");
        }
        assert_eq!(state(), before);
    }
}
