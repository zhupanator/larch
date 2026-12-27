//! Signing in: what a vendor's own login asks of the operator and how it ends.
//!
//! Each vendor gives a [`SignIn`]: the command, and a [`SignInSession`] that
//! reads what the command says. The session names the action the operator must
//! take, tells when the login is complete, and refuses everything it did not
//! wait for. It starts nothing and opens nothing. The caller proves the
//! resulting identity by the vendor's inspection, never by this alone.

use std::{error::Error, fmt};
use url::{Host, Url};

/// The most bytes of a link larch takes.
pub const LINK_LIMIT: usize = 8 * 1024;

/// Where a link must send the browser when the operator has signed in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkReturn {
    /// To the command that waits on this machine, at `path`, by the address
    /// in the link's `parameter`.
    Loopback {
        parameter: &'static str,
        path: &'static str,
    },
    /// Nowhere: the command asks the vendor itself, and `parameter` says so.
    Named {
        parameter: &'static str,
        value: &'static str,
    },
}

/// One authorization page of a vendor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkRoute {
    pub host: &'static str,
    pub path: &'static str,
    pub returns: LinkReturn,
}

impl LinkRoute {
    fn admits(&self, link: &Url) -> bool {
        if link.host() != Some(Host::Domain(self.host)) || link.path() != self.path {
            return false;
        }
        let (parameter, expected): (_, &dyn Fn(&str) -> bool) = match &self.returns {
            LinkReturn::Loopback { parameter, path } => {
                (*parameter, &|value: &str| is_loopback(value, path))
            }
            LinkReturn::Named { parameter, value } => (*parameter, &|given: &str| given == *value),
        };
        let mut given = link
            .query_pairs()
            .filter(|(name, _)| name == parameter)
            .map(|(_, value)| value);
        given.next().is_some_and(|value| expected(&value)) && given.next().is_none()
    }
}

fn is_loopback(value: &str, path: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        url.scheme() == "http"
            && plain_authority(&url)
            && url.port().is_some()
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
            && url.path() == path
            && url.query().is_none()
    })
}

fn plain_authority(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
}

/// A checked link of one login. Private: only the operator's own browser or
/// terminal may be given it.
#[derive(Clone, Eq, PartialEq)]
pub struct PrivateLink(String);

impl PrivateLink {
    /// Check `text` against the vendor's `routes`.
    ///
    /// # Errors
    ///
    /// Returns [`SignInFault::Link`] for anything but one of them.
    pub fn parse(text: &str, routes: &[LinkRoute]) -> Result<Self, SignInFault> {
        if text.len() > LINK_LIMIT || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(SignInFault::Link);
        }
        let link = Url::parse(text).map_err(|_| SignInFault::Link)?;
        let plain = link.scheme() == "https" && plain_authority(&link) && link.port().is_none();
        if plain && routes.iter().any(|route| route.admits(&link)) {
            // As the parser read it, so that nothing else reads it otherwise.
            Ok(Self(link.into()))
        } else {
            Err(SignInFault::Link)
        }
    }

    /// The link itself, for the operator's browser or terminal alone.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PrivateLink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("PrivateLink(<private>)")
    }
}

/// What the operator must do for a login to go on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OperatorAction {
    /// Sign in at this link, in a private browser window of its own.
    PrivateBrowser(PrivateLink),
    /// Follow the vendor's own fixed instruction.
    Instruction(&'static str),
}

/// What a session makes of something the command said.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SignInEvent {
    /// Write this line to the command.
    Send(String),
    /// The operator must act.
    Ask(OperatorAction),
    /// The vendor says that this login is complete.
    Completed,
}

/// Why a login did not complete. Its text holds nothing the vendor said.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignInFault {
    /// The link is not one of the vendor's authorization pages, or returns
    /// somewhere else than to the waiting command.
    Link,
    /// The vendor asked for a second link in one login.
    Repeated,
    /// An answer or a completion belongs to another login.
    Mismatched,
    /// The vendor refused the login, or the operator ended it.
    Refused,
    /// The command ended before the login was complete.
    Incomplete,
}

