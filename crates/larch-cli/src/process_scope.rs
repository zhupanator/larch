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
pub use tests::{env, stderr, stdin, stdout};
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
    ($($text:tt)*) => { $crate::process_scope::tests::eprint(&(format!($($text)*) + "\n")) };
}
#[cfg(test)]
pub(crate) use {
    scoped_eprint as eprint, scoped_eprintln as eprintln, scoped_print as print,
    scoped_println as println,
};

#[cfg(test)]
pub mod tests;
