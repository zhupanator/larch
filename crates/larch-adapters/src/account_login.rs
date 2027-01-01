//! Running one vendor's own login, and the private browser it needs.
//!
//! The vendor's session says what its command waits for; this module runs the
//! command under the account's own directory, hands each action to the
//! operator, and stops both when the login ends, however it ends. A link goes
//! to the operator's browser or terminal alone: never to an argument, an
//! environment, a log or a result.

use crate::{
    account_leftovers::LoginRecord,
    accounts::{check_settings, executable_identity, find_on_path},
    process::{SignInChild, capture_stream, spawn_sign_in, watch_for_answer, write_input},
    runtime::{ChildProcess as _, shutdown_child},
};
use larch_core::{
    ProcessCancellation, StdinHold,
    accounts::{
        AccountReading, AccountRole, AccountVendor, Operator, managed_launch,
        signin::{LINK_LIMIT, OperatorAction, PrivateLink, SignIn, SignInEvent, SignInFault},
    },
};
use std::{
    ffi::{OsStr, OsString},
    fmt, fs,
    io::{self, Read as _},
    path::{Path, PathBuf},
    pin::Pin,
    time::Duration,
};
use tokio::{
    io::{
        AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _,
        BufReader, Lines, Take,
    },
    time::{Instant, sleep, timeout, timeout_at},
};

/// How long the operator has for one login, with a single sign-on and further
/// checks of the vendor in it.
pub const LOGIN_TIMEOUT: Duration = Duration::from_mins(20);
/// How long a login may still complete once its browser is gone: the vendor's
/// command may be asking for the result.
const AFTER_BROWSER: Duration = Duration::from_secs(20);
const GRACE: Duration = Duration::from_secs(2);
/// How long a command must go on after it asked for the operator. One that
/// ends sooner waits for no one.
const WAITS: Duration = Duration::from_millis(500);
const TICK: Duration = Duration::from_millis(100);
const OUTPUT_BYTES: usize = 1024 * 1024;
const OUTPUT_LIMIT: u64 = OUTPUT_BYTES as u64;

/// Variables of the operator a login may need: where programs and temporary
/// files are, and how the network is reached.
const PASSED: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
];

/// Why a login failed. Its text holds nothing the vendor said.
#[derive(Debug)]
pub enum LoginFailure {
    /// The vendor's executable was replaced after it was checked.
    Updated,
    /// Another way to sign in is configured, which larch does not switch off.
    Settings(String),
    /// Something an earlier login left can't be cleared away.
    Leftover(String),
    Vendor(SignInFault),
    /// No supported browser: the terminal must give the operator the link.
    NoBrowser,
    BrowserClosed,
    TimedOut,
    Cancelled,
    Io(io::ErrorKind),
}

impl fmt::Display for LoginFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Updated => {
                formatter.write_str("the vendor's command was updated just now; try again")
            }
            Self::Settings(why) | Self::Leftover(why) => formatter.write_str(why),
            Self::Vendor(fault) => fault.fmt(formatter),
            Self::NoBrowser => formatter.write_str(
                "larch can open no private window of an installed browser; run larch-accounts in a terminal, which shows the link",
            ),
            Self::BrowserClosed => {
                formatter.write_str("the browser was closed before the sign-in was complete")
            }
            Self::TimedOut => formatter.write_str("the sign-in took too long"),
            Self::Cancelled => formatter.write_str("the sign-in was cancelled"),
            Self::Io(kind) => write!(formatter, "the sign-in could not be run: {kind}"),
        }
    }
}

impl std::error::Error for LoginFailure {}

impl From<io::Error> for LoginFailure {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

impl From<SignInFault> for LoginFailure {
    fn from(fault: SignInFault) -> Self {
        Self::Vendor(fault)
    }
}

/// An action put before the operator, for as long as the login needs it.
pub trait ActionUnderWay: Send {
    /// Whether the operator can no longer finish it.
    fn is_gone(&mut self) -> bool {
        false
    }

