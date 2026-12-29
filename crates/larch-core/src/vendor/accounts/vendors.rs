//! The account adapters of the vendors larch ships with.

use super::signin::{
    LinkReturn, LinkRoute, LinkSession, LinkSource, OperatorAction, PrivateLink, SignIn,
    SignInEvent, SignInFault, SignInSession,
};
use super::{
    AccountCapability, AccountIdentity, AccountInspection, AccountReading, AccountRole,
    AccountRoute, AccountVendor, CLAUDE_CONFIG_DIR_ENV, Operator, OptionSettings,
};
use crate::{StdinHold, config::env};
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

const INSPECTION_TIMEOUT: Duration = Duration::from_secs(20);

/// The server answers in well under a second, and drops what it has not
/// answered when its input ends.
const CODEX_ACCOUNT_READ: StdinHold = StdinHold {
    answer: 1,
    limit: Duration::from_secs(3),
};

/// The variable that makes Cursor keep its login in its home.
pub const CURSOR_CREDENTIAL_STORE_ENV: &str = "AGENT_CLI_CREDENTIAL_STORE";
/// Its value for the file store.
pub const CURSOR_FILE_STORE: &str = "file";

/// Claude Code, which larch runs under.
#[derive(Debug)]
pub struct ClaudeAccounts;
/// Codex.
#[derive(Debug)]
pub struct CodexAccounts;
/// Cursor's agent.
#[derive(Debug)]
pub struct CursorAccounts;

/// The name an operator knows a login by, with its team and plan where the
/// vendor gives them.
fn described(name: Option<String>, team: Option<String>, plan: Option<String>) -> Option<String> {
    let plan = plan.map(|plan| format!("{plan} plan"));
    name.map(|name| {
        let parts: Vec<String> = [Some(name), team, plan].into_iter().flatten().collect();
        parts.join(", ")
    })
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)?
        .as_str()
        .filter(|text| !text.is_empty())
        .map(ToOwned::to_owned)
}

/// A vendor's identifier, which some report as a number.
fn identifier(value: &Value, key: &str) -> Option<String> {
    text(value, key).or_else(|| value.get(key)?.as_i64().map(|number| number.to_string()))
}

const CLAUDE_RETURN: LinkReturn = LinkReturn::Loopback {
    parameter: "redirect_uri",
    path: "/callback",
};
const CLAUDE_PAGES: &[LinkRoute] = &[
    LinkRoute {
        host: "claude.com",
        path: "/cai/oauth/authorize",
        returns: CLAUDE_RETURN,
    },
    LinkRoute {
        host: "claude.ai",
        path: "/oauth/authorize",
        returns: CLAUDE_RETURN,
    },
];
const CODEX_PAGES: &[LinkRoute] = &[LinkRoute {
    host: "auth.openai.com",
    path: "/oauth/authorize",
    returns: LinkReturn::Loopback {
        parameter: "redirect_uri",
        path: "/auth/callback",
    },
}];
const CURSOR_PAGES: &[LinkRoute] = &[LinkRoute {
    host: "cursor.com",
    path: "/loginDeepControl",
    returns: LinkReturn::Named {
        parameter: "redirectTarget",
        value: "cli",
    },
}];

/// The requests larch starts Codex's app server and a login of it by.
const CODEX_INITIALIZE_REQUEST: i64 = 0;
const CODEX_LOGIN_REQUEST: i64 = 1;

/// One login through Codex's app server. It takes the answer to its own
/// request and the completion of the login that answer named, and no other.
#[derive(Debug, Default)]
struct CodexSignIn {
    initialized: bool,
    login: Option<String>,
}

impl CodexSignIn {
    /// The server took the initialization, so the login may start.
    fn initialized(&mut self, answer: &Value) -> Result<Vec<SignInEvent>, SignInFault> {
        if self.initialized {
            return Err(SignInFault::Repeated);
        }
        if !answer.get("result").is_some_and(Value::is_object) {
            return Err(SignInFault::Refused);
        }
        self.initialized = true;
        Ok([
            r#"{"method":"initialized"}"#,
            r#"{"id":1,"method":"account/login/start","params":{"type":"chatgpt"}}"#,
        ]
        .map(|line| SignInEvent::Send(line.to_owned()))
        .into())
    }
}

