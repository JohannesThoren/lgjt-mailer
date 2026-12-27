// Copyright (c) 2026 Johannes Thorén. All rights reserved.
// Licensed under the LGJT License v1.1. See LICENSE in the project root.

//! Hela vägen: HTTP → kö → en låtsad SMTP-server.
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use lgjt_mailer::{App, Config, build, mail, router};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;

/// Tar emot mail. Adresser med "nej@" nekas permanent, "senare@" tillfälligt.
async fn fake_smtp() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mails = Arc::new(Mutex::new(Vec::new()));
    let store = mails.clone();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let store = store.clone();
            tokio::spawn(async move {
                let (r, mut w) = socket.into_split();
                let mut lines = BufReader::new(r).lines();
                w.write_all(b"220 test\r\n").await.unwrap();
                let mut data: Option<String> = None;
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply = if let Some(body) = data.as_mut() {
                        if line != "." {
                            body.push_str(&line);
                            body.push('\n');
                            continue;
                        }
                        store.lock().unwrap().push(data.take().unwrap());
                        "250 ok"
                    } else if line.starts_with("RCPT") && line.contains("nej@") {
                        "550 finns inte"
                    } else if line.starts_with("RCPT") && line.contains("senare@") {
                        "450 kom tillbaka"
                    } else if line == "DATA" {
                        data = Some(String::new());
                        "354 go"
                    } else {
                        "250 ok"
                    };
                    if w.write_all(format!("{reply}\r\n").as_bytes())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    });
    (port, mails)
}

async fn app(port: u16) -> App {
    build(Config {
        database: ":memory:".into(),
        admin_password: "hemligt-testlösen".into(),
        cookie_secure: false,
        from: "lgjt mailer <mailer@example.com>".into(),
        allowed_from: vec!["@lgjt.xyz".into(), "larm@example.org".into()],
        send_interval: Duration::ZERO,
        smtp: mail::SmtpConfig {
            host: "127.0.0.1".into(),
            port,
            user: None,
            pass: None,
            tls: "none".into(),
        },
    })
    .unwrap()
}

