//! What a command takes from its process: arguments, environment, folder,
//! input and output.
//!
//! A command module that imports [`env`], [`stdin`], [`stdout`], [`stderr`] and the print
//! macros from here, not from `std`, can run in a test's own process: [`tests`]
//! passes it all of them. Outside the tests every name here is the one of `std`.

#[cfg(not(test))]
pub use std::{
    env, eprint, eprintln,
    io::{stderr, stdin, stdout},
    print, println,
};

#[cfg(test)]
pub use tests::{env, nested_output, stderr, stdin, stdout};

/// Run `command`, which starts another larch, to its end.
///
/// # Errors
/// The program can't be started.
#[cfg(not(test))]
pub fn nested_output(command: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    command.output() // lint-subprocess-via-runner: ok the caller's typed seam made the command
}
#[cfg(test)]
macro_rules! scoped_print {
    ($($text:tt)*) => { $crate::process_scope::tests::print(&format!($($text)*)) };
}
#[cfg(test)]
macro_rules! scoped_println {
    () => { $crate::process_scope::tests::print("\n") };
    ($($text:tt)*) => { $crate::process_scope::tests::print(&(format!($($text)*) + "\n")) };
}
#[cfg(test)]
macro_rules! scoped_eprint {
    ($($text:tt)*) => { $crate::process_scope::tests::eprint(&format!($($text)*)) };
}
#[cfg(test)]
macro_rules! scoped_eprintln {
    () => { $crate::process_scope::tests::eprint("\n") };
    ($($text:tt)*) => { $crate::process_scope::tests::eprint(&(format!($($text)*) + "\n")) };
}
#[cfg(test)]
pub(crate) use {
    scoped_eprint as eprint, scoped_eprintln as eprintln, scoped_print as print,
    scoped_println as println,
};

#[cfg(test)]
pub mod tests;
