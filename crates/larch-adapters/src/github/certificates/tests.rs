//! No test here writes into a keychain: the authority lives in a folder.

#[cfg(test)]
mod judges {
    use super::super::{NAMED, connector, macos_judges, settings};
    use crate::github::{GitHubCredential, build_client, build_public_client, build_upload_client};
    use larch_core::GitHubTransportPolicy;
    use octocrab::Octocrab;
    use rustls::{
        ServerConfig, ServerConnection, Stream,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject as _},
    };
    use std::{
        env, fs,
        io::{Read as _, Write as _},
        net::TcpListener,
        path::{Path, PathBuf},
        process::Command,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    /// Tells a test that it is the process its own first one started, and where the
    /// authority is.
    const AUTHORITY: &str = "LARCH_TEST_AUTHORITY";

    const OPENSSL: &str = "\
[req]
distinguished_name = name
[name]
[authority]
basicConstraints = critical, CA:TRUE
keyUsage = critical, keyCertSign
subjectKeyIdentifier = hash
[server]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = serverAuth
subjectAltName = DNS:localhost
";

    fn openssl(folder: &Path, arguments: &str) {
        let output = Command::new("openssl") // lint-subprocess-via-runner: ok makes the authority of a test
            .args(arguments.split(' '))
            .current_dir(folder)
            .output()
            .expect("openssl");
        assert!(output.status.success(), "{arguments}: {output:?}");
    }

    /// A new authority and its certificate for `localhost`, both for two days.
    fn authority() -> tempfile::TempDir {
        let made = tempfile::tempdir().expect("folder");
        let folder = made.path();
        fs::create_dir(folder.join("trusted")).expect("folder");
        fs::write(folder.join("openssl.cnf"), OPENSSL).expect("settings");
        // LibreSSL needs to be told to name the curve, and not to sign with SHA-1.
        let new = "-newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -pkeyopt ec_param_enc:named_curve -nodes -sha256 -config openssl.cnf";
        openssl(
            folder,
            &format!(
                "req -x509 {new} -extensions authority -days 2 -subj /CN=larch-test-authority -keyout authority.key -out trusted/authority.pem"
            ),
        );
        openssl(
            folder,
            &format!("req {new} -subj /CN=localhost -keyout server.key -out server.csr"),
        );
        openssl(
            folder,
            "x509 -req -sha256 -in server.csr -CA trusted/authority.pem -CAkey authority.key -set_serial 2 -days 2 -extfile openssl.cnf -extensions server -out server.pem",
        );
        made
    }

    fn trusted(authority: &Path) -> PathBuf {
        authority.join("trusted/authority.pem")
    }

    /// A server with the certificate for `localhost`. It counts the requests it reads.
    struct Server {
        port: u16,
        requests: Arc<AtomicUsize>,
    }

    impl Server {
        fn new(authority: &Path) -> Self {
            let certificate =
                CertificateDer::from_pem_file(authority.join("server.pem")).expect("certificate");
            let key = PrivateKeyDer::from_pem_file(authority.join("server.key")).expect("key");
            let settings = ServerConfig::builder_with_provider(super::super::provider())
                .with_safe_default_protocol_versions()
                .expect("versions")
                .with_no_client_auth()
                .with_single_cert(vec![certificate], key)
                .expect("server settings");
            let settings = Arc::new(settings);
            let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
            let port = listener.local_addr().expect("address").port();
            let requests = Arc::new(AtomicUsize::new(0));
            let read = Arc::clone(&requests);
            std::thread::spawn(move || {
                for socket in listener.incoming() {
                    let mut socket = socket.expect("socket");
                    let mut tls = ServerConnection::new(Arc::clone(&settings)).expect("connection");
                    let mut stream = Stream::new(&mut tls, &mut socket);
                    // A client that refuses the certificate sends no byte of a request.
                    if matches!(stream.read(&mut [0; 4096]), Ok(1..)) {
                        read.fetch_add(1, Ordering::SeqCst);
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                        );
                    }
                }
            });
            Self { port, requests }
        }

        fn base(&self, host: &str) -> String {
            format!("https://{host}:{}/", self.port)
        }

        /// What `client` says of this server, asked by `host`, and what the server read.
        async fn asked(&self, client: &Octocrab, host: &str) -> (Result<u16, String>, usize) {
            let before = self.requests.load(Ordering::SeqCst);
            let answer = client._get(self.base(host)).await;
            let answer = answer
                .map(|answer| answer.status().as_u16())
                .map_err(|error| format!("{error:?}"));
            (answer, self.requests.load(Ordering::SeqCst) - before)
        }

        async fn trusts(&self, client: &Octocrab) {
            assert_eq!(self.asked(client, "localhost").await, (Ok(200), 1));
        }

        async fn refuses(&self, client: &Octocrab, host: &str, why: &str) {
            let (answer, requests) = self.asked(client, host).await;
            let error = answer.expect_err("a refused certificate");
            assert!(error.contains(why), "{error}");
            assert_eq!(requests, 0, "{host}");
        }
    }

    /// Each kind of GitHub client that larch ships.
    fn clients(base: &str) -> [Octocrab; 3] {
        let credential = GitHubCredential("test-token".to_owned());
        [
            build_client(&credential, GitHubTransportPolicy::github_com(), base, &[])
                .expect("client"),
            build_upload_client(&credential, base, base).expect("upload client"),
            build_public_client(base, Duration::from_secs(10)).expect("public client"),
        ]
    }

    /// Start the test `name` again with these certificates named and no others, since
    /// larch reads the names from its environment. Gives the authority's folder in the
    /// new process, and nothing in the first one, when the new one has passed.
    fn with_named(
        name: &str,
        variable: Option<&str>,
        file: impl Fn(&Path) -> PathBuf,
    ) -> Option<PathBuf> {
        if let Some(authority) = env::var_os(AUTHORITY) {
            return Some(authority.into());
        }
        let authority = authority();
        let mut command = Command::new(env::current_exe().expect("test")); // lint-subprocess-via-runner: ok test-only child with an environment of its own
        command
            .args([
                "--exact",
                &format!("github::certificates::tests::judges::{name}"),
            ])
            .env(AUTHORITY, authority.path());
        for unnamed in NAMED {
            command.env_remove(unnamed);
        }
        if let Some(variable) = variable {
            command.env(variable, file(authority.path()));
        }
        let output = command.output().expect("a run");
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{said}");
        assert!(said.contains(" 1 passed"), "{said}");
        None
    }

    /// Whether the clients go by a list of certificates, not by macOS. Always so on
    /// Linux, where the platform's verifier uses a list too.
    fn judged_by_the_list() -> bool {
        format!("{:?}", settings().expect("settings")).contains("WebPkiServerVerifier")
    }

    async fn trusts_its_host_alone(authority: &Path) {
        assert!(judged_by_the_list());
        let server = Server::new(authority);
        for client in clients(&server.base("localhost")) {
            server.trusts(&client).await;
            server
                .refuses(&client, "127.0.0.1", "NotValidForName")
                .await;
        }
    }

    #[tokio::test]
    async fn a_named_file_is_trusted_for_its_host_alone() {
        let name = "a_named_file_is_trusted_for_its_host_alone";
        if let Some(authority) = with_named(name, Some("SSL_CERT_FILE"), trusted) {
            trusts_its_host_alone(&authority).await;
        }
    }

    #[tokio::test]
    async fn a_named_folder_is_trusted_for_its_host_alone() {
        let name = "a_named_folder_is_trusted_for_its_host_alone";
        let folder = |authority: &Path| authority.join("trusted");
        if let Some(authority) = with_named(name, Some("SSL_CERT_DIR"), folder) {
            trusts_its_host_alone(&authority).await;
        }
    }

    /// The certificate that every test gets keeps it from the real GitHub.
    #[tokio::test]
    async fn an_authority_beside_the_named_one_is_refused() {
        assert!(env::var_os("SSL_CERT_FILE").is_some());
        let authority = authority();
        let server = Server::new(authority.path());
        for client in clients(&server.base("localhost")) {
            server.refuses(&client, "localhost", "UnknownIssuer").await;
        }
    }

    /// As in the shipped larch: macOS judges, elsewhere the system's list.
    #[tokio::test]
    async fn an_authority_unknown_to_the_system_is_refused() {
        let name = "an_authority_unknown_to_the_system_is_refused";
        if let Some(authority) = with_named(name, None, trusted) {
            assert_eq!(judged_by_the_list(), !cfg!(target_os = "macos"));
            let server = Server::new(&authority);
            for client in clients(&server.base("localhost")) {
                server
                    .refuses(&client, "localhost", "InvalidCertificate")
                    .await;
            }
        }
    }

    #[test]
    fn a_named_file_that_is_missing_gives_no_client() {
        let name = "a_named_file_that_is_missing_gives_no_client";
        let missing = |authority: &Path| authority.join("missing.pem");
        if with_named(name, Some("SSL_CERT_FILE"), missing).is_some() {
            let error = connector().expect_err("no certificate").to_string();
            assert_eq!(error, "no certificate to trust could be loaded");
        }
    }

    /// As Octocrab has it: a variable that names no folder leaves the system's list.
    #[tokio::test]
    async fn an_empty_folder_name_leaves_the_list_of_the_system() {
        let name = "an_empty_folder_name_leaves_the_list_of_the_system";
        let empty = |_: &Path| PathBuf::new();
        if let Some(authority) = with_named(name, Some("SSL_CERT_DIR"), empty) {
            assert!(judged_by_the_list());
            let server = Server::new(&authority);
            for client in clients(&server.base("localhost")) {
                server.refuses(&client, "localhost", "UnknownIssuer").await;
            }
        }
    }

    #[test]
    fn macos_judges_only_where_no_certificates_are_named() {
        let macos = cfg!(target_os = "macos");
        assert_eq!(macos_judges(|_| false), macos);
        for named in NAMED {
            assert!(!macos_judges(|name| name == named), "{named}");
        }
    }

    /// The judge of the shipped larch, told of one more authority, since no test makes
    /// macOS trust one. It must still refuse the certificate for another host.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn macos_refuses_a_trusted_certificate_for_another_host() {
        use hyper_rustls::HttpsConnectorBuilder;
        use rustls::ClientConfig;
        use rustls_platform_verifier::Verifier;

        let authority = authority();
        let server = Server::new(authority.path());
        let root = CertificateDer::from_pem_file(trusted(authority.path())).expect("authority");
        let provider = super::super::provider();
        let verifier =
            Verifier::new_with_extra_roots([root], Arc::clone(&provider)).expect("verifier");
        let settings = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        let connector = HttpsConnectorBuilder::new()
            .with_tls_config(settings)
            .https_or_http()
            .enable_http1()
            .build();
        let base = server.base("localhost");
        let client =
            crate::github::assemble_client(connector, None, &[], &base, &base).expect("client");
        server.trusts(&client).await;
        server
            .refuses(&client, "127.0.0.1", "NotValidForName")
            .await;
    }
}