async fn call(
    app: &App,
    method: &str,
    uri: &str,
    auth: (&str, &str),
    body: Option<Value>,
) -> (StatusCode, Option<String>, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .header(auth.0, auth.1);
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let body = body.map(|b| Body::from(b.to_string())).unwrap_or_default();
    let res = router(app.clone())
        .oneshot(req.body(body).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let cookie = res
        .headers()
        .get("set-cookie")
        .map(|v| v.to_str().unwrap().split(';').next().unwrap().to_string());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        cookie,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn login(app: &App) -> String {
    let (status, cookie, _) = call(
        app,
        "POST",
        "/ui/login",
        ("x-a", "b"),
        Some(json!({"password": "hemligt-testlösen"})),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    cookie.unwrap()
}

async fn new_key(app: &App, cookie: &str, name: &str) -> String {
    let (status, _, body) = call(
        app,
        "POST",
        "/ui/keys",
        ("cookie", cookie),
        Some(json!({"name": name})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    format!("Bearer {}", body["key"].as_str().unwrap())
}

#[tokio::test]
async fn skickar_ett_mail_per_mottagare_och_redovisar_status() {
    let (port, mails) = fake_smtp().await;
    let app = app(port).await;
    let cookie = login(&app).await;
    let key = new_key(&app, &cookie, "test").await;

    let msg = json!({"to": ["a@example.com", "b@example.com", "A@example.com", "nej@example.com", "senare@example.com"],
                     "subject": "Hej åäö", "text": "ren text", "html": "<p>html</p>"});
    let (status, _, body) = call(
        &app,
        "POST",
        "/api/send",
        ("authorization", &key),
        Some(msg),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["recipients"], 4);

    while mail::send_next(&app).await {}

    let mails = mails.lock().unwrap().clone();
    assert_eq!(mails.len(), 2);
    assert!(mails[0].contains("To: a@example.com") && !mails[0].contains("b@example.com"));
    assert!(mails[0].contains("multipart/alternative"));

    let uri = format!("/api/messages/{}", body["id"]);
    let (_, _, s) = call(&app, "GET", &uri, ("authorization", &key), None).await;
    let states: Vec<_> = s["recipients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["sent", "sent", "failed", "queued"]);

    let other = new_key(&app, &cookie, "annan").await;
    assert_eq!(
        call(&app, "GET", &uri, ("authorization", &other), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn nekar_obehöriga_och_ogiltiga_anrop() {
    let app = app(1).await;
    let ok = json!({"to": ["a@example.com"], "subject": "s", "text": "t"});
    let none = ("x-a", "b");
    assert_eq!(
        call(&app, "POST", "/api/send", none, Some(ok.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "POST", "/ui/send", none, Some(ok.clone()))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(&app, "GET", "/ui/keys", none, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/ui/login",
            none,
            Some(json!({"password": "fel"}))
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );

    let cookie = login(&app).await;
    let key = new_key(&app, &cookie, "k").await;
    for bad in [
        json!({"to": [], "subject": "s", "text": "t"}),
        json!({"to": ["inte-en-adress"], "subject": "s", "text": "t"}),
        json!({"to": ["a@example.com"], "subject": "s\r\nBcc: x@example.com", "text": "t"}),
        json!({"to": ["a@example.com"], "subject": "s"}),
    ] {
        assert_eq!(
            call(
                &app,
                "POST",
                "/api/send",
                ("authorization", &key),
                Some(bad)
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
    }

    let (_, _, keys) = call(&app, "GET", "/ui/keys", ("cookie", &cookie), None).await;
    let uri = format!("/ui/keys/{}", keys[0]["id"]);
    assert_eq!(
        call(&app, "DELETE", &uri, ("cookie", &cookie), None)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        call(&app, "POST", "/api/send", ("authorization", &key), Some(ok))
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );

    call(&app, "POST", "/ui/logout", ("cookie", &cookie), None).await;
    assert_eq!(
        call(&app, "GET", "/ui/keys", ("cookie", &cookie), None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn avsändaren_kan_väljas_bland_de_tillåtna() {
    let (port, mails) = fake_smtp().await;
    let app = app(port).await;
    let cookie = login(&app).await;
    let send = |from: Option<&str>| {
        let mut msg = json!({"to": ["a@example.com"], "subject": "s", "text": "t"});
        if let Some(from) = from {
            msg["from"] = from.into();
        }
        call(&app, "POST", "/ui/send", ("cookie", &cookie), Some(msg))
    };

    for from in [
        None,
        Some("Tellus <tellus@LGJT.xyz>"),
        Some("larm@example.org"),
    ] {
        assert_eq!(send(from).await.0, StatusCode::ACCEPTED, "{from:?}");
    }
    for from in [
        "annan@example.org",
        "x@evil.lgjt.xyz.example",
        "x@sub.lgjt.xyz",
    ] {
        assert_eq!(send(Some(from)).await.0, StatusCode::FORBIDDEN, "{from}");
    }
    assert_eq!(send(Some("trasig")).await.0, StatusCode::BAD_REQUEST);

    while mail::send_next(&app).await {}
    let mails = mails.lock().unwrap();
    assert_eq!(mails.len(), 3);
    assert!(mails[0].contains("mailer@example.com"));
    assert!(mails[1].contains("tellus@LGJT.xyz"));
    assert!(mails[2].contains("From: larm@example.org"));
}

#[tokio::test]
async fn mallar_fylls_i_och_värden_escapas_i_html() {
    let (port, mails) = fake_smtp().await;
    let app = app(port).await;
    let cookie = login(&app).await;
    let ui = ("cookie", cookie.as_str());
    let tpl = json!({"name": "larm", "subject": "Larm: {{ server }}", "text": "{{server}} säger {{besked}}",
                     "html": "<p>{{besked}}</p><style>a{{ a.b }}</style>"});
    let (status, _, saved) = call(&app, "POST", "/ui/templates", ui, Some(tpl.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        call(&app, "POST", "/ui/templates", ui, Some(tpl.clone()))
            .await
            .0,
        StatusCode::CONFLICT
    );

    let key = new_key(&app, &cookie, "k").await;
    let auth = ("authorization", key.as_str());
    let (_, _, list) = call(&app, "GET", "/api/templates", auth, None).await;
    assert_eq!(list[0]["variables"], json!(["server", "besked"]));

    let missing =
        json!({"to": ["a@example.com"], "template": "larm", "vars": {"server": "tellus"}});
    let (status, _, body) = call(&app, "POST", "/api/send", auth, Some(missing)).await;
    assert_eq!(
        (status, body["error"].as_str().unwrap()),
        (StatusCode::BAD_REQUEST, "variabler saknas: besked")
    );

    let inject = json!({"to": ["a@example.com"], "template": "larm", "vars": {"server": "x\r\nBcc: b@example.com", "besked": "hej"}});
    assert_eq!(
        call(&app, "POST", "/api/send", auth, Some(inject)).await.0,
        StatusCode::BAD_REQUEST
    );

    let ok = json!({"to": ["a@example.com"], "template": "larm", "vars": {"server": "tellus", "besked": "<b>{{server}}</b>"}});
    assert_eq!(
        call(&app, "POST", "/api/send", auth, Some(ok)).await.0,
        StatusCode::ACCEPTED
    );
    while mail::send_next(&app).await {}
    let mail = mails.lock().unwrap()[0].clone();
    assert!(mail.contains("Subject: Larm: tellus"), "{mail}");
    // Texten lämnas orörd, html escapas, och värdet expanderas inte en gång till.
    assert!(mail.contains("<b>{{server}}</b>"), "{mail}");
    assert!(mail.contains("&lt;b&gt;{{server}}&lt;/b&gt;"), "{mail}");

    let uri = format!("/ui/templates/{}", saved["id"]);
    assert_eq!(
        call(&app, "PUT", &uri, ui, Some(tpl)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        call(&app, "DELETE", &uri, ui, None).await.0,
        StatusCode::NO_CONTENT
    );
    let left = call(&app, "GET", "/api/templates", auth, None).await.2;
    assert_eq!(left.as_array().unwrap().len(), 2);
    assert_eq!(left[0]["name"], "lgjt");
}

#[test]
fn egna_fält_hittas_i_skrivordning() {
    let found = lgjt_mailer::template::variables([
        "{{Antal filer}} på {{ server-namn }}",
        "{{ö}} {{Antal filer}}",
    ]);
    assert_eq!(found, ["Antal filer", "server-namn", "ö"]);
}

#[tokio::test]
async fn lgjt_mallen_skickas_med_loggan_inbakad() {
    let (port, mails) = fake_smtp().await;
    let app = app(port).await;
    let cookie = login(&app).await;
    let msg = json!({"to": ["a@example.com"], "template": "lgjt", "vars": {"rubrik": "Hej", "meddelande": "Test"}});
    let (status, _, _) = call(&app, "POST", "/ui/send", ("cookie", &cookie), Some(msg)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    while mail::send_next(&app).await {}
    let mail = mails.lock().unwrap()[0].clone();
    for part in [
        "multipart/alternative",
        "multipart/related",
        "Content-ID: <lgjt-logo>",
        "image/png",
    ] {
        assert!(mail.contains(part), "{part}: {mail}");
    }
}

#[tokio::test]
async fn lösenordskoden_fylls_i() {
    let (port, _) = fake_smtp().await;
    let app = app(port).await;
    let cookie = login(&app).await;
    let (_, _, list) = call(&app, "GET", "/ui/templates", ("cookie", &cookie), None).await;
    let t = list
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "lösenordskod")
        .unwrap();
    assert_eq!(t["variables"], json!(["kod", "giltighetstid"]));
}