impl SignInSession for CodexSignIn {
    fn begin(&mut self) -> Vec<String> {
        vec![r#"{"id":0,"method":"initialize","params":{"clientInfo":{"name":"larch","title":null,"version":"0"}}}"#.to_owned()]
    }

    fn line(&mut self, line: &str) -> Result<Vec<SignInEvent>, SignInFault> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return Ok(Vec::new());
        };
        let method = message.get("method").and_then(Value::as_str);
        if method == Some("account/login/completed") {
            let given = message.get("params").ok_or(SignInFault::Mismatched)?;
            if self.login.is_none() || text(given, "loginId") != self.login {
                return Err(SignInFault::Mismatched);
            }
            return if given.get("success").and_then(Value::as_bool) == Some(true) {
                Ok(vec![SignInEvent::Completed])
            } else {
                Err(SignInFault::Refused)
            };
        }
        let answers = message.get("result").or_else(|| message.get("error"));
        if method.is_some() || answers.is_none() {
            return Ok(Vec::new());
        }
        match message.get("id").and_then(Value::as_i64) {
            Some(CODEX_INITIALIZE_REQUEST) => return self.initialized(&message),
            Some(CODEX_LOGIN_REQUEST) if self.initialized => {}
            _ => return Err(SignInFault::Mismatched),
        }
        if self.login.is_some() {
            return Err(SignInFault::Repeated);
        }
        let answer = message.get("result").ok_or(SignInFault::Refused)?;
        if text(answer, "type").as_deref() != Some("chatgpt") {
            return Err(SignInFault::Mismatched);
        }
        let address = text(answer, "authUrl").ok_or(SignInFault::Link)?;
        let page = PrivateLink::parse(&address, CODEX_PAGES)?;
        self.login = Some(text(answer, "loginId").ok_or(SignInFault::Mismatched)?);
        Ok(vec![SignInEvent::Ask(OperatorAction::PrivateBrowser(page))])
    }

    fn ended(&mut self, _success: bool) -> Result<(), SignInFault> {
        // The server says itself when a login is complete.
        Err(SignInFault::Incomplete)
    }
}

impl AccountVendor for ClaudeAccounts {
    fn key(&self) -> &'static str {
        "claude"
    }

    fn display_name(&self) -> &'static str {
        "Claude"
    }

    fn role(&self) -> AccountRole {
        AccountRole::Host
    }

    fn executables(&self) -> &'static [&'static str] {
        &["claude"]
    }

    fn home_variable(&self) -> Option<&'static str> {
        Some(CLAUDE_CONFIG_DIR_ENV)
    }

    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.join(".claude")
    }

    fn credential_file(&self, _home: &Path) -> Option<PathBuf> {
        // macOS keeps this login in the Keychain, so a file proves nothing.
        None
    }

    fn stored_route(&self, _credential: &[u8]) -> AccountRoute {
        AccountRoute::Unknown
    }

    fn metered(&self, _route: AccountRoute) -> bool {
        // larch prices every Claude call at list prices.
        true
    }

    fn excluded_environment(&self) -> &'static [&'static str] {
        &[
            env::ANTHROPIC_API_KEY,
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AWS_API_KEY",
            "CLAUDE_CODE_OAUTH_REFRESH_TOKEN",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "CLAUDE_CODE_USE_ANTHROPIC_AWS",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_FOUNDRY",
            "CLAUDE_CODE_USE_VERTEX",
        ]
    }

    fn key_variables(&self) -> &'static [&'static str] {
        &[env::ANTHROPIC_API_KEY]
    }

    fn refused_arguments(&self) -> &'static [&'static str] {
        &[]
    }

    fn settings_files(&self, home: &Path, directories: &[&Path]) -> Vec<PathBuf> {
        let mut files = vec![
            home.join("settings.json"),
            home.join("remote-settings.json"),
            PathBuf::from("/Library/Application Support/ClaudeCode/managed-settings.json"),
            PathBuf::from("/etc/claude-code/managed-settings.json"),
        ];
        files.extend(directories.iter().flat_map(|directory| {
            let project = directory.join(".claude");
            [
                project.join("settings.json"),
                project.join("settings.local.json"),
            ]
        }));
        files
    }

    fn settings_options(&self) -> &'static [&'static str] {
        &["--settings"]
    }

    fn option_settings(&self, _option: &str, arg: &str, _home: &Path) -> OptionSettings {
        if arg.trim_start().starts_with('{') {
            OptionSettings::Text(arg.to_owned())
        } else {
            OptionSettings::File(PathBuf::from(arg))
        }
    }

    fn installation_commands(&self) -> &'static [&'static str] {
        &["plugin"]
    }

    fn competing_setting(&self, settings: &str) -> Result<Option<String>, String> {
        let settings: Value =
            serde_json::from_str(settings).map_err(|_| "it is not valid JSON".to_owned())?;
        let given = |value: &Value| match value {
            Value::Null | Value::Bool(false) => false,
            Value::String(text) => !text.trim().is_empty(),
            _ => true,
        };
        if settings.get("apiKeyHelper").is_some_and(given) {
            return Ok(Some("apiKeyHelper".to_owned()));
        }
        Ok(settings.get("env").and_then(|variables| {
            self.excluded_environment()
                .iter()
                .find(|name| variables.get(**name).is_some_and(given))
                .map(|name| format!("env.{name}"))
        }))
    }

    fn managed_environment(
        &self,
        _home: &Path,
        _operator: Operator<'_>,
    ) -> Vec<(&'static str, OsString)> {
        // The caller sets the directory as the session spells it.
        Vec::new()
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["auth", "status", "--json"],
            stdin: "",
            stdin_hold: None,
            timeout: INSPECTION_TIMEOUT,
        }
    }

    fn sign_in(&self) -> SignIn {
        SignIn {
            arguments: vec!["auth", "login"],
            environment: Vec::new(),
            // The link it prints is for entering a code by hand. The one it
            // gives the browser returns to the command itself.
            browser_variable: Some("BROWSER"),
            instruction: None,
            session: Box::new(LinkSession::new(LinkSource::Browser, CLAUDE_PAGES)),
        }
    }

    fn read_inspection(&self, stdout: &str) -> AccountReading {
        let Ok(answer) = serde_json::from_str::<Value>(stdout) else {
            return AccountReading::unread();
        };
        let signed_in = answer.get("loggedIn").and_then(Value::as_bool);
        if signed_in != Some(true) {
            return AccountReading {
                signed_in,
                ..AccountReading::unread()
            };
        }
        let first_party = text(&answer, "apiProvider").as_deref() == Some("firstParty");
        let route = match text(&answer, "authMethod").as_deref() {
            Some("claude.ai") if first_party => AccountRoute::Login,
            Some("api_key" | "api_key_helper") => AccountRoute::ApiKey,
            _ => AccountRoute::Unknown,
        };
        AccountReading {
            signed_in,
            route,
            identity: text(&answer, "email").map(|user| AccountIdentity {
                shown: described(
                    Some(user.clone()),
                    text(&answer, "orgName"),
                    text(&answer, "subscriptionType"),
                ),
                user,
                workspace: text(&answer, "orgId"),
            }),
            login_expires_at: text(&answer, "loginExpiresAt")
                .and_then(|at| crate::timestamp::parse_rfc3339(&at))
                .and_then(|at| u64::try_from(at.as_second()).ok()),
        }
    }
}

