use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::io::{DuplexStream, duplex};

fn trust_fixture(mailbox: &mut Mailbox, endpoint: &tls_fixture::Endpoint) {
    mailbox.fixture = Some(endpoint.address);
    let config = serde_json::json!([{
        "host": mailbox.host,
        "ca_der_base64": STANDARD.encode(&endpoint.certificate),
    }]);
    mailbox.private_roots =
        trust::for_host(&mailbox.host, Some(config.to_string().into())).unwrap();
}

#[tokio::test]
async fn imap_trust_is_exact_and_rejects_ambiguous_or_malformed_configuration() {
    let name = "mail.fixture.invalid";
    let (endpoint, server) = tls_fixture::Server::start(name).await;
    let ca = STANDARD.encode(&endpoint.certificate);
    let entry = |host: &str| serde_json::json!({"host":host, "ca_der_base64":ca});
    let config = serde_json::json!([entry("MAIL.fixture.invalid")]);
    let configured = |host| trust::for_host(host, Some(config.to_string().into())).unwrap();
    assert_eq!(configured(name).unwrap().len(), 1);
    assert!(trust::for_host(name, None).unwrap().is_none());
    let mut mailbox = Mailbox::new(
        "imaps://mail.fixture.invalid",
        r#"{"username":"demouser","password":"sample-mail-pass"}"#,
    )
    .unwrap();
    mailbox.fixture = Some(endpoint.address);
    mailbox.private_roots = configured("other.mail.fixture.invalid");
    assert!(mailbox.private_roots.is_none());
    let serving = tokio::spawn(async move { assert!(server.accept().await.is_err()) });
    assert_eq!(mailbox.discover(None).await, Err(Error::Unavailable));
    serving.await.unwrap();
    for bad in [
        serde_json::json!([]),
        serde_json::json!([entry(name), entry("MAIL.fixture.invalid")]),
        serde_json::json!([entry("*.fixture.invalid")]),
        serde_json::json!([entry("mail.fixture.invalid:993")]),
        serde_json::json!([entry("mail.fixture.invalid/")]),
        serde_json::json!([entry(name),{"host":"other.invalid","ca_der_base64":"AAAA"}]),
        serde_json::json!([{"host":name,"ca_der_base64":ca,"allow_insecure":true}]),
    ] {
        assert!(matches!(
            trust::for_host(name, Some(bad.to_string().into())),
            Err(Error::InvalidInput)
        ));
    }
}

#[tokio::test]
async fn only_a_tagged_authentication_failure_during_login_rejects_the_whole_account() {
    let login = credentials();
    for (status, expected) in [
        (
            "NO [AuthenticationFailed] Credentials refused",
            Error::LoginRejected,
        ),
        ("NO [UNAVAILABLE] Retry later", Error::Denied),
        ("NO Unknown error [AUTHENTICATIONFAILED]", Error::Denied),
        ("BAD [AUTHENTICATIONFAILED] Syntax", Error::Malformed),
    ] {
        let (client, mut server) = duplex(2048);
        let reply = format!("* OK Ready\r\nOE001 {status}\r\n");
        server.write_all(reply.as_bytes()).await.unwrap();
        assert_eq!(Session::login(client, &login).await.err(), Some(expected));
    }
    let (client, mut server) = duplex(2048);
    server
        .write_all(
            b"* OK Ready\r\nOE001 OK Login\r\nOE002 NO [AUTHENTICATIONFAILED] Folder denied\r\n",
        )
        .await
        .unwrap();
    let mut session = Session::login(client, &login).await.unwrap();
    assert_eq!(session.examine("INBOX").await, Err(Error::Denied));
}

#[tokio::test]
async fn imap_requires_an_exact_stable_search_reply() {
    let login = credentials();
    for (reply, reason) in [
        ("* SEARCHING\r\n", Error::Malformed),
        ("* 1 EXPUNGE\r\n* SEARCH\r\n", Error::CursorExpired),
    ] {
        let (mut session, server) = mock(
            &login,
            vec![
                (
                    "EXAMINE \"INBOX\"",
                    "* OK [UIDVALIDITY 12] Folder\r\n".into(),
                ),
                ("UID SEARCH UNDELETED UID 1:*", reply.into()),
            ],
        )
        .await;
        assert_eq!(session.scan("INBOX", "INBOX", None).await, Err(reason));
        server.await.unwrap();
    }
}

