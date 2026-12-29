//! Codex and Cursor of a reviewer call, answered in the test's process: no
//! program starts. What a CLI's process really gets is `spied_clis`' subject.

use larch_core::{
    ExternalProcessRunner, ProcessCancellation, ProcessFuture, ProcessOutput, ProcessRequest,
};
use larch_test_support::ProcessOutputBuilder;
use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    sync::Mutex,
};

/// What the fake Codex does beside its answer.
enum Codex {
    Answers,
    /// It makes this directory first.
    Makes(PathBuf),
    /// It exits 1 and says this.
    Fails(&'static str),
}

/// Both CLIs. Each Codex call notes its arguments, directory and input in
/// `<record>.args`, `.pwd` and `.stdin`, and answers `<record>.answer`; Cursor
/// prints `<record>.cursor.json`.
pub struct FakeClis {
    record: PathBuf,
    thread: &'static str,
    chat: &'static str,
    codex: Mutex<Codex>,
}

impl FakeClis {
    pub const fn new(record: PathBuf, thread: &'static str, chat: &'static str) -> Self {
        Self {
            record,
            thread,
            chat,
            codex: Mutex::new(Codex::Answers),
        }
    }

    fn codex_does(&self, codex: Codex) {
        *self.codex.lock().expect("codex") = codex;
    }

    pub fn codex_answers(&self) {
        self.codex_does(Codex::Answers);
    }

    /// Codex makes `directory`, then answers.
    pub fn codex_makes(&self, directory: PathBuf) {
        self.codex_does(Codex::Makes(directory));
    }

    pub fn codex_fails(&self, said: &'static str) {
        self.codex_does(Codex::Fails(said));
    }

    fn codex(&self, arguments: &[String], request: &ProcessRequest) -> ProcessOutput {
        match &*self.codex.lock().expect("codex") {
            Codex::Answers => {}
            Codex::Makes(directory) => fs::create_dir(directory).expect("directory"),
            Codex::Fails(said) => return ProcessOutputBuilder::failure(1).stderr(*said).build(),
        }
        let file = |kind: &str| self.record.with_extension(kind);
        let mut calls = fs::File::options()
            .create(true)
            .append(true)
            .open(file("args"))
            .expect("args");
        writeln!(calls, "{}", arguments.join(" ")).expect("args");
        let directory = fs::canonicalize(request.working_directory()).expect("directory");
        fs::write(file("pwd"), format!("{}\n", directory.display())).expect("pwd");
        fs::write(file("stdin"), request.stdin()).expect("stdin");
        let flag = arguments
            .iter()
            .position(|argument| argument == "--output-last-message")
            .expect("where the answer goes");
        fs::copy(file("answer"), Path::new(&arguments[flag + 1])).expect("answer");
        let thread = self.thread;
        let said = format!(
            r#"{{"type":"thread.started","thread_id":"{thread}"}}
{{"type":"turn.completed","usage":{{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}}}
"#
        );
        ProcessOutputBuilder::success().stdout(said).build()
    }

    fn cursor(&self, arguments: &[String]) -> ProcessOutput {
        let said = if arguments.get(1).is_some_and(|word| word == "create-chat") {
            format!("{}\n", self.chat).into_bytes()
        } else {
            fs::read(self.record.with_extension("cursor.json")).expect("Cursor's answer")
        };
        ProcessOutputBuilder::success().stdout(said).build()
    }
}

impl ExternalProcessRunner for FakeClis {
    fn run<'a>(
        &'a self,
        request: ProcessRequest,
        _: &'a dyn ProcessCancellation,
    ) -> ProcessFuture<'a> {
        assert!(request.has_given_environment_only(), "it inherits nothing");
        let words = request.arguments().iter();
        let arguments: Vec<_> = words
            .map(|word| word.to_str().expect("UTF-8").to_owned())
            .collect();
        let output = match request.program().executable().to_str() {
            Some("codex") => self.codex(&arguments, &request),
            Some("cursor") => self.cursor(&arguments),
            other => panic!("no fake {other:?} {arguments:?}"),
        };
        Box::pin(std::future::ready(Ok(output)))
    }
}