    /// End it. Its files go with the login's record.
    fn close(self: Box<Self>) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Puts a login's actions before the operator.
pub trait OperatorPort: Sync {
    /// Act on `action`; `record` keeps what that starts.
    ///
    /// # Errors
    ///
    /// Returns why the operator can't act.
    fn act(
        &self,
        action: &OperatorAction,
        record: &LoginRecord,
    ) -> Result<Box<dyn ActionUnderWay>, LoginFailure>;
}

/// A vendor's executable as it was found once, so that what was checked is
/// what runs.
#[derive(Clone, Debug)]
pub struct VendorExecutable {
    path: PathBuf,
    identity: String,
}

impl VendorExecutable {
    /// The executable of `vendor` on `path`.
    #[must_use]
    pub fn find(vendor: &dyn AccountVendor, path: &OsStr) -> Option<Self> {
        let path = find_on_path(vendor, path)?;
        let identity = executable_identity(&path).ok()?;
        Some(Self { path, identity })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn is_unchanged(&self) -> bool {
        executable_identity(&self.path).is_ok_and(|now| now == self.identity)
    }
}

/// One login to run.
#[derive(Clone, Copy)]
pub struct LoginRequest<'a> {
    pub vendors: &'a [&'static dyn AccountVendor],
    pub vendor: &'static dyn AccountVendor,
    pub executable: &'a VendorExecutable,
    /// The account's own directory, which is there already.
    pub home: &'a Path,
    pub user_home: &'a Path,
    pub variable: &'a (dyn Fn(&str) -> Option<OsString> + Sync),
    pub timeout: Duration,
}

impl LoginRequest<'_> {
    fn environment(
        &self,
        added: &[(&'static str, &'static str)],
        browser: Option<(&'static str, &BrowserRelay)>,
    ) -> Result<Vec<(OsString, OsString)>, LoginFailure> {
        let operator = Operator {
            home: self.user_home,
            variable: self.variable,
            is_file: &|path| path.is_file(),
        };
        let launch = managed_launch(self.vendors, self.vendor, self.home, operator, &[])
            .map_err(LoginFailure::Settings)?;
        let mut environment: Vec<(OsString, OsString)> = PASSED
            .iter()
            .filter(|name| !launch.remove.contains(name))
            .filter_map(|name| Some(((*name).into(), (self.variable)(name)?)))
            .collect();
        let mut set = |name: &str, value: OsString| {
            environment.retain(|(given, _)| given != name);
            environment.push((name.into(), value));
        };
        // The host reads its default directory differently when it is named.
        if self.vendor.role() == AccountRole::Host
            && self.home != self.vendor.default_home(self.user_home)
            && let Some(name) = self.vendor.home_variable()
        {
            set(name, self.home.as_os_str().to_owned());
        }
        for (name, value) in launch.set {
            set(name, value);
        }
        for (name, value) in added {
            set(name, (*value).into());
        }
        if let Some((name, relay)) = browser {
            set(name, relay.launcher().into_os_string());
        }
        Ok(environment)
    }
}

/// The browser a login command starts: it only leaves the link in a private
/// directory of this login.
struct BrowserRelay(PathBuf);

impl BrowserRelay {
    fn new(record: &LoginRecord) -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        let relay = Self(record.directory("link-")?);
        let launcher = relay.launcher();
        fs::write(
            &launcher,
            "#!/bin/sh\numask 077\ncd \"${0%/*}\" || exit 1\nprintf '%s\\n' \"$1\" > \"part.$$\" && mv \"part.$$\" \"link.$$\"\n",
        )?;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
        Ok(relay)
    }

    fn launcher(&self) -> PathBuf {
        self.0.join("browser")
    }

