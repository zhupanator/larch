//! Reading a file that may be absent, for code that then writes it.
//!
//! What is changed and written back must have been read. So these readers keep
//! apart what a default value mixes up: a file that isn't there is `None`, one
//! that is empty is empty, and one that can't be read is an error that names
//! it (#9945).

use std::{fs, io, path::Path};

/// The bytes of the file at `path`, `None` when there is none.
///
/// # Errors
/// Names a file that is there and can't be read, or is no regular file. The
/// read of a named pipe would wait for a writer.
pub fn read_optional_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let read = fs::metadata(path).and_then(|metadata| {
        if metadata.is_file() {
            fs::read(path)
        } else {
            Err(io::Error::other("not a regular file"))
        }
    });
    match read {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// The text of the file at `path`, `None` when there is none.
///
/// # Errors
/// Names a file that is there and can't be read, or isn't UTF-8.
pub fn read_optional_text(path: &Path) -> Result<Option<String>, String> {
    read_optional_bytes(path)?
        .map(|bytes| {
            String::from_utf8(bytes)
                .map_err(|_| format!("{}: the text is not valid UTF-8", path.display()))
        })
        .transpose()
}

/// Like [`read_optional_text`], with a replacement character for each byte
/// that isn't UTF-8.
///
/// # Errors
/// Names a file that is there and can't be read.
pub fn read_optional_lossy(path: &Path) -> Result<Option<String>, String> {
    Ok(read_optional_bytes(path)?.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::{read_optional_bytes, read_optional_lossy, read_optional_text};
    use std::fs;

    #[test]
    fn missing_empty_and_unreadable_stay_apart() {
        let root = tempfile::tempdir().expect("root");
        let path = root.path().join("ledger");
        assert_eq!(read_optional_bytes(&path), Ok(None));
        assert_eq!(read_optional_text(&path), Ok(None));
        assert_eq!(read_optional_lossy(&path), Ok(None));

        fs::write(&path, "").expect("empty");
        assert_eq!(read_optional_bytes(&path), Ok(Some(Vec::new())));
        assert_eq!(read_optional_text(&path), Ok(Some(String::new())));
        assert_eq!(read_optional_lossy(&path), Ok(Some(String::new())));

        fs::write(&path, b"a\xffb").expect("bytes");
        assert_eq!(read_optional_bytes(&path), Ok(Some(b"a\xffb".to_vec())));
        assert_eq!(read_optional_lossy(&path), Ok(Some("a\u{fffd}b".into())));
        let refused = read_optional_text(&path).expect_err("not UTF-8");
        assert!(refused.contains("ledger"), "{refused}");

        // A directory is there and can't be read as a file.
        for refused in [
            read_optional_bytes(root.path()).map(drop),
            read_optional_text(root.path()).map(drop),
            read_optional_lossy(root.path()).map(drop),
        ] {
            let refused = refused.expect_err("no file");
            assert!(refused.contains(&root.path().display().to_string()));
        }
    }
}
