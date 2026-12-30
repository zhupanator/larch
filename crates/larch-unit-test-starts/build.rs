//! Compile the guard with the lists as its table.

#[path = "src/list.rs"]
mod list;

use std::{env, fmt::Write as _, fs, path::Path};

/// The lists, in the order of the numbers of their groups.
const LISTS: [&str; 2] = ["starts.tsv", "probes.tsv"];

fn main() {
    let texts = LISTS.map(|name| {
        println!("cargo:rerun-if-changed={name}");
        fs::read_to_string(name).unwrap_or_else(|error| panic!("{name}: {error}"))
    });
    println!("cargo:rerun-if-changed=src/list.rs");
    println!("cargo:rerun-if-changed=src/guard.c");
    let (mut groups, mut rows, mut before) = (String::new(), String::new(), 0);
    let (mut group_count, mut row_count) = (0, 0);
    for (name, text) in LISTS.iter().zip(&texts) {
        let found = list::rows(text).unwrap_or_else(|error| panic!("{name}, {error}"));
        let pairs = list::groups(&found);
        for (test, mode) in &pairs {
            let mode = if *mode == "-" {
                String::new()
            } else {
                format!(" ({mode})")
            };
            let _ = writeln!(groups, "  \"{test}{mode}\",");
        }
        for row in &found {
            let at = pairs.iter().position(|pair| *pair == (row.test, row.mode));
            let group = before + at.expect("its group") + 1;
            let _ = writeln!(
                rows,
                "  {{{group}, \"{}\", {}, {}}},",
                row.program, row.least, row.most
            );
        }
        before += pairs.len();
        group_count += pairs.len();
        row_count += found.len();
    }
    let table = format!(
        "#define GROUPS {group_count}\n#define ROWS {row_count}\n\
         static const char *const groups[GROUPS + 1] = {{\n{groups}}};\n\
         static const struct row {{ int group; const char *program; int least, most; }} rows[ROWS + 1] = {{\n{rows}}};\n"
    );
    println!("cargo:rerun-if-changed=files.tsv");
    println!("cargo:rerun-if-changed=src/files.c");
    println!("cargo:rerun-if-changed=src/files.h");
    let files =
        fs::read_to_string("files.tsv").unwrap_or_else(|error| panic!("files.tsv: {error}"));
    let files = list::file_rows(&files).unwrap_or_else(|error| panic!("files.tsv, {error}"));
    let mut table = table;
    let _ = writeln!(
        table,
        "#define FILE_ROWS {}\nstatic const struct file_row {{ const char *test; int opens, changes; }} file_rows[FILE_ROWS + 1] = {{",
        files.len()
    );
    for (test, opens, changes) in files {
        let _ = writeln!(table, "  {{\"{test}\", {opens}, {changes}}},");
    }
    table.push_str("};\n");
    let out = env::var("OUT_DIR").expect("OUT_DIR");
    fs::write(Path::new(&out).join("table.h"), table).expect("table.h");
    cc::Build::new()
        .files(["src/guard.c", "src/files.c"])
        .include("src")
        .include(&out)
        .warnings_into_errors(true)
        // No code of the executable asks for a function of it by a name of its own.
        .link_lib_modifier("+whole-archive")
        .compile("larch_unit_test_starts");
}
