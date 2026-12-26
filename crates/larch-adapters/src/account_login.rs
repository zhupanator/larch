//! Running one vendor's own login, and the private browser it needs.
//!
//! The vendor's session says what its command waits for; this module runs the
//! command under the account's own directory, hands each action to the
//! operator, and stops both when the login ends, however it ends. A link goes
//! to the operator's browser or terminal alone: never to an argument, an
//! environment, a log or a result.

use crate::{
    accounts::{check_settings, find_on_path},
    process::{SignInChild, spawn_sign_in},
    runtime::{ChildProcess as _, shutdown_child},
};
use larch_core::{
    ProcessCancellation,
    accounts::{
        AccountCapability, AccountReading, AccountRole, AccountVendor, Operator, managed_launch,
        signin::{OperatorAction, PrivateLink, SignIn, SignInEvent, SignInFault},
    },
};
use std::{
    ffi::OsString,
    fmt, fs, io,
    path::{Path, PathBuf},
    pin::Pin,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader, Lines, Take},
    time::{Instant, sleep, timeout_at},
};

/// How long the operator has for one login, with a single sign-on and further
/// checks of the vendor in it.
pub const LOGIN_TIMEOUT: Duration = Duration::from_mins(20);
/// How long a login may still complete once its browser is gone: the vendor's
/// command may be asking for the result.
const AFTER_BROWSER: Duration = Duration::from_secs(20);
const GRACE: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(100);
const OUTPUT_LIMIT: u64 = 1024 * 1024;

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
    /// The vendor's executable is not on the operator's path.
    NotInstalled,
    /// Another way to sign in is configured, which larch does not switch off.
    Settings(String),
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
            Self::NotInstalled => formatter.write_str("the vendor's command is not installed"),
            Self::Settings(why) => formatter.write_str(why),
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

    /// End it and leave nothing of it.
    fn close(self: Box<Self>) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Puts a login's actions before the operator.
pub trait OperatorPort: Sync {
    /// # Errors
    ///
    /// Returns why the operator can't act.
    fn act(&self, action: &OperatorAction) -> Result<Box<dyn ActionUnderWay>, LoginFailure>;
}

/// One login to run.
#[derive(Clone, Copy)]
pub struct LoginRequest<'a> {
    pub vendors: &'a [&'static dyn AccountVendor],
    pub vendor: &'static dyn AccountVendor,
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
struct BrowserRelay(TempDir);

impl BrowserRelay {
    fn new() -> io::Result<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        let relay = Self(private_directory("larch-link-")?);
        let launcher = relay.launcher();
        fs::write(
            &launcher,
            "#!/bin/sh\numask 077\ncd \"${0%/*}\" || exit 1\nprintf '%s\\n' \"$1\" > \"part.$$\" && mv \"part.$$\" \"link.$$\"\n",
        )?;
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700))?;
        Ok(relay)
    }

    fn launcher(&self) -> PathBuf {
        self.0.path().join("browser")
    }

    /// The links left since the last look.
    fn links(&self) -> io::Result<Vec<String>> {
        let mut links = Vec::new();
        for entry in fs::read_dir(self.0.path())? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with("link.") {
                links.push(fs::read_to_string(entry.path())?.trim_end().to_owned());
                fs::remove_file(entry.path())?;
            }
        }
        Ok(links)
    }
}

fn private_directory(prefix: &str) -> io::Result<TempDir> {
    use std::os::unix::fs::PermissionsExt as _;
    tempfile::Builder::new()
        .prefix(prefix)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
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
    cancellation: &dyn ProcessCancellation,
) -> Result<(), LoginFailure> {
    let path = (request.variable)("PATH").unwrap_or_default();
    let executable = find_on_path(request.vendor, &path).ok_or(LoginFailure::NotInstalled)?;
    check_settings(request.vendor, request.home, &[], request.home)
        .map_err(LoginFailure::Settings)?;
    let mut sign_in = request.vendor.sign_in();
    let relay = sign_in
        .browser_variable
        .map(|_| BrowserRelay::new())
        .transpose()?;
    let environment = request.environment(
        &sign_in.environment,
        sign_in.browser_variable.zip(relay.as_ref()),
    )?;
    let arguments: Vec<OsString> = sign_in.arguments.iter().map(OsString::from).collect();
    let mut child = spawn_sign_in(&executable, &arguments, &environment, request.home, true)?;
    let mut action = None;
    let ended = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(LoginFailure::Cancelled),
        () = sleep(request.timeout) => Err(LoginFailure::TimedOut),
        ended = drive(&mut child, &mut sign_in, relay.as_ref(), operator, &mut action) => ended,
    };
    let stopped = shutdown_child(&mut child, GRACE).await;
    if let Some(action) = action {
        action.close().await?;
    }
    ended?;
    stopped?;
    Ok(())
}

/// Ask the login of the request's directory who it is, or `None` when the
/// vendor's command can't be run to an end. It calls no model.
pub async fn inspect(request: LoginRequest<'_>) -> Option<AccountReading> {
    let inspection = request.vendor.inspection();
    let printed = ask(
        request,
        &inspection.arguments,
        inspection.stdin,
        inspection.stdin_open,
        inspection.timeout,
    )
    .await?;
    Some(request.vendor.read_inspection(&printed))
}