impl SignInFault {
    /// The fault's word in results.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Link => "unexpected-link",
            Self::Repeated => "repeated-link",
            Self::Mismatched => "mismatched-answer",
            Self::Refused => "refused",
            Self::Incomplete => "incomplete",
        }
    }
}

impl fmt::Display for SignInFault {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Link => "the vendor gave a sign-in link larch does not know",
            Self::Repeated => "the vendor asked for a second sign-in",
            Self::Mismatched => "the vendor answered for another sign-in",
            Self::Refused => "the vendor did not accept the sign-in",
            Self::Incomplete => "the sign-in ended before it was complete",
        })
    }
}

impl Error for SignInFault {}

/// One login under way, as its vendor's protocol tells it.
pub trait SignInSession: fmt::Debug + Send {
    /// Lines to write as soon as the command runs.
    fn begin(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// The command wrote `line`.
    ///
    /// # Errors
    ///
    /// Returns why the login can't go on.
    fn line(&mut self, line: &str) -> Result<Vec<SignInEvent>, SignInFault>;

    /// The command wrote `line` to its standard error, which carries no
    /// protocol of its own unless the session says so.
    ///
    /// # Errors
    ///
    /// As [`Self::line`].
    fn aside(&mut self, _line: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        Ok(Vec::new())
    }

    /// The command gave `link` to the browser named by
    /// [`SignIn::browser_variable`].
    ///
    /// # Errors
    ///
    /// As [`Self::line`].
    fn browser(&mut self, _link: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        Err(SignInFault::Link)
    }

    /// The command ended, with success or not, before a
    /// [`SignInEvent::Completed`].
    ///
    /// # Errors
    ///
    /// Returns why that is no complete login.
    fn ended(&mut self, success: bool) -> Result<(), SignInFault>;
}

/// A vendor's own login command.
#[derive(Debug)]
pub struct SignIn {
    pub arguments: Vec<&'static str>,
    /// Variables the login needs besides those of a managed launch.
    pub environment: Vec<(&'static str, &'static str)>,
    /// The variable that names the browser the command starts, for a command
    /// that gives the right link to that browser alone.
    pub browser_variable: Option<&'static str>,
    /// What the operator is told to do, for a login by the vendor's own fixed
    /// instruction and no browser.
    pub instruction: Option<&'static str>,
    pub session: Box<dyn SignInSession>,
}

/// Where a [`LinkSession`] takes its link from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkSource {
    /// From the browser the command starts. What it prints is ignored.
    Browser,
    /// From what the command prints.
    Output,
}

/// A login that gives one link and ends when the operator has used it.
#[derive(Debug)]
pub struct LinkSession {
    source: LinkSource,
    routes: &'static [LinkRoute],
    asked: Option<PrivateLink>,
}

impl LinkSession {
    #[must_use]
    pub const fn new(source: LinkSource, routes: &'static [LinkRoute]) -> Self {
        Self {
            source,
            routes,
            asked: None,
        }
    }

    fn ask(&mut self, text: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        let link = PrivateLink::parse(text, self.routes)?;
        match &self.asked {
            Some(asked) if *asked == link => Ok(Vec::new()),
            Some(_) => Err(SignInFault::Repeated),
            None => {
                self.asked = Some(link.clone());
                Ok(vec![SignInEvent::Ask(OperatorAction::PrivateBrowser(link))])
            }
        }
    }
}

impl SignInSession for LinkSession {
    fn line(&mut self, line: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        if self.source == LinkSource::Browser {
            return Ok(Vec::new());
        }
        let address = line.split_whitespace().find(|word| word.contains("://"));
        address.map_or_else(|| Ok(Vec::new()), |address| self.ask(address))
    }

    fn aside(&mut self, line: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        // Commands that print their link differ in which stream has it.
        self.line(line)
    }

    fn browser(&mut self, link: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        match self.source {
            LinkSource::Browser => self.ask(link),
            LinkSource::Output => Err(SignInFault::Link),
        }
    }

