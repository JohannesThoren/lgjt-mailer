// Copyright (c) 2026 Johannes Thorén. All rights reserved.
// Licensed under the LGJT License v1.1. See LICENSE in the project root.

use lgjt_mailer::{Config, build, mail, router};
use std::env::var;
use std::time::Duration;

fn required(name: &str) -> Result<String, String> {
    var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or(format!("{name} måste vara satt"))
}

fn or(name: &str, default: &str) -> String {
    var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or(default.into())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let admin_password = required("ADMIN_PASSWORD")?;
    if admin_password.len() < 12 {
        return Err("ADMIN_PASSWORD måste vara minst 12 tecken".into());
    }
    let app = build(Config {
        database: or("DATABASE_PATH", "mailer.db"),
        admin_password,
        cookie_secure: or("COOKIE_SECURE", "false") == "true",
        from: required("MAIL_FROM")?,
        allowed_from: or("ALLOWED_FROM", "")
            .split(',')
            .map(str::to_string)
            .collect(),
        send_interval: Duration::from_millis(or("SEND_INTERVAL_MS", "500").parse()?),
        smtp: mail::SmtpConfig {
            host: required("SMTP_HOST")?,
            port: or("SMTP_PORT", "587").parse()?,
            user: var("SMTP_USER").ok().filter(|v| !v.is_empty()),
            pass: var("SMTP_PASS").ok().filter(|v| !v.is_empty()),
            tls: or("SMTP_TLS", "starttls"),
        },
    })?;
    tokio::spawn(mail::worker(app.clone()));
    let listener = tokio::net::TcpListener::bind(or("BIND", "127.0.0.1:8080")).await?;
    println!("lgjt mailer lyssnar på http://{}", listener.local_addr()?);
    axum::serve(listener, router(app)).await?;
    Ok(())
}
