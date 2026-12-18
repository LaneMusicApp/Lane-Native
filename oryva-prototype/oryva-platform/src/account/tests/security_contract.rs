use super::*;
use std::io::{BufRead, BufReader, Read, Write};

type Reply = (&'static str, u16, &'static str);

fn mock(replies: Vec<Reply>) -> (AccountClient, std::thread::JoinHandle<Vec<Value>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = fixture_client();
    client.test_origin = Some(format!("http://{}", listener.local_addr().unwrap()));
    client.http = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let server = std::thread::spawn(move || {
        let mut rotated = false;
        replies.into_iter().map(|(route, status, response)| {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = BufReader::new(&socket);
            let mut lines = reader.by_ref().lines().map(Result::unwrap);
            assert_eq!(lines.next().unwrap(), format!("{route} HTTP/1.1"));
            let headers: Vec<_> = lines.take_while(|l| !l.is_empty()).map(|l| l.to_lowercase()).collect();
            let size = headers.iter().find_map(|line| line.strip_prefix("content-length: "))
                .unwrap_or("0").parse().unwrap();
            let mut bytes = vec![0; size];
            reader.read_exact(&mut bytes).unwrap();
            let body = if size == 0 { Value::Null } else { serde_json::from_slice(&bytes).unwrap() };
            if route == "POST /v1/auth/refresh" {
                assert!(!headers.iter().any(|h| h.starts_with("authorization:")));
                assert_eq!(body, json!({"refreshToken":"r"}));
                rotated = true;
            } else {
                let expected = if rotated { "b" } else { "a" };
                assert!(headers.contains(&format!("authorization: bearer {expected}")));
            }
            write!(socket, "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
            body
        }).collect()
    });
    (client, server)
}

const FLAGS: &str = "GET /v1/me/security-capabilities";
const REFRESH: Reply = (
    "POST /v1/auth/refresh",
    200,
    r#"{"accessToken":"b","refreshToken":"s"}"#,
);
const REQUIRED: &str = r#"{"code":"SESSION_REFRESH_REQUIRED"}"#;
const OTHERS: &str = "POST /v1/me/sessions/revoke-others";
const CODES: Reply = (
    "POST /v1/me/email-change/code",
    202,
    r#"{
    "current":{"challenge":"00000000-0000-0000-0000-000000000001","retryAfter":12},
    "next":{"challenge":"00000000-0000-0000-0000-000000000002","retryAfter":30}}"#,
);

#[test]
fn capabilities_fail_closed_and_legacy_never_requests_them() {
    let (mut client, server) = mock(vec![
        (FLAGS, 404, "{}"),
        (FLAGS, 200, r#"{"emailChange":true}"#),
        (FLAGS, 200, r#"{"sessions":true,"emailChange":false}"#),
        (FLAGS, 500, "{}"),
    ]);
    let flags = client.security_capabilities().unwrap();
    assert!(!flags.sessions && !flags.email_change);
    let flags = client.security_capabilities().unwrap();
    assert!(!flags.sessions && flags.email_change);
    let flags = client.security_capabilities().unwrap();
    assert!(flags.sessions && !flags.email_change);
    assert!(client.security_capabilities().is_err());
    server.join().unwrap();
    client.session.as_mut().unwrap().backend = Backend::Liner;
    assert!(matches!(
        client.security_capabilities(),
        Err(Error::Expired)
    ));
}

#[test]
fn current_session_survives_single_and_bulk_revocation_after_rotation() {
    let (mut client, server) = mock(vec![
        (
            "GET /v1/me/sessions",
            200,
            r#"{"sessions":[
            {"id":"here","current":true,"online":true,"platform":"linux","lastSeenAt":null},
            {"id":"there","current":false,"online":false}]}"#,
        ),
        ("DELETE /v1/me/sessions/there", 204, ""),
        (OTHERS, 409, REQUIRED),
        REFRESH,
        (OTHERS, 200, r#"{"revoked":2}"#),
        (
            "GET /v1/me/sessions",
            200,
            r#"{"sessions":[{"id":"here","current":true,"online":true}]}"#,
        ),
    ]);
    let rows = client.sessions().unwrap();
    assert!(client.revoke_session(&rows[0]).is_err());
    client.revoke_session(&rows[1]).unwrap();
    assert_eq!(client.revoke_others().unwrap(), 2);
    assert_eq!(client.sessions().unwrap()[0].id, "here");
    assert!(client.has_session() && !client.session_dirty);
    let saved = client
        .vault
        .get_password(VAULT_SERVICE, VAULT_ENTRY)
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Session>(&saved)
            .unwrap()
            .tokens
            .refresh_token,
        "s"
    );
    server.join().unwrap();
}

#[test]
fn repeated_refresh_required_and_unrelated_conflict_do_not_logout_or_loop() {
    let (mut client, server) = mock(vec![
        (OTHERS, 409, REQUIRED),
        REFRESH,
        (OTHERS, 409, REQUIRED),
        (OTHERS, 409, r#"{"code":"CONFLICT"}"#),
    ]);
    for _ in 0..2 {
        assert!(matches!(
            client.revoke_others(),
            Err(Error::Http { status: 409, .. })
        ));
        assert!(client.has_session());
    }
    server.join().unwrap();
}

#[test]
fn email_change_requires_both_codes_and_exact_status_then_reloads_profile() {
    let (mut client, server) = mock(vec![
        CODES,
        (
            "PATCH /v1/me/email",
            400,
            r#"{"code":"INVALID_EMAIL_CODE"}"#,
        ),
        (
            "GET /v1/me",
            200,
            r#"{"id":"1","email":"a@example.invalid"}"#,
        ),
        CODES,
        ("PATCH /v1/me/email", 200, "null"),
        CODES,
        ("PATCH /v1/me/email", 409, REQUIRED),
        REFRESH,
        ("PATCH /v1/me/email", 204, ""),
        (
            "GET /v1/me",
            200,
            r#"{"id":"1","email":"b@example.invalid"}"#,
        ),
    ]);
    let address = "b@example.invalid";
    let pair = client.email_change_codes(address).unwrap();
    assert!(matches!(
        client.change_email(address, pair, "123456", "000000"),
        Err(Error::Http {
            code: Some(ErrorCode::InvalidEmailCode),
            ..
        })
    ));
    assert_eq!(
        client.me().unwrap().email.as_deref(),
        Some("a@example.invalid")
    );
    let pair = client.email_change_codes(address).unwrap();
    assert!(matches!(
        client.change_email(address, pair, "123456", "654321"),
        Err(Error::InvalidResponse)
    ));
    let pair = client.email_change_codes(address).unwrap();
    client
        .change_email(address, pair, "123456", "654321")
        .unwrap();
    assert_eq!(client.me().unwrap().email.as_deref(), Some(address));
    let requests = server.join().unwrap();
    assert_eq!(requests[0], json!({"newEmail":address}));
    assert_eq!(
        requests[6],
        json!({"newEmail":address,
        "current":{"challenge":"00000000-0000-0000-0000-000000000001","code":"123456"},
        "next":{"challenge":"00000000-0000-0000-0000-000000000002","code":"654321"}})
    );
    assert_eq!(requests[6], requests[8]);
}