    fn ended(&mut self, success: bool) -> Result<(), SignInFault> {
        // A command that ends well without asking has signed no one in now:
        // it may only have found an earlier login.
        match (&self.asked, success) {
            (Some(_), true) => Ok(()),
            (Some(_), false) => Err(SignInFault::Refused),
            (None, _) => Err(SignInFault::Incomplete),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROUTES: &[LinkRoute] = &[
        LinkRoute {
            host: "login.example",
            path: "/authorize",
            returns: LinkReturn::Loopback {
                parameter: "redirect_uri",
                path: "/callback",
            },
        },
        LinkRoute {
            host: "deep.example",
            path: "/login",
            returns: LinkReturn::Named {
                parameter: "target",
                value: "cli",
            },
        },
    ];
    const GOOD: &str =
        "https://login.example/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A4100%2Fcallback";

    #[test]
    fn takes_only_the_vendors_own_pages() {
        for good in [GOOD, "https://deep.example/login?target=cli&x=1"] {
            let link = PrivateLink::parse(good, ROUTES).expect(good);
            assert_eq!(link.expose(), good);
            assert_eq!(format!("{link:?}"), "PrivateLink(<private>)");
        }
        for bad in [
            "",
            "javascript:alert(1)",
            "http://login.example/authorize?redirect_uri=http://localhost:1/callback",
            "https://login.example.evil/authorize?redirect_uri=http://localhost:1/callback",
            "https://a@login.example/authorize?redirect_uri=http://localhost:1/callback",
            "https://login.example:8443/authorize?redirect_uri=http://localhost:1/callback",
            "https://login.example/other?redirect_uri=http://localhost:1/callback",
            "https://login.example/authorize",
            "https://login.example/authorize?redirect_uri=https://vendor.example/code",
            "https://login.example/authorize?redirect_uri=http://localhost/callback",
            "https://login.example/authorize?redirect_uri=http://localhost:1/other",
            "https://login.example/authorize?redirect_uri=http://localhost.evil:1/callback",
            "https://login.example/authorize?redirect_uri=http://localhost:1/callback&redirect_uri=http://x:1/callback",
            "https://deep.example/login?target=web",
            "https://login.example/authorize?redirect_uri=http://localhost:1/callback x",
        ] {
            assert_eq!(
                PrivateLink::parse(bad, ROUTES),
                Err(SignInFault::Link),
                "{bad}"
            );
        }
        let long = format!("{GOOD}&x={}", "a".repeat(LINK_LIMIT));
        assert_eq!(PrivateLink::parse(&long, ROUTES), Err(SignInFault::Link));
    }

    #[test]
    fn a_browser_session_ignores_what_is_printed() {
        let mut session = LinkSession::new(LinkSource::Browser, ROUTES);
        assert_eq!(session.line("visit https://evil.example/code"), Ok(vec![]));
        assert_eq!(session.ended(true), Err(SignInFault::Incomplete));
        assert_eq!(session.browser(GOOD).expect("asked").len(), 1);
        assert_eq!(session.browser(GOOD), Ok(vec![]), "the same link again");
        assert_eq!(
            session.browser(&format!("{GOOD}&state=other")),
            Err(SignInFault::Repeated)
        );
        assert_eq!(session.ended(false), Err(SignInFault::Refused));
        assert_eq!(session.ended(true), Ok(()));
    }

    #[test]
    fn an_output_session_takes_its_link_from_a_line() {
        let mut session = LinkSession::new(LinkSource::Output, ROUTES);
        assert_eq!(session.line("Starting"), Ok(vec![]));
        assert_eq!(session.browser(GOOD), Err(SignInFault::Link));
        assert!(matches!(
            session.line(&format!("go to this link: {GOOD}")).as_deref(),
            Ok([SignInEvent::Ask(OperatorAction::PrivateBrowser(_))])
        ));
        assert_eq!(
            session.line("https://evil.example/"),
            Err(SignInFault::Link)
        );
    }
}
