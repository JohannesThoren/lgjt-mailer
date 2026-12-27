// Copyright (c) 2026 Johannes Thorén. All rights reserved.
// Licensed under the LGJT License v1.1. See LICENSE in the project root.

//! SMTP och kön. Varje mottagare får ett eget mail.
use crate::{App, db};
use lettre::message::{Mailbox, Message, MultiPart, SinglePart, header::ContentType};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use std::time::Duration;

pub type Smtp = AsyncSmtpTransport<Tokio1Executor>;

pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub pass: Option<String>,
    /// "starttls", "tls" eller "none"
    pub tls: String,
}

pub fn transport(cfg: &SmtpConfig) -> Result<Smtp, String> {
    let builder = match cfg.tls.as_str() {
        "starttls" => Smtp::starttls_relay(&cfg.host).map_err(|e| e.to_string())?,
        "tls" => Smtp::relay(&cfg.host).map_err(|e| e.to_string())?,
        "none" => Smtp::builder_dangerous(&cfg.host),
        other => return Err(format!("okänt SMTP_TLS: {other}")),
    };
    let mut builder = builder
        .port(cfg.port)
        .timeout(Some(Duration::from_secs(30)));
    if let (Some(u), Some(p)) = (&cfg.user, &cfg.pass) {
        builder = builder.credentials(Credentials::new(u.clone(), p.clone()));
    }
    Ok(builder.build())
}

fn build(job: &db::Job) -> Result<Message, String> {
    let from: Mailbox = job
        .from
        .parse()
        .map_err(|e| format!("ogiltig avsändare: {e}"))?;
    let to: Mailbox = job
        .email
        .parse()
        .map_err(|e| format!("ogiltig adress: {e}"))?;
    let b = Message::builder().from(from).to(to).subject(&job.subject);
    match (&job.text, &job.html) {
        (Some(t), Some(h)) => b.multipart(MultiPart::alternative_plain_html(t.clone(), h.clone())),
        (None, Some(h)) => b.singlepart(
            SinglePart::builder()
                .header(ContentType::TEXT_HTML)
                .body(h.clone()),
        ),
        (t, None) => b
            .header(ContentType::TEXT_PLAIN)
            .body(t.clone().unwrap_or_default()),
    }
    .map_err(|e| e.to_string())
}

/// Skickar nästa mail i kön. `false` om inget väntar.
pub async fn send_next(app: &App) -> bool {
    let job = match db::next_job(&app.db()) {
        Ok(Some(job)) => job,
        Ok(None) => return false,
        Err(e) => {
            eprintln!("kön: {e}");
            return false;
        }
    };
    let error = match build(&job) {
        Err(e) => Some((e, true)),
        Ok(msg) => app
            .smtp
            .send(msg)
            .await
            .err()
            .map(|e| (e.to_string(), e.is_permanent())),
    };
    if let Err(e) = db::finish(&app.db(), &job, error) {
        eprintln!("kön: {e}");
        return false;
    }
    true
}

pub async fn worker(app: App) {
    loop {
        if send_next(&app).await {
            tokio::time::sleep(app.send_interval).await;
        } else {
            tokio::select! {
                _ = app.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    }
}
