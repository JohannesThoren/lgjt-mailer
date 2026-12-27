// Copyright (c) 2026 Johannes Thorén. All rights reserved.
// Licensed under the LGJT License v1.1. See LICENSE in the project root.

//! Mallar med `{{variabel}}`.
use std::collections::HashMap;

/// Delar upp `s` i text och variabler. Namn får ha bokstäver, siffror, mellanslag, `_` och `-`.
/// Annat mellan klamrar (t.ex. `{{ a.b }}`) är vanlig text.
fn parts(mut s: &str) -> Vec<(&str, Option<&str>)> {
    let mut out = Vec::new();
    while let Some(start) = s.find("{{") {
        let inner = &s[start + 2..];
        let name = inner.find("}}").map(|end| (inner[..end].trim(), end));
        match name {
            Some((n, end))
                if !n.is_empty()
                    && n.chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ')) =>
            {
                out.push((&s[..start], Some(n)));
                s = &inner[end + 2..];
            }
            _ => {
                out.push((&s[..start + 1], None));
                s = &s[start + 1..];
            }
        }
    }
    out.push((s, None));
    out
}

/// Mallens fält i den ordning de först förekommer.
pub fn variables<'a>(sources: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for (_, variable) in sources.into_iter().flat_map(parts) {
        if let Some(name) = variable
            && !found.iter().any(|f| f == name)
        {
            found.push(name.to_string());
        }
    }
    found
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Sätter in värdena i ett svep, så ett värde kan aldrig tolkas som en ny variabel.
/// Saknade variabler lämnas kvar som `{{namn}}`.
pub fn render(source: &str, vars: &HashMap<String, String>, html: bool) -> String {
    let mut out = String::new();
    for (text, variable) in parts(source) {
        out.push_str(text);
        if let Some(name) = variable {
            match vars.get(name) {
                Some(v) if html => out.push_str(&escape(v)),
                Some(v) => out.push_str(v),
                None => out.push_str(&format!("{{{{{name}}}}}")),
            }
        }
    }
    out
}
