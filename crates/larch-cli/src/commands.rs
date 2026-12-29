//! Programs that larch starts without its process runner, since a caller names them, the
//! terminal is theirs, or they outlive larch.

use std::{
    io,
    process::{Command, ExitStatus, Output},
};

#[cfg(test)]
pub use given::{answered, answering, printed, words};

/// What a test answers for `command`, which then isn't started: nothing outside one.
#[cfg(not(test))]
pub const fn answered(_command: &Command) -> Option<io::Result<Output>> {
    None
}

/// As [`Command::output`].
///
/// # Errors
/// The program can't be started.
pub fn output(command: &mut Command) -> io::Result<Output> {
    answered(command).unwrap_or_else(|| command.output())
}

/// As [`Command::status`].
///
/// # Errors
/// The program can't be started.
pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    answered(command).map_or_else(|| command.status(), |answer| Ok(answer?.status))
}

#[cfg(test)]
mod given {
    use super::{Command, ExitStatus, Output, io};
    use std::{cell::RefCell, os::unix::process::ExitStatusExt as _, rc::Rc};

    type Answers = Rc<dyn Fn(&Command) -> io::Result<Output>>;

    thread_local! {
        static ANSWERS: RefCell<Option<Answers>> = const { RefCell::new(None) };
    }

    pub fn answered(command: &Command) -> Option<io::Result<Output>> {
        let answers = ANSWERS.with_borrow(Clone::clone)?;
        Some(answers(command))
    }

    /// `call`, on whose thread `answers` stands for each program. It panics with the
    /// words of one that it doesn't expect.
    pub fn answering<T>(
        answers: impl Fn(&Command) -> io::Result<Output> + 'static,
        call: impl FnOnce() -> T,
    ) -> T {
        struct Before(Option<Answers>);
        impl Drop for Before {
            fn drop(&mut self) {
                ANSWERS.set(self.0.take());
            }
        }
        let _before = Before(ANSWERS.replace(Some(Rc::new(answers))));
        call()
    }

    /// A program that prints `text` and exits with `code`.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "an answer may be that it can't start"
    )]
    pub fn printed(code: i32, text: &str) -> io::Result<Output> {
        Ok(Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: text.as_bytes().to_owned(),
            stderr: Vec::new(),
        })
    }

    /// The program and its arguments.
    pub fn words(command: &Command) -> Vec<String> {
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|word| word.to_str().expect("text").to_owned())
            .collect()
    }
}