    /// The links left since the last look.
    fn links(&self) -> io::Result<Vec<String>> {
        let mut links = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with("link.") {
                // One byte over the limit, and the line's end, tell a link
                // that is too long to be taken.
                let most = u64::try_from(LINK_LIMIT).unwrap_or(u64::MAX) + 2;
                let mut link = Vec::new();
                fs::File::open(entry.path())?
                    .take(most)
                    .read_to_end(&mut link)?;
                links.push(String::from_utf8_lossy(&link).trim_end().to_owned());
                fs::remove_file(entry.path())?;
            }
        }
        Ok(links)
    }
}

/// Run one login to its end. Success says only that the vendor completed it:
/// the caller inspects who it is.
///
/// # Errors
///
/// Returns why it did not complete. Whatever it started has been stopped.
pub async fn sign_in(
    request: LoginRequest<'_>,
    operator: &dyn OperatorPort,
    record: &LoginRecord,
    cancellation: &dyn ProcessCancellation,
) -> Result<(), LoginFailure> {
    check_settings(request.vendor, request.home, &[], request.home)
        .map_err(LoginFailure::Settings)?;
    let mut sign_in = request.vendor.sign_in();
    record.clear().map_err(LoginFailure::Leftover)?;
    let relay = sign_in
        .browser_variable
        .map(|_| BrowserRelay::new(record))
        .transpose()?;
    let environment = request.environment(
        &sign_in.environment,
        sign_in.browser_variable.zip(relay.as_ref()),
    )?;
    let arguments: Vec<OsString> = sign_in.arguments.iter().map(OsString::from).collect();
    if !request.executable.is_unchanged() {
        return Err(LoginFailure::Updated);
    }
    let mut child = spawn_sign_in(
        request.executable.path(),
        &arguments,
        &environment,
        request.home,
        true,
    )?;
    let mut action = None;
    record.started(child.id())?;
    let ended = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(LoginFailure::Cancelled),
        () = sleep(request.timeout) => Err(LoginFailure::TimedOut),
        ended = drive(&mut child, &mut sign_in, relay.as_ref(), (operator, record), &mut action) => ended,
    };
    let stopped = shutdown_child(&mut child, GRACE).await;
    if let Some(action) = action {
        action.close().await?;
    }
    let cleared = record.clear();
    ended?;
    stopped?;
    cleared.map_err(LoginFailure::Leftover)
}

/// Ask the login of the request's directory who it is, or `None` when the
/// vendor's command can't be run to an end or its answer can't be trusted. It
/// calls no model.
pub async fn inspect(request: LoginRequest<'_>) -> Option<AccountReading> {
    let inspection = request.vendor.inspection();
    let (printed, success) = ask(
        request,
        &inspection.arguments,
        inspection.stdin,
        inspection.stdin_hold,
        inspection.timeout,
    )
    .await?;
    let reading = request.vendor.read_inspection(&printed);
    // A command may fail to say that no one is signed in, and never says by
    // a failure that someone is.
    (success || reading.signed_in != Some(true)).then_some(reading)
}