fn credentials() -> Login {
    Login {
        username: "demouser".into(),
        password: "sample-mail-pass".into(),
    }
}

async fn mock<'a>(
    login: &'a Login,
    steps: Vec<(&'static str, String)>,
) -> (Session<'a, DuplexStream>, tokio::task::JoinHandle<()>) {
    let (client, server) = duplex(8192);
    let handle = tokio::spawn(serve(server, steps));
    (Session::login(client, login).await.unwrap(), handle)
}

async fn serve(server: impl AsyncRead + AsyncWrite + Unpin, steps: Vec<(&'static str, String)>) {
    let mut server = BufReader::new(server);
    server
        .get_mut()
        .write_all(b"* OK Fixture ready\r\n")
        .await
        .unwrap();
    let commands =
        std::iter::once(("LOGIN \"demouser\" \"sample-mail-pass\"", String::new())).chain(steps);
    for (i, (command, reply)) in commands.enumerate() {
        let tag = format!("OE{:03}", i + 1);
        let mut request = String::new();
        server.read_line(&mut request).await.unwrap();
        assert_eq!(request, format!("{tag} {command}\r\n"));
        let wire = format!("{reply}{tag} OK Done\r\n");
        server.get_mut().write_all(wire.as_bytes()).await.unwrap();
    }
}

#[tokio::test]
async fn imap_sdk_reconnects_over_tls_and_revalidates_uidvalidity() {
    let (endpoint, server) = tls_fixture::Server::start("mail.fixture.invalid").await;
    let mut c = Client::new(
        "imap",
        "imaps://mail.fixture.invalid:993",
        r#"{"username":"demouser","password":"sample-mail-pass"}"#,
    )
    .unwrap();
    let Backend::Imap(mailbox) = &mut c.0 else {
        unreachable!()
    };
    trust_fixture(mailbox, &endpoint);
    assert_eq!(
        c.search("inbox", "query", None).await,
        Err(Error::Unsupported)
    );
    let serving = tokio::spawn(async move {
        let examine = || {
            (
                "EXAMINE \"INBOX\"",
                "* 5 EXISTS\r\n* OK [UIDVALIDITY 712] Folder\r\n".to_string(),
            )
        };
        let fetch = || {
            (
                "UID FETCH 27 (UID FLAGS BODY.PEEK[])",
                literal(
                    27,
                    "",
                    "Subject: Renewal\r\nContent-Type: text/plain\r\n\r\nSigned terms",
                ),
            )
        };
        for steps in [
            vec![(
                "LIST \"\" \"*\"",
                "* LIST (\\HasNoChildren) \"/\" INBOX\r\n".into(),
            )],
            vec![
                examine(),
                ("UID SEARCH UNDELETED UID 1:*", "* SEARCH 27\r\n".into()),
                fetch(),
            ],
            vec![examine(), fetch()],
            vec![(
                "EXAMINE \"INBOX\"",
                "* OK [UIDVALIDITY 713] Reset\r\n".into(),
            )],
            vec![
                examine(),
                ("UID SEARCH DELETED UID 27", "* SEARCH 27\r\n".into()),
            ],
            vec![
                examine(),
                ("UID SEARCH DELETED UID 27", "* SEARCH\r\n".into()),
                ("UID SEARCH UNDELETED UID 27", "* SEARCH 27\r\n".into()),
            ],
            vec![
                examine(),
                ("UID SEARCH DELETED UID 27", "* SEARCH\r\n".into()),
                ("UID SEARCH UNDELETED UID 27", "* SEARCH\r\n".into()),
            ],
            vec![
                examine(),
                ("UID SEARCH DELETED UID 27", "* SEARCH 26\r\n".into()),
            ],
            vec![(
                "EXAMINE \"INBOX\"",
                "* OK [UIDVALIDITY 713] Reset\r\n".into(),
            )],
        ] {
            let tls = server.accept().await.unwrap();
            assert_eq!(tls.get_ref().1.server_name(), Some("mail.fixture.invalid"));
            serve(tls, steps).await;
        }
    });
    let inbox = c.discover(None).await.unwrap().items.remove(0);
    assert_eq!(inbox.id, "INBOX");
    let page = c.scan(&inbox.id, None).await.unwrap();
    assert_eq!(page.items[0].id, "712:27");
    let current = c.read(&inbox.id, &page.items[0].id).await.unwrap();
    assert_eq!(current, page.items[0]);
    assert_eq!(current.text.trim(), "Signed terms");
    assert_eq!(
        c.read(&inbox.id, &current.id).await,
        Err(Error::CursorExpired)
    );
    for result in [
        Ok(()),
        Err(Error::CursorExpired),
        Err(Error::Missing),
        Err(Error::Malformed),
        Err(Error::CursorExpired),
    ] {
        assert_eq!(
            c.verify_native_departure(&inbox.id, &current.id).await,
            result
        );
    }
    serving.await.unwrap();
}

#[tokio::test]
async fn imap_does_not_log_in_over_a_mismatched_tls_origin() {
    let (endpoint, server) = tls_fixture::Server::start("elsewhere.fixture.invalid").await;
    let mut c = Client::new(
        "imap",
        "imaps://mail.fixture.invalid",
        r#"{"username":"demouser","password":"sample-mail-pass"}"#,
    )
    .unwrap();
    let Backend::Imap(mailbox) = &mut c.0 else {
        unreachable!()
    };
    trust_fixture(mailbox, &endpoint);
    let serving = tokio::spawn(async move {
        assert!(server.accept().await.is_err());
    });
    assert_eq!(c.discover(None).await, Err(Error::Unavailable));
    serving.await.unwrap();
}

fn literal(uid: u32, flag: &str, body: &str) -> String {
    format!(
        "* 9 FETCH (UID {uid} FLAGS ({flag}) BODY[] {{{}}}\r\n{body})\r\n",
        body.len()
    )
}

#[tokio::test]
async fn selectable_mailboxes_and_unseen_mime_fetch_use_uids_and_no_writes() {
    let login = credentials();
    let body = concat!(
        "Subject: =?utf-8?B?UmVuZXdhbA==?=\r\nDate: Tue, 10 Nov 2026 18:00:00 GMT\r\n",
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n",
        "--b\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\nU2lnbmVkIHRlcm1z\r\n",
        "--b\r\nContent-Disposition: attachment; filename=notes.txt\r\nContent-Type: text/plain\r\n\r\nprivate file\r\n--b--\r\n"
    );
    let (mut c,server)=mock(&login,vec![
        ("LIST \"\" \"*\"","* LIST (\\Noselect) \"/\" \"private\"\r\n* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST () \"/\" \"Finance/Terms\"\r\n".into()),
        ("EXAMINE \"INBOX\"","* 5 EXISTS\r\n* OK [UIDVALIDITY 712] Folder\r\n".into()),
        ("UID SEARCH UNDELETED UID 1:*","* SEARCH 27\r\n".into()),
        ("UID FETCH 27 (UID FLAGS BODY.PEEK[])",literal(27,"",body)),
    ]).await;
    let folders = c.discover().await.unwrap();
    assert_eq!(folders.items.len(), 2);
    assert_eq!(mailbox_name(&folders.items[1].id).unwrap(), "Finance/Terms");
    let page = c.scan("INBOX", "INBOX", None).await.unwrap();
    assert_eq!(page.items[0].id, "712:27");
    assert_eq!(page.items[0].title, "Renewal");
    assert_eq!(page.items[0].text.trim(), "Signed terms");
    assert!(page.next.is_none());
    server.await.unwrap();
}

#[tokio::test]
async fn imap_invalidates_old_uidvalidity_before_fetching() {
    let login = credentials();
    let (mut c, server) = mock(
        &login,
        vec![("EXAMINE \"INBOX\"", "* OK [UIDVALIDITY 5] reset\r\n".into())],
    )
    .await;
    assert_eq!(
        c.scan(
            "INBOX",
            "INBOX",
            Some(Position {
                scope: revision(&["INBOX"]),
                generation: 4,
                first: 1,
                previous: [2, 3, 7, 8]
            })
        )
        .await,
        Err(Error::CursorExpired)
    );
    server.await.unwrap();
}

#[tokio::test]
async fn imap_rechecks_the_previous_uid_window_before_another_body_fetch() {
    let login = credentials();
    let examine = || {
        (
            "EXAMINE \"INBOX\"",
            "* OK [UIDVALIDITY 12] Folder\r\n".into(),
        )
    };
    let message = |uid| literal(uid, "", "Subject: Terms\r\n\r\nCurrent policy");
    let (mut session, server) = mock(
        &login,
        vec![
            examine(),
            (
                "UID SEARCH UNDELETED UID 1:*",
                "* SEARCH 4 8 9 15 16\r\n".into(),
            ),
            ("UID FETCH 4 (UID FLAGS BODY.PEEK[])", message(4)),
            ("UID FETCH 8 (UID FLAGS BODY.PEEK[])", message(8)),
            ("UID FETCH 9 (UID FLAGS BODY.PEEK[])", message(9)),
            ("UID FETCH 15 (UID FLAGS BODY.PEEK[])", message(15)),
            examine(),
            (
                "UID SEARCH UNDELETED UID 1:*",
                "* SEARCH 4 8 12 15 16\r\n".into(),
            ),
            examine(),
            (
                "UID SEARCH UNDELETED UID 1:*",
                "* SEARCH 4 8 9 15 16\r\n".into(),
            ),
            ("UID FETCH 16 (UID FLAGS BODY.PEEK[])", message(16)),
        ],
    )
    .await;
    let before = session.scan("INBOX", "INBOX", None).await.unwrap();
    let cursor = before.next.unwrap();
    assert!(matches!(
        Position::open(&cursor, "Other"),
        Err(Error::CursorExpired)
    ));
    assert!(matches!(
        Position::open("12:15", "INBOX"),
        Err(Error::CursorExpired)
    ));
    let resume = || Some(Position::open(&cursor, "INBOX").unwrap());
    assert_eq!(
        session.scan("INBOX", "INBOX", resume()).await,
        Err(Error::CursorExpired)
    );
    let last = session.scan("INBOX", "INBOX", resume()).await.unwrap();
    assert_eq!(last.items.len(), 1);
    assert_eq!(last.items[0].id, "12:16");
    assert!(last.next.is_none());
    server.await.unwrap();
}

#[tokio::test]
async fn imap_rejects_wrong_uid_deleted_body_reflected_password_and_oversized_literal() {
    let login = credentials();
    let body = "Subject: Notice\r\n\r\nTerms";
    let cases = [
        (literal(24, "", body), Error::Malformed),
        (literal(23, "\\Deleted", body), Error::Missing),
        (
            literal(23, "", "Subject: Notice\r\n\r\nsample-mail-pass"),
            Error::Malformed,
        ),
        (
            "* 3 FETCH (UID 23 FLAGS () BODY[] {1048577}\r\n".into(),
            Error::ResponseTooLarge,
        ),
    ];
    for (response, error) in cases {
        let (mut c, server) = mock(
            &login,
            vec![("UID FETCH 23 (UID FLAGS BODY.PEEK[])", response)],
        )
        .await;
        assert_eq!(c.fetch("INBOX", 7, 23).await, Err(error));
        server.await.unwrap();
    }
}

#[test]
fn mailbox_and_login_are_not_command_channels() {
    assert!(quote("inbox\r\nLOGOUT").is_err());
    assert_eq!(quote("he\"llo\\").unwrap().as_str(), "\"he\\\"llo\\\\\"");
    assert!(
        Mailbox::new(
            "imaps://mail.example.org",
            r#"{"username":"user","password":"test\r\ninvalid"}"#
        )
        .is_err()
    );
    assert!(message_key("3:18 ALL").is_err());
}