/// Whether the installed executable keeps a login where a managed launch
/// tells it to, asked in two made-up directories.
///
/// # Errors
///
/// Returns when those can't be made.
pub async fn uses_store(request: LoginRequest<'_>) -> io::Result<bool> {
    let Some(capability) = request.vendor.capability() else {
        return Ok(true);
    };
    let mut readings = Vec::new();
    for with_sample in [true, false] {
        let home = private_directory("larch-store-")?;
        if with_sample {
            let sample = home.path().join(capability.sample_path);
            fs::create_dir_all(sample.parent().unwrap_or_else(|| home.path()))?;
            fs::write(&sample, &capability.sample)?;
        }
        let asked = LoginRequest {
            home: home.path(),
            ..request
        };
        let printed = ask(
            asked,
            &capability.arguments,
            "",
            Duration::ZERO,
            capability.timeout,
        )
        .await;
        let Some(printed) = printed else {
            return Ok(false);
        };
        readings.push(request.vendor.read_inspection(&printed));
    }
    Ok(AccountCapability::proved_by(&readings[0], &readings[1]))
}

/// What a free command of the vendor prints under the request's directory.
async fn ask(
    request: LoginRequest<'_>,
    arguments: &[&'static str],
    stdin: &str,
    stdin_open: Duration,
    timeout: Duration,
) -> Option<String> {
    let path = (request.variable)("PATH").unwrap_or_default();
    let executable = find_on_path(request.vendor, &path)?;
    let environment = request
        .environment(&[("NO_OPEN_BROWSER", "1")], None)
        .ok()?;
    let arguments: Vec<OsString> = arguments.iter().map(OsString::from).collect();
    let mut child =
        spawn_sign_in(&executable, &arguments, &environment, request.home, true).ok()?;
    let (mut input, output, errors) = (
        child.stdin.take()?,
        child.stdout.take()?,
        child.stderr.take()?,
    );
    let talk = async {
        // One that answers without reading closes its input early.
        let _ = input.write_all(stdin.as_bytes()).await;
        let _ = input.flush().await;
        sleep(stdin_open).await;
        drop(input);
    };
    let read = async {
        let mut printed = Vec::new();
        let read = output.take(OUTPUT_LIMIT).read_to_end(&mut printed).await;
        read.map(|_| printed)
    };
    // Read, so that it never waits for a reader; what it says is not kept.
    let drained = async {
        let mut said = Vec::new();
        errors.take(OUTPUT_LIMIT).read_to_end(&mut said).await
    };
    let printed = timeout_at(Instant::now() + timeout, async {
        let ((), printed, _) = tokio::join!(talk, read, drained);
        printed
    })
    .await;
    shutdown_child(&mut child, GRACE).await.ok()?;
    Some(String::from_utf8_lossy(&printed.ok()?.ok()?).into_owned())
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

async fn drive(
    child: &mut SignInChild,
    sign_in: &mut SignIn,
    relay: Option<&BrowserRelay>,
    operator: &dyn OperatorPort,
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
                SignInEvent::Ask(asked) => *action = Some(operator.act(&asked)?),
                SignInEvent::Completed => return Ok(()),
            }
        }
        let mut exited = None;
        tokio::select! {
            biased;
            line = next_line(&mut stdout) => waiting = sign_in.session.line(&line)?,
            line = next_line(&mut stderr) => waiting = sign_in.session.line(&line)?,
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
                let line = tokio::select! {
                    line = next_line(&mut stdout) => line,
                    line = next_line(&mut stderr) => line,
                    () = tokio::time::sleep_until(until) => break,
                };
                if sign_in
                    .session
                    .line(&line)?
                    .contains(&SignInEvent::Completed)
                {
                    return Ok(());
                }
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
    fn open(&self, link: &PrivateLink) -> io::Result<OpenBrowser> {
        let directory = private_directory("larch-browser-")?;
        let profile = directory.path().join("profile");
        fs::create_dir(&profile)?;
        let page = directory.path().join("sign-in.html");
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
            directory.path(),
            false,
        )?;
        Ok(OpenBrowser { child, directory })
    }
}

impl OperatorPort for PrivateBrowser {
    fn act(&self, action: &OperatorAction) -> Result<Box<dyn ActionUnderWay>, LoginFailure> {
        match action {
            OperatorAction::PrivateBrowser(link) => Ok(Box::new(self.open(link)?)),
            OperatorAction::Instruction(_) => Ok(Box::new(Told)),
        }
    }
}

/// An action that leaves nothing to close.
pub struct Told;

impl ActionUnderWay for Told {}

struct OpenBrowser {
    child: SignInChild,
    directory: TempDir,
}

impl ActionUnderWay for OpenBrowser {
    fn is_gone(&mut self) -> bool {
        self.child.has_exited()
    }

    fn close(self: Box<Self>) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send>> {
        let Self {
            mut child,
            directory,
        } = *self;
        Box::pin(async move {
            let stopped = shutdown_child(&mut child, GRACE).await;
            let path = directory.keep();
            // A helper of the browser may write its last file while we delete.
            let until = Instant::now() + GRACE;
            while let Err(error) = fs::remove_dir_all(&path) {
                if error.kind() == io::ErrorKind::NotFound {
                    break;
                }
                if timeout_at(until, sleep(TICK)).await.is_err() {
                    return Err(error);
                }
            }
            stopped.map(drop)
        })
    }
}