/// What a free command of the vendor prints under the request's directory,
/// and whether it succeeded. `None` for one that printed more than larch
/// reads, or did not end in time.
async fn ask(
    request: LoginRequest<'_>,
    arguments: &[&'static str],
    stdin: &str,
    stdin_hold: Option<StdinHold>,
    timeout: Duration,
) -> Option<(String, bool)> {
    let until = Instant::now() + timeout;
    let environment = request
        .environment(&[("NO_OPEN_BROWSER", "1")], None)
        .ok()?;
    let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
    if !request.executable.is_unchanged() {
        return None;
    }
    let mut child = spawn_sign_in(
        request.executable.path(),
        &arguments,
        &environment,
        request.home,
        true,
    )
    .ok()?;
    let (input, output, mut errors) = (
        child.stdin.take()?,
        child.stdout.take()?,
        child.stderr.take()?,
    );
    let drained = async {
        let _ = tokio::io::copy(&mut errors, &mut tokio::io::sink()).await;
        std::future::pending::<()>().await;
    };
    let answered = timeout_at(until, async {
        // Read, so that it never waits for a reader; what it says of errors
        // is not kept.
        let printed = tokio::select! {
            printed = converse(input, output, stdin, stdin_hold) => printed,
            () = drained => None,
        }?;
        let status = child.wait().await.ok()?;
        Some((
            String::from_utf8_lossy(&printed).into_owned(),
            status.success(),
        ))
    })
    .await;
    shutdown_child(&mut child, GRACE).await.ok()?;
    answered.ok()?
}

/// Write `stdin`, hold the input open as long as `hold` asks, and read what the
/// command prints to its end. `None` for more than larch reads.
async fn converse(
    input: impl AsyncWrite + Unpin,
    output: impl AsyncRead + Unpin,
    stdin: &str,
    hold: Option<StdinHold>,
) -> Option<Vec<u8>> {
    let (watch, answered) = watch_for_answer(hold);
    // One that answers without reading closes its input early.
    let talk = write_input(input, stdin.as_bytes().to_vec(), hold, answered);
    let read = capture_stream(
        output.take(OUTPUT_LIMIT + 1),
        OUTPUT_BYTES,
        watch,
        std::future::pending(),
    );
    tokio::pin!(read);
    // One that has said all it will needs no open input either.
    let printed = tokio::select! {
        biased;
        printed = &mut read => printed,
        _written = talk => read.await,
    };
    printed
        .ok()
        .filter(|printed| !printed.truncated)
        .map(|printed| printed.bytes)
}

type Reader<R> = Lines<BufReader<Take<R>>>;

fn reader<R: tokio::io::AsyncRead + Unpin>(stream: R) -> Reader<R> {
    BufReader::new(stream.take(OUTPUT_LIMIT)).lines()
}

async fn next_line<R: tokio::io::AsyncRead + Unpin>(reader: &mut Option<Reader<R>>) -> String {
    loop {
        match reader {
            None => std::future::pending().await,
            Some(lines) => match lines.next_line().await {
                Ok(Some(line)) => return line,
                Ok(None) | Err(_) => *reader = None,
            },
        }
    }
}

/// Put `asked` before the operator, for a command that still waits for it.
async fn dispatch(
    child: &mut SignInChild,
    asked: &OperatorAction,
    (operator, record): (&dyn OperatorPort, &LoginRecord),
) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
    if timeout(WAITS, child.wait()).await.is_ok() {
        return Err(LoginFailure::Vendor(SignInFault::Incomplete));
    }
    operator.act(asked, record)
}

/// Follow the login's own session to its end. It is complete only after the
/// operator was given what this very command asked for.
async fn drive(
    child: &mut SignInChild,
    sign_in: &mut SignIn,
    relay: Option<&BrowserRelay>,
    (operator, record): (&dyn OperatorPort, &LoginRecord),
    action: &mut Option<Box<dyn ActionUnderWay>>,
) -> Result<(), LoginFailure> {
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take().map(reader);
    let mut stderr = child.stderr.take().map(reader);
    let mut gone: Option<Instant> = None;
    let mut waiting: Vec<SignInEvent> = sign_in
        .session
        .begin()
        .into_iter()
        .map(SignInEvent::Send)
        .collect();
    loop {
        for event in std::mem::take(&mut waiting) {
            match event {
                SignInEvent::Send(line) => {
                    let input = stdin
                        .as_mut()
                        .ok_or(LoginFailure::Vendor(SignInFault::Incomplete))?;
                    input.write_all(format!("{line}\n").as_bytes()).await?;
                    input.flush().await?;
                }
                SignInEvent::Ask(asked) => {
                    *action = Some(dispatch(child, &asked, (operator, record)).await?);
                }
                SignInEvent::Completed if action.is_some() => return Ok(()),
                SignInEvent::Completed => {
                    return Err(LoginFailure::Vendor(SignInFault::Mismatched));
                }
            }
        }
        let mut exited = None;
        tokio::select! {
            biased;
            line = next_line(&mut stdout) => waiting = sign_in.session.line(&line)?,
            line = next_line(&mut stderr) => waiting = sign_in.session.aside(&line)?,
            status = child.wait() => exited = Some(status?),
            () = sleep(TICK) => {}
        }
        if let Some(relay) = relay {
            for link in relay.links()? {
                waiting.extend(sign_in.session.browser(&link)?);
            }
        }
        if let Some(status) = exited {
            // What it said last may still be unread.
            let until = Instant::now() + GRACE;
            while stdout.is_some() || stderr.is_some() {
                let events = tokio::select! {
                    line = next_line(&mut stdout) => sign_in.session.line(&line)?,
                    line = next_line(&mut stderr) => sign_in.session.aside(&line)?,
                    () = tokio::time::sleep_until(until) => break,
                };
                waiting.extend(events);
            }
            // Nobody can follow what it asked for last, and what it says of
            // a login no one was asked for is of an earlier one.
            let asks = |event: &SignInEvent| matches!(event, SignInEvent::Ask(_));
            if action.is_none() || waiting.iter().any(asks) {
                return Err(LoginFailure::Vendor(SignInFault::Incomplete));
            }
            if waiting.contains(&SignInEvent::Completed) {
                return Ok(());
            }
            return Ok(sign_in.session.ended(status.success())?);
        }
        if action.as_mut().is_some_and(|action| action.is_gone()) {
            let since = *gone.get_or_insert_with(Instant::now);
            if since.elapsed() > AFTER_BROWSER {
                return Err(LoginFailure::BrowserClosed);
            }
        }
    }
}