impl AccountVendor for CodexAccounts {
    fn key(&self) -> &'static str {
        "codex"
    }

    fn display_name(&self) -> &'static str {
        "Codex"
    }

    fn role(&self) -> AccountRole {
        AccountRole::External
    }

    fn executables(&self) -> &'static [&'static str] {
        &["codex"]
    }

    fn home_variable(&self) -> Option<&'static str> {
        Some(env::CODEX_HOME)
    }

    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.join(".codex")
    }

    fn credential_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join("auth.json"))
    }

    fn stored_route(&self, credential: &[u8]) -> AccountRoute {
        let Ok(stored) = serde_json::from_slice::<Value>(credential) else {
            return AccountRoute::Unknown;
        };
        let tokens = stored
            .get("tokens")
            .is_some_and(|tokens| text(tokens, "refresh_token").is_some());
        match text(&stored, "auth_mode").as_deref() {
            Some("apikey") => AccountRoute::ApiKey,
            // Older files carry no mode; Codex prefers their key.
            None if text(&stored, env::OPENAI_API_KEY).is_some() => AccountRoute::ApiKey,
            Some("chatgpt") | None if tokens => AccountRoute::Login,
            _ => AccountRoute::Unknown,
        }
    }

    fn excluded_environment(&self) -> &'static [&'static str] {
        &[
            env::OPENAI_API_KEY,
            "CODEX_API_KEY",
            "CODEX_ACCESS_TOKEN",
            "OPENAI_BASE_URL",
        ]
    }

    fn key_variables(&self) -> &'static [&'static str] {
        &[env::OPENAI_API_KEY]
    }

    fn refused_arguments(&self) -> &'static [&'static str] {
        &["--oss", "--local-provider"]
    }

    fn settings_files(&self, home: &Path, _directories: &[&Path]) -> Vec<PathBuf> {
        // Codex takes no provider and no credential store from a project.
        vec![
            home.join("config.toml"),
            PathBuf::from("/etc/codex/config.toml"),
            PathBuf::from("/etc/codex/managed_config.toml"),
        ]
    }

    fn settings_options(&self) -> &'static [&'static str] {
        &["--config", "-c", "--profile", "-p"]
    }

    fn option_settings(&self, option: &str, arg: &str, home: &Path) -> OptionSettings {
        if matches!(option, "--profile" | "-p") {
            return OptionSettings::File(home.join(format!("{arg}.config.toml")));
        }
        // As Codex reads it: a dotted key, then TOML, or else a plain text.
        let (key, given) = arg.split_once('=').unwrap_or((arg, ""));
        let setting = format!("{}={given}", key.trim());
        OptionSettings::Text(if setting.parse::<toml::Table>().is_ok() {
            setting
        } else {
            format!("{}={}", key.trim(), serde_json::Value::from(given.trim()))
        })
    }

    fn competing_setting(&self, settings: &str) -> Result<Option<String>, String> {
        let settings: toml::Table = settings
            .parse()
            .map_err(|_| "it is not valid TOML".to_owned())?;
        let profiles = settings.get("profiles").and_then(toml::Value::as_table);
        let in_profile = profiles
            .into_iter()
            .flat_map(toml::Table::values)
            .filter_map(|profile| codex_competing(profile.as_table()?))
            .map(|setting| format!("a profile's {setting}"))
            .next();
        Ok(codex_competing(&settings).map(str::to_owned).or(in_profile))
    }

    fn managed_environment(
        &self,
        home: &Path,
        _operator: Operator<'_>,
    ) -> Vec<(&'static str, OsString)> {
        vec![(env::CODEX_HOME, home.as_os_str().to_owned())]
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["app-server"],
            stdin: concat!(
                r#"{"id":0,"method":"initialize","params":{"clientInfo":{"name":"larch","title":null,"version":"0"}}}"#,
                "\n",
                r#"{"method":"initialized"}"#,
                "\n",
                r#"{"id":1,"method":"account/read","params":{"refreshToken":false}}"#,
                "\n",
            ),
            stdin_hold: Some(CODEX_ACCOUNT_READ),
            timeout: INSPECTION_TIMEOUT,
        }
    }

    fn sign_in(&self) -> SignIn {
        SignIn {
            arguments: vec!["app-server"],
            environment: Vec::new(),
            browser_variable: None,
            instruction: None,
            session: Box::new(CodexSignIn::default()),
        }
    }

    fn read_inspection(&self, stdout: &str) -> AccountReading {
        let answer = stdout
            .lines()
            .find_map(|line| CODEX_ACCOUNT_READ.answer_in(line.as_bytes()));
        let Some(result) = answer.as_ref().and_then(|answer| answer.get("result")) else {
            return AccountReading::unread();
        };
        let Some(account) = result.get("account") else {
            return AccountReading::unread();
        };
        if account.is_null() {
            return AccountReading::signed_out();
        }
        let route = match text(account, "type").as_deref() {
            Some("chatgpt") => AccountRoute::Login,
            Some("apiKey") => AccountRoute::ApiKey,
            _ => AccountRoute::Unknown,
        };
        AccountReading {
            signed_in: Some(true),
            route,
            identity: text(result, "userId")
                .or_else(|| text(account, "email"))
                .map(|user| AccountIdentity {
                    user,
                    shown: described(
                        text(account, "email"),
                        text(account, "workspaceName"),
                        text(account, "planType"),
                    ),
                    workspace: result
                        .get("workspaceRouting")
                        .and_then(|routing| text(routing, "chatgptAccountId"))
                        .or_else(|| text(account, "workspaceName")),
                }),
            login_expires_at: None,
        }
    }
}

