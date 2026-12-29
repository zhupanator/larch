/// One line of the list: a test starts a program this often in the life of its
/// process, neither more nor less.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Row<'a> {
    pub test: &'a str,
    /// `-`, or the mode that the test gives to `starting_programs_when`.
    pub mode: &'a str,
    /// The last part of its path; `self` for the test executable.
    pub program: &'a str,
    pub least: u16,
    pub most: u16,
}

/// The rows of `list`: sorted, each with its five columns.
///
/// # Errors
/// The first line that isn't right, by its number.
pub fn rows(list: &str) -> Result<Vec<Row<'_>>, String> {
    let mut rows: Vec<Row<'_>> = Vec::new();
    for (index, line) in list.lines().enumerate() {
        if line.starts_with('#') {
            continue;
        }
        let wrong = |what: &str| format!("line {}: {what}: {line}", index + 1);
        let columns: Vec<&str> = line.split('\t').collect();
        let [test, mode, program, starts, reason] = columns[..] else {
            return Err(wrong("not five columns"));
        };
        let plain = |word: &str| {
            !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_:-.+".contains(c))
        };
        if ![test, mode, program].into_iter().all(plain) || program.len() > 63 {
            return Err(wrong("not a test, a mode and a program"));
        }
        // `3`, or `2-4` where the number isn't in the test's hands.
        let (least, most) = starts.split_once('-').unwrap_or((starts, starts));
        let number = |digits: &str| digits.parse().map_err(|_| wrong("not a number of starts"));
        let (least, most) = (number(least)?, number(most)?);
        if most == 0 || least > most || reason.trim().is_empty() {
            return Err(wrong("no start or no reason"));
        }
        let row = Row {
            test,
            mode,
            program,
            least,
            most,
        };
        if let Some(last) = rows.last()
            && (last.test, last.mode, last.program) >= (test, mode, program)
        {
            return Err(wrong("not sorted, or there twice"));
        }
        rows.push(row);
    }
    Ok(rows)
}

/// The pairs of a test and a mode, in the order of the list: the C side knows them
/// by their number.
pub fn groups<'a>(rows: &[Row<'a>]) -> Vec<(&'a str, &'a str)> {
    let mut groups: Vec<_> = rows.iter().map(|row| (row.test, row.mode)).collect();
    groups.dedup();
    groups
}