/// How a browser opens a private window in a profile of its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BrowserKind {
    Chromium,
    Firefox,
}

/// The browsers larch opens itself, by their executables.
const BROWSERS: &[(BrowserKind, &str)] = &[
    (
        BrowserKind::Chromium,
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    ),
    (
        BrowserKind::Firefox,
        "/Applications/Firefox.app/Contents/MacOS/firefox",
    ),
    (
        BrowserKind::Chromium,
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ),
    (
        BrowserKind::Chromium,
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    ),
    (
        BrowserKind::Chromium,
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ),
];

/// Opens each link in a new browser process, with a private window and a
/// profile that is deleted with it.
#[derive(Clone, Debug)]
pub struct PrivateBrowser {
    kind: BrowserKind,
    executable: PathBuf,
}

impl PrivateBrowser {
    /// The first supported browser of this machine.
    #[must_use]
    pub fn installed() -> Option<Self> {
        BROWSERS
            .iter()
            .map(|(kind, path)| (*kind, Path::new(path)))
            .find(|(_, path)| path.is_file())
            .map(|(kind, path)| Self {
                kind,
                executable: path.to_path_buf(),
            })
    }

    /// A browser of tests, which takes the arguments Chromium does.
    #[must_use]
    pub const fn scripted(executable: PathBuf) -> Self {
        Self {
            kind: BrowserKind::Chromium,
            executable,
        }
    }

    fn arguments(&self, profile: &Path, page: &Path) -> Vec<OsString> {
        let mut page_url = OsString::from("file://");
        page_url.push(page);
        match self.kind {
            BrowserKind::Chromium => {
                let mut directory = OsString::from("--user-data-dir=");
                directory.push(profile);
                vec![
                    directory,
                    "--incognito".into(),
                    "--no-first-run".into(),
                    "--no-default-browser-check".into(),
                    "--disable-sync".into(),
                    // Leaves the operator's Keychain alone.
                    "--use-mock-keychain".into(),
                    "--password-store=basic".into(),
                    page_url,
                ]
            }
            BrowserKind::Firefox => vec![
                "-no-remote".into(),
                "-profile".into(),
                profile.into(),
                "-private-window".into(),
                page_url,
            ],
        }
    }