impl AccountVendor for CursorAccounts {
    fn key(&self) -> &'static str {
        "cursor"
    }

    fn display_name(&self) -> &'static str {
        "Cursor"
    }

    fn role(&self) -> AccountRole {
        AccountRole::External
    }

    fn executables(&self) -> &'static [&'static str] {
        &["cursor-agent", "agent"]
    }

    fn launcher(&self) -> Option<(&'static str, &'static str)> {
        // `cursor agent` looks for the agent under `HOME`, which a managed
        // launch changes.
        Some(("cursor", "agent"))
    }

    fn needs_private_home(&self) -> bool {
        true
    }

    fn home_variable(&self) -> Option<&'static str> {
        None
    }

    fn default_home(&self, user_home: &Path) -> PathBuf {
        user_home.to_path_buf()
    }

    fn credential_file(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join(".cursor/auth.json"))
    }

    fn stored_route(&self, credential: &[u8]) -> AccountRoute {
        let Ok(stored) = serde_json::from_slice::<Value>(credential) else {
            return AccountRoute::Unknown;
        };
        if text(&stored, "apiKey").is_some() {
            AccountRoute::ApiKey
        } else if text(&stored, "refreshToken").is_some() {
            AccountRoute::Login
        } else {
            AccountRoute::Unknown
        }
    }

    fn metered(&self, _route: AccountRoute) -> bool {
        // Cursor accounts for a key's use in its plan, as for a login's.
        false
    }

    fn excluded_environment(&self) -> &'static [&'static str] {
        &[
            env::CURSOR_API_KEY,
            "GROK_BUILD_API_KEY",
            "CURSOR_AUTH_TOKEN",
            "CURSOR_API_KEY_FILE",
            "CURSOR_AUTH_TOKEN_FILE",
            "CURSOR_API_ENDPOINT",
        ]
    }

    fn key_variables(&self) -> &'static [&'static str] {
        &[env::CURSOR_API_KEY]
    }

    fn refused_arguments(&self) -> &'static [&'static str] {
        // A header can carry a credential too.
        &[
            "--api-key",
            "--auth-token",
            "--endpoint",
            "-e",
            "--header",
            "-H",
        ]
    }

    fn managed_environment(
        &self,
        home: &Path,
        operator: Operator<'_>,
    ) -> Vec<(&'static str, OsString)> {
        let exported = |name: &str| (operator.variable)(name).filter(|value| !value.is_empty());
        let settings = exported(env::XDG_CONFIG_HOME)
            .map(PathBuf::from)
            .filter(|directory| directory.is_absolute())
            .unwrap_or_else(|| operator.home.join(".config"));
        let git = exported("GIT_CONFIG_GLOBAL").unwrap_or_else(|| {
            let ordinary = operator.home.join(".gitconfig");
            let other = settings.join("git/config");
            if !(operator.is_file)(&ordinary) && (operator.is_file)(&other) {
                other
            } else {
                ordinary
            }
            .into_os_string()
        });
        let forge =
            exported(env::GH_CONFIG_DIR).unwrap_or_else(|| settings.join("gh").into_os_string());
        vec![
            (env::HOME, home.as_os_str().to_owned()),
            (CURSOR_CREDENTIAL_STORE_ENV, CURSOR_FILE_STORE.into()),
            // The child's home is not the operator's, so name what Git and
            // the forge's CLI read there.
            ("GIT_CONFIG_GLOBAL", git),
            (env::GH_CONFIG_DIR, forge),
        ]
    }

    fn inspection(&self) -> AccountInspection {
        AccountInspection {
            arguments: vec!["status", "--format", "json"],
            stdin: "",
            stdin_hold: None,
            timeout: INSPECTION_TIMEOUT,
        }
    }

    fn sign_in(&self) -> SignIn {
        SignIn {
            arguments: vec!["login"],
            environment: vec![("NO_OPEN_BROWSER", "1")],
            browser_variable: None,
            instruction: None,
            session: Box::new(LinkSession::new(LinkSource::Output, CURSOR_PAGES)),
        }
    }

    fn read_inspection(&self, stdout: &str) -> AccountReading {
        let Ok(answer) = serde_json::from_str::<Value>(stdout) else {
            return AccountReading::unread();
        };
        let signed_in = answer.get("isAuthenticated").and_then(Value::as_bool);
        let info = answer.get("userInfo");
        AccountReading {
            signed_in,
            route: if signed_in == Some(true) {
                AccountRoute::Login
            } else {
                AccountRoute::Unknown
            },
            identity: info.and_then(|info| {
                Some(AccountIdentity {
                    user: identifier(info, "userId").or_else(|| text(info, "email"))?,
                    workspace: identifier(info, "teamId"),
                    shown: text(info, "email"),
                })
            }),
            login_expires_at: None,
        }
    }

    fn capability(&self) -> Option<AccountCapability> {
        // An unsigned token no service accepts: `{"alg":"none"}`, then
        // `{"sub":"larch-store-check","exp":4102444800}`.
        let token = concat!(
            "eyJhbGciOiJub25lIn0",
            ".eyJzdWIiOiJsYXJjaC1zdG9yZS1jaGVjayIsImV4cCI6NDEwMjQ0NDgwMH0",
            ".x"
        );
        Some(AccountCapability {
            sample_path: ".cursor/auth.json",
            sample: format!(r#"{{"accessToken":"{token}","refreshToken":"{token}"}}"#),
            // A closed local port, so that the check reaches no service.
            arguments: vec!["-e", "http://127.0.0.1:9", "status", "--format", "json"],
            version_arguments: vec!["--version"],
            timeout: INSPECTION_TIMEOUT,
        })
    }
}

