// Copyright (c) 2026 Johannes Thorén. All rights reserved.
// Licensed under the LGJT License v1.1. See LICENSE in the project root.

//! SQLite: API-nycklar, utskick och status per mottagare.
use rusqlite::{Connection, OptionalExtension, Result, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

pub const MAX_ATTEMPTS: i64 = 4;

#[derive(Serialize)]
pub struct Template {
    pub id: i64,
    pub name: String,
    pub subject: String,
    pub text: Option<String>,
    pub html: Option<String>,
}

#[derive(Serialize)]
pub struct Key {
    pub id: i64,
    pub name: String,
    pub created: i64,
    pub revoked: bool,
}

#[derive(Serialize)]
pub struct Summary {
    pub id: i64,
    pub from: String,
    pub subject: String,
    pub source: String,
    pub created: i64,
    pub total: i64,
    pub sent: i64,
    pub failed: i64,
}

#[derive(Serialize)]
pub struct Recipient {
    pub email: String,
    pub status: String,
    pub attempts: i64,
    pub error: Option<String>,
}

pub struct Job {
    pub id: i64,
    pub from: String,
    pub email: String,
    pub subject: String,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attempts: i64,
}

pub fn open(path: &str) -> Result<Connection> {
    let c = Connection::open(path)?;
    // De inbyggda mallarna läggs bara in när mallarna skapas, så borttagna mallar förblir borta.
    let new_templates = !c.table_exists(None, "templates")?;
    c.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
         CREATE TABLE IF NOT EXISTS api_keys(id INTEGER PRIMARY KEY, name TEXT NOT NULL, hash TEXT NOT NULL UNIQUE,
             created INTEGER NOT NULL DEFAULT (unixepoch()), revoked INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE IF NOT EXISTS messages(id INTEGER PRIMARY KEY, sender TEXT NOT NULL, subject TEXT NOT NULL, text TEXT, html TEXT,
             key_id INTEGER REFERENCES api_keys(id), created INTEGER NOT NULL DEFAULT (unixepoch()));
         CREATE TABLE IF NOT EXISTS recipients(id INTEGER PRIMARY KEY, message_id INTEGER NOT NULL REFERENCES messages(id),
             email TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'queued', attempts INTEGER NOT NULL DEFAULT 0,
             next_attempt INTEGER NOT NULL DEFAULT 0, error TEXT);
         CREATE TABLE IF NOT EXISTS templates(id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, subject TEXT NOT NULL,
             text TEXT, html TEXT);
         CREATE INDEX IF NOT EXISTS recipients_queue ON recipients(status, next_attempt);",
    )?;
    if new_templates {
        save_template(
            &c,
            None,
            "lgjt",
            "{{rubrik}}",
            Some(include_str!("../static/lgjt-mall.txt")),
            Some(include_str!("../static/lgjt-mall.html")),
        )?;
        save_template(
            &c,
            None,
            "lösenordskod",
            "Din kod för att återställa lösenordet",
            Some(include_str!("../static/kod-mall.txt")),
            Some(include_str!("../static/kod-mall.html")),
        )?;
    }
    Ok(c)
}

pub fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn add_key(c: &Connection, name: &str, token: &str) -> Result<()> {
    c.execute(
        "INSERT INTO api_keys(name, hash) VALUES(?1, ?2)",
        params![name, hash(token)],
    )?;
    Ok(())
}

pub fn find_key(c: &Connection, token: &str) -> Result<Option<i64>> {
    c.query_row(
        "SELECT id FROM api_keys WHERE hash=?1 AND revoked=0",
        [hash(token)],
        |r| r.get(0),
    )
    .optional()
}

pub fn keys(c: &Connection) -> Result<Vec<Key>> {
    c.prepare("SELECT id, name, created, revoked FROM api_keys ORDER BY id DESC")?
        .query_map([], |r| {
            Ok(Key {
                id: r.get(0)?,
                name: r.get(1)?,
                created: r.get(2)?,
                revoked: r.get(3)?,
            })
        })?
        .collect()
}

pub fn revoke_key(c: &Connection, id: i64) -> Result<()> {
    c.execute("UPDATE api_keys SET revoked=1 WHERE id=?1", [id])?;
    Ok(())
}

pub fn enqueue(
    c: &mut Connection,
    from: &str,
    subject: &str,
    text: Option<&str>,
    html: Option<&str>,
    to: &[String],
    key: Option<i64>,
) -> Result<i64> {
    let tx = c.transaction()?;
    tx.execute(
        "INSERT INTO messages(sender, subject, text, html, key_id) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![from, subject, text, html, key],
    )?;
    let id = tx.last_insert_rowid();
    for email in to {
        tx.execute(
            "INSERT INTO recipients(message_id, email) VALUES(?1, ?2)",
            params![id, email],
        )?;
    }
    tx.commit()?;
    Ok(id)
}

/// `key = None` ger alla utskick (webben), annars bara nyckelns egna.
pub fn summaries(c: &Connection, key: Option<i64>, id: Option<i64>) -> Result<Vec<Summary>> {
    c.prepare(
        "SELECT m.id, m.subject, COALESCE(k.name, 'webb'), m.created, COUNT(r.id),
                SUM(r.status='sent'), SUM(r.status='failed'), m.sender
         FROM messages m JOIN recipients r ON r.message_id=m.id LEFT JOIN api_keys k ON k.id=m.key_id
         WHERE (?1 IS NULL OR m.key_id=?1) AND (?2 IS NULL OR m.id=?2)
         GROUP BY m.id ORDER BY m.id DESC LIMIT 100",
    )?
    .query_map(params![key, id], |r| {
        Ok(Summary { id: r.get(0)?, subject: r.get(1)?, source: r.get(2)?, created: r.get(3)?, total: r.get(4)?, sent: r.get(5)?, failed: r.get(6)?, from: r.get(7)? })
    })?
    .collect()
}

pub fn recipients(c: &Connection, message: i64) -> Result<Vec<Recipient>> {
    c.prepare(
        "SELECT email, status, attempts, error FROM recipients WHERE message_id=?1 ORDER BY id",
    )?
    .query_map([message], |r| {
        Ok(Recipient {
            email: r.get(0)?,
            status: r.get(1)?,
            attempts: r.get(2)?,
            error: r.get(3)?,
        })
    })?
    .collect()
}

pub fn next_job(c: &Connection) -> Result<Option<Job>> {
    c.query_row(
        "SELECT r.id, r.email, m.subject, m.text, m.html, r.attempts, m.sender FROM recipients r JOIN messages m ON m.id=r.message_id
         WHERE r.status='queued' AND r.next_attempt<=unixepoch() ORDER BY r.next_attempt, r.id LIMIT 1",
        [],
        |r| Ok(Job { id: r.get(0)?, email: r.get(1)?, subject: r.get(2)?, text: r.get(3)?, html: r.get(4)?, attempts: r.get(5)?, from: r.get(6)? }),
    )
    .optional()
}

/// `error = None` betyder skickat. Tillfälliga fel försöks igen efter 1, 4 och 16 minuter.
pub fn finish(c: &Connection, job: &Job, error: Option<(String, bool)>) -> Result<()> {
    let attempts = job.attempts + 1;
    let (status, delay, error) = match error {
        None => ("sent", 0, None),
        Some((e, permanent)) if permanent || attempts >= MAX_ATTEMPTS => ("failed", 0, Some(e)),
        Some((e, _)) => ("queued", 60 * 4i64.pow(job.attempts as u32), Some(e)),
    };
    c.execute(
        "UPDATE recipients SET status=?1, attempts=?2, next_attempt=unixepoch()+?3, error=?4 WHERE id=?5",
        params![status, attempts, delay, error, job.id],
    )?;
    Ok(())
}

fn template_row(r: &rusqlite::Row) -> Result<Template> {
    Ok(Template {
        id: r.get(0)?,
        name: r.get(1)?,
        subject: r.get(2)?,
        text: r.get(3)?,
        html: r.get(4)?,
    })
}

pub fn templates(c: &Connection) -> Result<Vec<Template>> {
    c.prepare("SELECT id, name, subject, text, html FROM templates ORDER BY name")?
        .query_map([], template_row)?
        .collect()
}

pub fn template(c: &Connection, name: &str) -> Result<Option<Template>> {
    c.query_row(
        "SELECT id, name, subject, text, html FROM templates WHERE name=?1",
        [name],
        template_row,
    )
    .optional()
}

/// `id = None` skapar en ny mall. Returnerar mallens id, eller `None` om `id` inte finns.
pub fn save_template(
    c: &Connection,
    id: Option<i64>,
    name: &str,
    subject: &str,
    text: Option<&str>,
    html: Option<&str>,
) -> Result<Option<i64>> {
    match id {
        None => {
            c.execute(
                "INSERT INTO templates(name, subject, text, html) VALUES(?1, ?2, ?3, ?4)",
                params![name, subject, text, html],
            )?;
            Ok(Some(c.last_insert_rowid()))
        }
        Some(id) => {
            let n = c.execute(
                "UPDATE templates SET name=?1, subject=?2, text=?3, html=?4 WHERE id=?5",
                params![name, subject, text, html, id],
            )?;
            Ok((n > 0).then_some(id))
        }
    }
}

pub fn delete_template(c: &Connection, id: i64) -> Result<()> {
    c.execute("DELETE FROM templates WHERE id=?1", [id])?;
    Ok(())
}