    /// Open `link`. The browser reads it from a private file, since other
    /// users may read a process's arguments.
    fn open(&self, link: &PrivateLink, record: &LoginRecord) -> io::Result<OpenBrowser> {
        let directory = record.directory("browser-")?;
        let profile = directory.join("profile");
        fs::create_dir(&profile)?;
        let page = directory.join("sign-in.html");
        let address = link
            .expose()
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;");
        fs::write(
            &page,
            format!(
                "<!doctype html><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"><meta http-equiv=\"refresh\" content=\"0;url={address}\">\n"
            ),
        )?;
        let environment: Vec<(OsString, OsString)> = PASSED
            .iter()
            .filter_map(|name| Some(((*name).into(), std::env::var_os(name)?)))
            .collect();
        let arguments = self.arguments(&profile, &page);
        let child = spawn_sign_in(
            &self.executable,
            &arguments,
            &environment,
            &directory,
            false,
        )?;
        record.started(child.id())?;
        Ok(OpenBrowser(child))
    }
}

impl OperatorPort for PrivateBrowser {
    fn act(
        &self,
        action: &OperatorAction,
        record: &LoginRecord,
    ) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        match action {
            OperatorAction::PrivateBrowser(link) => Ok(Box::new(self.open(link, record)?)),
            OperatorAction::Instruction(_) => Ok(Box::new(Told)),
        }
    }
}

/// An action that leaves nothing to close.
pub struct Told;

impl ActionUnderWay for Told {}

struct OpenBrowser(SignInChild);

impl ActionUnderWay for OpenBrowser {
    fn is_gone(&mut self) -> bool {
        self.0.has_exited()
    }

    fn close(mut self: Box<Self>) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send>> {
        Box::pin(async move { shutdown_child(&mut self.0, GRACE).await.map(drop) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOLD: StdinHold = StdinHold {
        answer: 1,
        limit: Duration::from_secs(3),
    };

    /// What `converse` reads, and when it ended, from a command that takes its
    /// question, says each of `pieces` a tenth of a second after the last and
    /// ends with its input.
    async fn conversation(pieces: &[&str]) -> (Option<String>, Duration) {
        let longest = pieces.iter().map(|piece| piece.len()).max();
        let begun = Instant::now();
        let (input, mut asked) = tokio::io::duplex(64);
        let (mut said, output) = tokio::io::duplex(longest.unwrap_or(1));
        let command = async move {
            let mut question = [0_u8; 3];
            asked.read_exact(&mut question).await.expect("question");
            for piece in pieces {
                tokio::select! {
                    biased;
                    _ = asked.read(&mut question) => panic!("closed before {piece:?}"),
                    () = sleep(Duration::from_millis(100)) => {}
                }
                said.write_all(piece.as_bytes()).await.expect("answer");
            }
            let _end = asked.read(&mut question).await;
        };
        let (read, ()) = tokio::join!(converse(input, output, "ask", Some(HOLD)), command);
        let read = read.map(|read| String::from_utf8(read).expect("text"));
        (read, begun.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_command_is_let_go_at_its_answer() {
        let pieces = [
            "{\"id\":0,\"result\":{}}\n{\"method\":\"a\"}\n{\"id\":1,",
            "\"result\":{\"account\":null}}",
            "\n",
        ];
        let (read, ended) = conversation(&pieces).await;
        assert_eq!(read, Some(pieces.concat()));
        assert_eq!(ended, Duration::from_millis(300));
    }

    #[tokio::test(start_paused = true)]
    async fn a_command_without_an_answer_is_let_go_at_the_limit() {
        for pieces in [&[][..], &["{\"id\":0,\"result\":{}}\n"], &["{\"id\":1,\n"]] {
            let (read, ended) = conversation(pieces).await;
            assert_eq!(read, Some(pieces.concat()));
            assert_eq!(ended, HOLD.limit);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_command_that_says_too_much_is_not_waited_for() {
        let long = "x".repeat(OUTPUT_BYTES + 1);
        let (read, ended) = conversation(&[&long]).await;
        assert_eq!(read, None);
        assert_eq!(ended, Duration::from_millis(100));
        let (read, _) = conversation(&[&long[1..]]).await;
        assert_eq!(read.map(|read| read.len()), Some(OUTPUT_BYTES));
    }
}