/// The settings by which one table of Codex's configuration signs in by
/// something else than the login in its home's file, or sends it elsewhere;
/// each with the one value that doesn't.
const CODEX_SIGN_IN: [(&str, &str); 5] = [
    ("model_provider", "openai"),
    ("cli_auth_credentials_store", "file"),
    ("forced_login_method", "chatgpt"),
    ("openai_base_url", ""),
    ("chatgpt_base_url", ""),
];

fn codex_competing(table: &toml::Table) -> Option<&'static str> {
    CODEX_SIGN_IN.iter().find_map(|(name, own)| {
        let value = table.get(*name)?;
        (value.as_str() != Some(own)).then_some(*name)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        super::{AccountRoute, AccountVendor},
        ClaudeAccounts, CodexAccounts, CursorAccounts, OperatorAction, SignInEvent, SignInFault,
        SignInSession,
    };

    #[test]
    fn codex_keeps_its_input_until_it_has_answered_who_is_signed_in() {
        let inspection = CodexAccounts.inspection();
        let hold = inspection.stdin_hold.expect("a server's input stays open");
        assert_eq!(hold.limit, std::time::Duration::from_secs(3));
        let asked: Vec<serde_json::Value> = inspection
            .stdin
            .lines()
            .map(|line| serde_json::from_str(line).expect("request"))
            .filter(|request: &serde_json::Value| request["id"] == hold.answer)
            .collect();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0]["method"], "account/read");
        for answer in [
            r#"{"id":1,"result":{"account":null}}"#,
            r#"{"id":1,"error":{"code":-32603,"message":"no"}}"#,
        ] {
            assert!(hold.answer_in(answer.as_bytes()).is_some(), "{answer}");
        }
        for other in [
            r#"{"id":0,"result":{}}"#,
            r#"{"id":"1","result":{}}"#,
            r#"{"id":1,"method":"item/tool/call","params":{}}"#,
            r#"{"method":"account/updated","params":{"id":1,"result":{}}}"#,
            r#"{"id":1,"result":{"account":null}"#,
            "listening",
            "",
        ] {
            assert!(hold.answer_in(other.as_bytes()).is_none(), "{other}");
        }
    }

    #[test]
    fn claude_says_who_is_signed_in_and_how() {
        let read = |text: &str| ClaudeAccounts.read_inspection(text);
        let login = read(
            r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty","email":"a@b.c","orgId":"o"}"#,
        );
        assert_eq!(login.route, AccountRoute::Login);
        let identity = login.identity.expect("identity");
        assert_eq!(
            (identity.user.as_str(), identity.workspace.as_deref()),
            ("a@b.c", Some("o"))
        );
        let helper =
            r#"{"loggedIn":true,"authMethod":"api_key_helper","apiProvider":"firstParty"}"#;
        assert_eq!(read(helper).route, AccountRoute::ApiKey);
        let provider = r#"{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"bedrock"}"#;
        assert_eq!(read(provider).route, AccountRoute::Unknown);
        assert_eq!(read(r#"{"loggedIn":false}"#).signed_in, Some(false));
        let team = r#"{"loggedIn":true,"email":"a@b.c","orgId":"o","orgName":"Team","subscriptionType":"max"}"#;
        assert_eq!(
            read(team).identity.expect("identity").confirmation(),
            "a@b.c, Team, max plan (workspace o)"
        );
        assert_eq!(read("Error").signed_in, None);
    }

    fn asked(events: &Result<Vec<SignInEvent>, SignInFault>) -> bool {
        matches!(
            events.as_deref(),
            Ok([SignInEvent::Ask(OperatorAction::PrivateBrowser(_))])
        )
    }

    #[test]
    fn claude_signs_in_by_the_link_its_browser_gets() {
        let mut login = ClaudeAccounts.sign_in();
        assert_eq!(login.browser_variable, Some("BROWSER"));
        let page = "https://claude.com/cai/oauth/authorize?code=true&state=s&redirect_uri=";
        let by_hand = format!("{page}https%3A%2F%2Fplatform.claude.com%2Foauth%2Fcode%2Fcallback");
        assert_eq!(login.session.line(&by_hand), Ok(Vec::new()), "ignored");
        assert_eq!(login.session.browser(&by_hand), Err(SignInFault::Link));
        let own = format!("{page}http%3A%2F%2Flocalhost%3A56939%2Fcallback");
        assert!(asked(&login.session.browser(&own)));
        assert_eq!(login.session.ended(true), Ok(()));
    }

    #[test]
    fn cursor_signs_in_by_the_link_it_prints() {
        let mut login = CursorAccounts.sign_in();
        let line = "Open a browser and navigate to this link: https://cursor.com/loginDeepControl?challenge=c&uuid=u&mode=login&redirectTarget=cli";
        assert!(asked(&login.session.line(line)));
        assert_eq!(login.session.ended(false), Err(SignInFault::Refused));
    }

    #[test]
    fn codex_takes_only_the_completion_of_its_own_login() {
        let answer = r#"{"id":1,"result":{"type":"chatgpt","loginId":"one","authUrl":"https://auth.openai.com/oauth/authorize?state=s&redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback"}}"#;
        let completed = |id: &str, success: bool| {
            format!(
                r#"{{"method":"account/login/completed","params":{{"loginId":{id},"success":{success},"error":null}}}}"#
            )
        };
        let mut session = codex_ready();
        let stale = completed("\"one\"", true);
        assert_eq!(session.line(&stale), Err(SignInFault::Mismatched));
        assert_eq!(session.line("noise"), Ok(Vec::new()));
        assert!(asked(&session.line(answer)));
        assert_eq!(session.line(answer), Err(SignInFault::Repeated));
        for other in ["\"two\"", "null"] {
            let other = completed(other, true);
            assert_eq!(session.line(&other), Err(SignInFault::Mismatched));
        }
        let failed = completed("\"one\"", false);
        assert_eq!(session.line(&failed), Err(SignInFault::Refused));
        assert_eq!(session.line(&stale), Ok(vec![SignInEvent::Completed]));
        assert_eq!(session.ended(true), Err(SignInFault::Incomplete));
        let device = r#"{"id":1,"result":{"type":"chatgptDeviceCode","loginId":"x","userCode":"c","verificationUrl":"https://auth.openai.com/d"}}"#;
        assert_eq!(codex_ready().line(device), Err(SignInFault::Mismatched));
    }

    const INITIALIZED: &str = r#"{"id":0,"result":{"userAgent":"codex"}}"#;

    /// A Codex session whose server took the initialization.
    fn codex_ready() -> Box<dyn SignInSession> {
        let mut session = CodexAccounts.sign_in().session;
        let begun = session.begin();
        assert!(begun.len() == 1 && begun[0].contains("initialize"));
        let sent = session.line(INITIALIZED).expect("initialized");
        let login = |event: &SignInEvent| matches!(event, SignInEvent::Send(line) if line.contains(r#"{"type":"chatgpt"}"#));
        assert_eq!(
            (sent.len(), sent.iter().filter(|event| login(event)).count()),
            (2, 1)
        );
        session
    }

    #[test]
    fn codex_starts_a_login_only_after_its_own_initialization() {
        let login = r#"{"id":1,"result":{"type":"chatgpt","loginId":"one"}}"#;
        for (answer, fault) in [
            (
                r#"{"id":0,"error":{"code":1,"message":"no"}}"#,
                SignInFault::Refused,
            ),
            (r#"{"id":0,"result":null}"#, SignInFault::Refused),
            (r#"{"id":7,"result":{}}"#, SignInFault::Mismatched),
            (r#"{"id":null,"error":{}}"#, SignInFault::Mismatched),
            (login, SignInFault::Mismatched),
        ] {
            let mut session = CodexAccounts.sign_in().session;
            session.begin();
            assert_eq!(
                session.line(r#"{"method":"note","params":{}}"#),
                Ok(Vec::new())
            );
            assert_eq!(session.line(answer), Err(fault), "{answer}");
        }
        assert_eq!(codex_ready().line(INITIALIZED), Err(SignInFault::Repeated));
        assert_eq!(
            codex_ready().aside(INITIALIZED),
            Ok(Vec::new()),
            "no protocol"
        );
    }

    #[test]
    fn claude_settings_that_sign_in_otherwise_are_named() {
        let competing = |text: &str| ClaudeAccounts.competing_setting(text);
        for (settings, name) in [
            (r#"{"model":"opus","env":{"EDITOR":"vi"}}"#, None),
            (r#"{"apiKeyHelper":""}"#, None),
            (r#"{"apiKeyHelper":"key.sh"}"#, Some("apiKeyHelper")),
            (
                r#"{"env":{"CLAUDE_CODE_USE_BEDROCK":"1"}}"#,
                Some("env.CLAUDE_CODE_USE_BEDROCK"),
            ),
        ] {
            assert_eq!(competing(settings).expect("settings").as_deref(), name);
        }
        competing("{").expect_err("damaged");
    }

    #[test]
    fn codex_settings_that_sign_in_otherwise_are_named() {
        let competing = |text: &str| CodexAccounts.competing_setting(text).expect("settings");
        assert_eq!(competing("model = \"m\"\n[model_providers.proxy]\n"), None);
        assert_eq!(competing("model_provider = \"openai\"\n"), None);
        assert_eq!(competing("cli_auth_credentials_store = \"file\"\n"), None);
        for (text, name) in [
            ("model_provider = \"proxy\"\n", "model_provider"),
            (
                "cli_auth_credentials_store = \"auto\"\n",
                "cli_auth_credentials_store",
            ),
            (
                "[profiles.mine]\nmodel_provider = \"proxy\"\n",
                "a profile's model_provider",
            ),
            ("openai_base_url = \"http://x\"\n", "openai_base_url"),
        ] {
            assert_eq!(competing(text).as_deref(), Some(name));
        }
        CodexAccounts.competing_setting("a =").expect_err("damaged");
        let option = |value: &str| {
            let home = std::path::Path::new("/home");
            match CodexAccounts.option_settings("-c", value, home) {
                super::OptionSettings::Text(text) => competing(&text),
                super::OptionSettings::File(_) => panic!("a file"),
            }
        };
        assert_eq!(option("model_reasoning_effort=\"high\""), None);
        assert_eq!(option("sandbox_mode=read-only"), None);
        for value in ["model_provider=\"proxy\"", "model_provider = proxy"] {
            assert_eq!(option(value).as_deref(), Some("model_provider"));
        }
        assert_eq!(
            option("profiles.mine.cli_auth_credentials_store=keyring").as_deref(),
            Some("a profile's cli_auth_credentials_store")
        );
    }

    #[test]
    fn codex_workspaces_of_one_user_differ() {
        let read = |workspace: &str| {
            CodexAccounts.read_inspection(&format!(
                "{}\n{}\nnot json\n{{\"id\":1,\"result\":{{\"account\":{{\"type\":\"chatgpt\",\"email\":\"a@b.c\"}},\"userId\":\"u\",\"workspaceRouting\":{{\"chatgptAccountId\":\"{workspace}\"}}}}}}\n",
                r#"{"id":0,"result":{}}"#, r#"{"method":"account/updated","params":{}}"#,
            ))
        };
        assert_eq!(read("one").route, AccountRoute::Login);
        assert!(read("one").identity.is_some());
        assert_ne!(read("one").identity, read("two").identity);
        let out = CodexAccounts.read_inspection(r#"{"id":1,"result":{"account":null}}"#);
        assert_eq!(out.signed_in, Some(false));
        assert_eq!(CodexAccounts.read_inspection("").signed_in, None);
    }

    #[test]
    fn stored_credentials_show_how_they_sign_in() {
        let codex = |text: &str| CodexAccounts.stored_route(text.as_bytes());
        assert_eq!(
            codex(
                r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":{"refresh_token":"r"}}"#
            ),
            AccountRoute::Login
        );
        assert_eq!(codex(r#"{"auth_mode":"apikey"}"#), AccountRoute::ApiKey);
        assert_eq!(codex(r#"{"OPENAI_API_KEY":"k"}"#), AccountRoute::ApiKey);
        assert_eq!(codex("{}"), AccountRoute::Unknown);
        let cursor = |text: &str| CursorAccounts.stored_route(text.as_bytes());
        assert_eq!(cursor(r#"{"refreshToken":"r"}"#), AccountRoute::Login);
        assert_eq!(cursor(r#"{"apiKey":"k"}"#), AccountRoute::ApiKey);
    }

    #[test]
    fn cursor_reports_its_user_and_team() {
        let read = |text: &str| CursorAccounts.read_inspection(text);
        let signed_in = read(r#"{"isAuthenticated":true,"userInfo":{"userId":7,"teamId":9}}"#);
        let identity = signed_in.identity.expect("identity");
        assert_eq!(
            (identity.user.as_str(), identity.workspace.as_deref()),
            ("7", Some("9"))
        );
        assert_eq!(read(r#"{"isAuthenticated":true}"#).identity, None);
        assert_eq!(read(r#"{"isAuthenticated":false}"#).signed_in, Some(false));
    }
}
