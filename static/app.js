// Copyright (c) 2026 Johannes Thorén. All rights reserved.
// Licensed under the LGJT License v1.1. See LICENSE in the project root.

const $ = (id) => document.getElementById(id);
let openMessage = null;

function notice(text, error = false) {
  $("notice").textContent = text;
  $("notice").className = error ? "fel" : "";
}

async function api(method, url, body) {
  const res = await fetch(url, {
    method,
    headers: body ? { "content-type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  if (res.status === 401 && url !== "/ui/login") showLogin();
  const data = res.status === 204 ? null : await res.json().catch(() => null);
  if (!res.ok) throw new Error(data?.error ?? `fel ${res.status}`);
  return data;
}

// All text sätts med textContent, så innehåll från API:t kan aldrig bli HTML.
function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function row(...cells) {
  const tr = el("tr");
  for (const cell of cells) {
    const td = el("td");
    td.append(cell ?? "");
    tr.append(td);
  }
  return tr;
}

function button(text, className, onClick) {
  const b = el("button", text, className);
  b.type = "button";
  b.addEventListener("click", () => run(onClick));
  return b;
}

async function run(fn) {
  try { await fn(); } catch (e) { notice(e.message, true); }
}

const date = (s) => new Date(s * 1000).toLocaleString("sv-SE", { dateStyle: "short", timeStyle: "short" });

function badge(m) {
  if (m.failed) return el("span", `✕ ${m.failed} fel, ${m.sent}/${m.total}`, "badge badge-danger");
  if (m.sent < m.total) return el("span", `↻ ${m.sent}/${m.total}`, "badge badge-info");
  return el("span", `✓ ${m.sent}/${m.total}`, "badge badge-ok");
}

const STATUS = { sent: ["✓ skickat", "badge-ok"], queued: ["↻ i kö", "badge-info"], failed: ["✕ fel", "badge-danger"] };

async function loadMessages() {
  const list = await api("GET", "/ui/messages");
  $("messages").replaceChildren(...list.map((m) =>
    row(button(m.subject, "link", async () => { openMessage = m.id; await loadDetail(); }), m.from, m.source, date(m.created), badge(m))));
  if (openMessage) await loadDetail();
}

async function loadDetail() {
  const { recipients } = await api("GET", `/ui/messages/${openMessage}`);
  $("recipients").replaceChildren(...recipients.map((r) =>
    row(r.email, el("span", STATUS[r.status][0], `badge ${STATUS[r.status][1]}`), r.error)));
  $("detail").hidden = false;
}

async function loadSenders() {
  const { from, allowed_from } = await api("GET", "/ui/config");
  if (!$("from").value) $("from").value = from;
  const options = [from, ...allowed_from.filter((a) => !a.startsWith("@"))];
  $("senders").replaceChildren(...options.map((value) => {
    const option = el("option");
    option.value = value;
    return option;
  }));
  $("allowed").textContent = allowed_from.length ? `tillåtna: ${[from, ...allowed_from].join(", ")}` : "";
}

async function loadKeys() {
  const keys = await api("GET", "/ui/keys");
  $("keys").replaceChildren(...keys.map((k) =>
    row(k.name, date(k.created), k.revoked ? el("span", "spärrad", "badge") : button("Spärra", "btn btn-danger", async () => {
      if (!confirm(`Spärra nyckeln "${k.name}"? Det går inte att ångra.`)) return;
      await api("DELETE", `/ui/keys/${k.id}`);
      await loadKeys();
    }))));
}

function page() {
  const name = location.hash.slice(1);
  return ["skicka", "utskick", "nycklar"].includes(name) ? name : "skicka";
}

function showLogin() {
  for (const node of document.querySelectorAll("[data-page]")) node.hidden = true;
  $("login").hidden = false;
  $("logout").hidden = true;
}

async function show() {
  const current = page();
  // Kontrollerar inloggningen innan något visas.
  await api("GET", "/ui/keys");
  $("login").hidden = true;
  $("logout").hidden = false;
  for (const node of document.querySelectorAll("[data-page]")) node.hidden = node.dataset.page !== current;
  for (const a of document.querySelectorAll(".nav a")) {
    if (a.hash === `#${current}`) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
  $("secret").textContent = "";
  $("created").hidden = true;
  if (current === "skicka") await loadSenders();
  if (current === "utskick") await loadMessages();
  if (current === "nycklar") await loadKeys();
}

function onSubmit(id, fn) {
  $(id).addEventListener("submit", async (event) => {
    event.preventDefault();
    const submit = event.submitter;
    if (submit) submit.disabled = true;
    notice("");
    await run(fn);
    if (submit) submit.disabled = false;
  });
}

onSubmit("login", async () => {
  await api("POST", "/ui/login", { password: $("password").value });
  $("password").value = "";
  await show();
});

onSubmit("send", async () => {
  const to = $("to").value.split(/[\s,;]+/).filter(Boolean);
  if (!confirm(`Skicka till ${to.length} mottagare?`)) return;
  const res = await api("POST", "/ui/send", { from: $("from").value, to, subject: $("subject").value, text: $("text").value, html: $("html").value });
  $("send").reset();
  await loadSenders();
  notice(`✓ Utskick ${res.id} köat till ${res.recipients} mottagare.`);
});

onSubmit("newkey", async () => {
  const res = await api("POST", "/ui/keys", { name: $("keyname").value });
  $("keyname").value = "";
  await loadKeys();
  $("secret").textContent = res.key;
  $("created").hidden = false;
});

$("logout").addEventListener("click", () => run(async () => {
  await api("POST", "/ui/logout");
  showLogin();
}));

addEventListener("hashchange", () => { notice(""); run(show); });
setInterval(() => {
  if (page() === "utskick" && !$("logout").hidden) run(loadMessages);
}, 5000);
run(async () => {
  try { await show(); } catch (e) { if ($("login").hidden) throw e; }
});
