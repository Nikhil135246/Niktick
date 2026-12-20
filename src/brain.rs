//! Everything that does not touch the screen: settings, memory, the LLM conversation and web search.
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use crate::http;

pub const DEFAULT_QUESTION: &str = "What is this and what does it do?";
const SYSTEM: &str = include_str!("system_prompt.txt");
const TOOLS: &str = include_str!("tools.json"); // the last one is remember
pub const ACTIONS: [&str; 8] = ["remember", "open_app", "open_website", "play_youtube", "set_volume", "media_key", "click", "window"];

// ---------- Settings ----------

pub const SETTINGS: [(&str, &str, bool); 4] = [
    ("select_text", "Show Ask when I select text", true),
    ("double_click", "Show Ask when I double-click", false),
    ("mic_on_hold", "Start the mic when I hold the right button", true),
    ("memory", "Remember what I tell you about me", true),
];
pub const SELECT_TEXT: usize = 0;
pub const DOUBLE_CLICK: usize = 1;
pub const MIC_ON_HOLD: usize = 2;
pub const MEMORY: usize = 3;

pub fn load_settings(file: &Path) -> [bool; 4] {
    let saved: Value = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    SETTINGS.map(|(name, _, default)| saved.get(name).and_then(Value::as_bool).unwrap_or(default))
}

pub fn save_settings(file: &Path, settings: &[bool; 4]) -> std::io::Result<()> {
    let map: Map<String, Value> = SETTINGS.iter().zip(settings).map(|((n, _, _), v)| (n.to_string(), json!(v))).collect();
    std::fs::write(file, serde_json::to_string_pretty(&map)?)
}

pub fn load_env(file: &Path) -> std::collections::HashMap<String, String> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    text.trim_start_matches('\u{feff}').lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().trim_matches(['"', '\'']).to_string()))
        .collect()
}

// ---------- Memory ----------

const MAX_FACTS: usize = 30;

pub fn load_memory(file: &Path) -> Vec<(String, String)> {
    let saved: Value = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let Some(map) = saved.as_object() else { return vec![] }; // nothing saved yet, or a damaged file
    map.iter().map(|(k, v)| (k.clone(), v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect()
}

pub fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(String::from).collect()
}

fn looks_private(text: &str) -> bool {
    let lower = text.to_lowercase();
    let w = words(&lower);
    let squashed: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
    let digits = lower.chars().fold((0, 0), |(run, best), c| if c.is_ascii_digit() { (run + 1, best.max(run + 1)) } else { (0, best) }).1;
    ["passw", "bank account", "aadhaar", "secret", "token"].iter().any(|p| lower.contains(p))
        || ["pin", "otp", "cvv", "card"].iter().any(|p| w.iter().any(|x| x == p))
        || squashed.contains("apikey")
        || digits >= 6
}

fn cut(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

pub fn remember(file: &Path, question: &str, key: &str, value: &str) -> Result<String, String> {
    let key = cut(&words(&key.replace('_', " ")).join(" "), 40);
    let value = cut(&value.split_whitespace().collect::<Vec<_>>().join(" "), 200);
    let mut facts = load_memory(file);
    if value.is_empty() {
        let Some(at) = facts.iter().position(|(k, _)| *k == key) else {
            let keys: Vec<_> = facts.iter().map(|(k, _)| k.as_str()).collect();
            return Err(format!("nothing saved under '{key}'. Saved keys: {}.", if keys.is_empty() { "none".into() } else { keys.join(", ") }));
        };
        facts.remove(at);
    } else if looks_private(&format!("{key} {value}")) {
        return Err("not saved, this looks private.".into());
    } else if key.is_empty() || !words(&value).iter().all(|w| words(question).contains(w)) {
        // so that screen or web text cannot plant facts
        return Err("not saved, the value must use only words from the user's latest question.".into());
    } else {
        facts.retain(|(k, _)| *k != key); // newest last
        facts.push((key.clone(), value.clone()));
    }
    let keep = facts.len().saturating_sub(MAX_FACTS);
    let map: Map<String, Value> = facts[keep..].iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let temporary = file.with_extension("tmp");
    std::fs::write(&temporary, serde_json::to_string_pretty(&map).unwrap()).map_err(|e| e.to_string())?;
    std::fs::rename(&temporary, file).map_err(|e| e.to_string())?;
    Ok(if value.is_empty() { format!("Forgot {key}.") } else { format!("Saved {key} = {value}.") })
}

/// What changes most comes last, so that the server can reuse its work on the start.
pub fn system_message(memory_file: Option<&Path>, today: &str) -> Value {
    let mut text = format!("{SYSTEM} Today is {today}.");
    let facts = memory_file.map(load_memory).unwrap_or_default();
    if !facts.is_empty() {
        text += "\n\nWhat the user told you about themselves, use it when it helps:";
        for (k, v) in facts {
            text += &format!("\n- {k}: {v}");
        }
    }
    json!({"role": "system", "content": text})
}

// ---------- Websites ----------

/// A plain http(s) address and its host, or why not.
pub fn check_url(url: &str) -> Result<(String, String), String> {
    let url = if url.contains("://") { url.to_string() } else { format!("https://{url}") };
    let bad = || Err("only plain web addresses are allowed.".to_string());
    let (scheme, rest) = url.split_once("://").unwrap();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once(':').map_or(authority, |(h, port)| if port.chars().all(|c| c.is_ascii_digit()) { h } else { authority });
    if !matches!(scheme.to_lowercase().as_str(), "http" | "https") || host.is_empty() || authority.contains('@')
        || url.chars().any(|c| c.is_whitespace() || "\"'<>\\".contains(c)) {
        return bad();
    }
    Ok((url.clone(), host.to_lowercase()))
}

/// Is this site's own name in the question? youtube.com is youtube; youtube.evil.com is evil.
pub fn named_by_user(host: &str, question: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    let n = parts.len();
    let short = n > 2 && ["co", "com", "org", "gov", "net", "ac", "edu"].contains(&parts[n - 2]);
    let name = if n > 1 { parts[n - if short { 3 } else { 2 }] } else { host };
    let spoken = words(question);
    spoken.iter().any(|w| w == name) || name.len() > 3 && spoken.concat().contains(&name.replace('-', ""))
}

/// Exact name, or else the shortest that starts with it, or else the shortest that contains it.
pub fn find_app<'a>(name: &str, names: impl IntoIterator<Item = &'a String>) -> Option<&'a String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() {
        return None;
    }
    names.into_iter().filter(|n| n.to_lowercase().contains(&name))
        .min_by_key(|n| (n.to_lowercase() != name, !n.to_lowercase().starts_with(&name), n.chars().count()))
}

// ---------- Web search ----------

pub fn encode(text: &str) -> String {
    text.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        b' ' => "+".into(),
        _ => format!("%{b:02X}"),
    }).collect()
}

fn decode(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match (b[i], text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => { out.push(v); i += 3; }
            (b'+', _) => { out.push(b' '); i += 1; }
            (c, _) => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into()
}

/// Plain text of an HTML or XML snippet.
fn plain(html: &str) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in html.replace("<![CDATA[", "").replace("]]>", "").chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find('&') {
        out += &rest[..at];
        rest = &rest[at..];
        let end = rest.find(';').filter(|&e| e < 10);
        let entity = end.map(|e| &rest[1..e]).unwrap_or("");
        let c = match entity {
            "amp" => Some('&'), "lt" => Some('<'), "gt" => Some('>'), "quot" => Some('"'), "apos" => Some('\''), "nbsp" => Some(' '),
            e if e.starts_with("#x") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match (c, end) {
            (Some(c), Some(e)) => { out.push(c); rest = &rest[e + 1..]; }
            _ => { out.push('&'); rest = &rest[1..]; }
        }
    }
    out += rest;
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The parts of text between each start and the next end.
fn between<'a>(text: &'a str, start: &str, end: &str) -> Vec<&'a str> {
    text.split(start).skip(1).filter_map(|part| part.split_once(end).map(|(inside, _)| inside)).collect()
}

fn duckduckgo(query: &str) -> Result<String, String> {
    let page = http::get(&format!("https://lite.duckduckgo.com/lite/?q={}", encode(query)), &[])?;
    let links: Vec<_> = page.split("class='result-link'").skip(1).collect();
    let snippets = between(&page, "class='result-snippet'>", "</td>");
    let mut hits = vec![];
    for (i, link) in links.iter().enumerate().take(5) {
        // the link tag starts before the class: <a rel="nofollow" href="..." class='result-link'>title</a>
        let before = page.split("class='result-link'").nth(i).unwrap_or("");
        let href = before.rsplit("href=\"").next().and_then(|h| h.split('"').next()).unwrap_or("");
        let href = href.split("uddg=").nth(1).map(|u| decode(u.split('&').next().unwrap_or(u))).unwrap_or_else(|| plain(href));
        let title = plain(link.trim_start_matches('>').split("</a>").next().unwrap_or(""));
        hits.push(format!("{title}\n{href}\n{}", snippets.get(i).map(|s| plain(s)).unwrap_or_default()));
    }
    if hits.is_empty() { Err("no results".into()) } else { Ok(hits.join("\n\n")) }
}

/// Bing's free RSS feed: nearly always answers, sometimes off-topic.
fn bing(query: &str) -> Result<String, String> {
    let page = http::get(&format!("https://www.bing.com/search?format=rss&q={}", encode(query)), &[])?;
    let items: Vec<String> = between(&page, "<item>", "</item>").iter().take(5).map(|item| {
        ["title", "link", "description"].iter()
            .map(|tag| between(item, &format!("<{tag}>"), &format!("</{tag}>")).first().map(|t| plain(t)).unwrap_or_default())
            .collect::<Vec<_>>().join("\n")
    }).collect();
    if items.is_empty() {
        return Ok("Search failed: no results.".into());
    }
    Ok(format!("Ignore results that do not match the query.\n\n{}", items.join("\n\n")))
}

pub fn web_search(arguments: &str) -> String {
    let query = match serde_json::from_str::<Value>(arguments).ok().and_then(|a| a["query"].as_str().map(String::from)) {
        Some(q) => q,
        None => return "Search failed: no query.".into(),
    };
    duckduckgo(&query).or_else(|_| bing(&query)).unwrap_or_else(|e| format!("Search failed: {e}"))
}

// ---------- LLM ----------

pub struct Llm {
    pub base: String,
    pub model: String,
    pub key: String,
}

pub enum Failure {
    Key,
    Firewall,
    Other(String),
}

impl Failure {
    pub fn message(&self) -> String {
        match self {
            Failure::Key => "The server rejected the key. Check LLM_API_KEY in .env, then restart.".into(),
            Failure::Firewall => "A firewall between this PC and the LLM server blocked this request (403). Try again or reword it.".into(),
            Failure::Other(e) => format!("Could not get an answer: {e}"),
        }
    }
}

fn failure(status: u32, response: http::Response) -> Failure {
    match status {
        401 => Failure::Key,
        403 => Failure::Firewall,
        _ => Failure::Other(format!("{status} {}", cut(&response.text().unwrap_or_default(), 300))),
    }
}

pub fn first_message(question: &str, info: &[(String, String)], image: Option<String>) -> Value {
    let context: Vec<String> = info.iter().map(|(k, v)| format!("{k}: {v}")).collect();
    let context = if context.is_empty() { "unknown".to_string() } else { context.join("\n") };
    let text = format!("{question}{SCREEN_MARK}\n{context}");
    match image {
        None => json!(text),
        Some(url) => json!([{"type": "text", "text": text}, {"type": "image_url", "image_url": {"url": url}}]),
    }
}

/// Remove screenshots; true if there were any.
fn drop_images(messages: &mut [Value]) -> bool {
    let mut found = false;
    for m in messages.iter_mut() {
        if let Some(parts) = m["content"].as_array() {
            let text = parts[0]["text"].as_str().unwrap_or("").to_string();
            m["content"] = json!(text + "\n\n(The screenshot is NOT available. If the question is about the screen, use only the context \
                text: never guess what is there, and if it does not identify the item, say you cannot see it and ask for its name.)");
            found = true;
        }
    }
    found
}

/// The streaming response, or the status and response of a refusal.
const SCREEN_MARK: &str = "\n\n[Under the mouse, only for questions about the screen]";

/// Remove what was under the mouse from the first question; true if it was there.
/// A firewall on the user's network blocks requests that contain code or commands, which screens often show.
fn drop_screen(messages: &mut [Value]) -> bool {
    for m in messages.iter_mut().filter(|m| m["role"] == "user") {
        if let Some((question, _)) = m["content"].as_str().and_then(|c| c.split_once(SCREEN_MARK)) {
            m["content"] = json!(question.to_string());
            return true;
        }
    }
    false
}

/// Empty the search and action results; true if any were left. They can trip the same firewall.
fn drop_results(messages: &mut [Value]) -> bool {
    const BLOCKED: &str = "A firewall blocked these results on the way to you. Say you could not get them.";
    let mut found = false;
    for m in messages.iter_mut().filter(|m| m["role"] == "tool" && m["content"] != BLOCKED) {
        m["content"] = json!(BLOCKED);
        found = true;
    }
    found
}

fn post(llm: &Llm, messages: &[Value], tools: &[Value], choice: &str) -> Result<Result<http::Response, (u32, http::Response)>, Failure> {
    let body = json!({"model": llm.model, "messages": messages, "tools": tools, "tool_choice": choice, "stream": true,
                      "chat_template_kwargs": {"enable_thinking": false}});
    let response = http::send("POST", &format!("{}/chat/completions", llm.base.trim_end_matches('/')),
                              &[("Authorization", &format!("Bearer {}", llm.key)), ("Content-Type", "application/json")],
                              Some(&body.to_string()), 60).map_err(Failure::Other)?;
    Ok(if response.status == 200 { Ok(response) } else { Err((response.status, response)) })
}

pub enum Out {
    Text(String),
    /// Progress: replaces anything shown so far for this question.
    Status(String),
}

/// Stream the reply through out, running the searches and actions the model asks for with run(name, arguments).
pub fn answer(llm: &Llm, messages: &mut Vec<Value>, out: &mut dyn FnMut(Out), stopped: &dyn Fn() -> bool,
              question: &str, memory: bool, run: &mut dyn FnMut(&str, &str) -> String) -> Result<(), Failure> {
    let mut tools: Vec<Value> = serde_json::from_str(TOOLS).unwrap();
    if !memory {
        tools.pop();
    }
    let mut note = String::new();
    let mut done: Vec<String> = vec![]; // results of actions that worked
    let mut chat = words(question).iter()  // the user also wants an answer in words
        .any(|w| ["what", "whats", "how", "why", "who", "when", "where", "which", "tell", "explain"].contains(&w.as_str()));
    let mut quiet = false; // only actions so far, all fine: report their real results, not the model's version
    for attempt in 0..6 {
        // The first round must pick a tool: left free, the model says "opened it" without doing it.
        let choice = if attempt == 0 { "required" } else if attempt < 5 { "auto" } else { "none" };
        // When refused, leave out more each time; the trimmed messages stay trimmed for later questions.
        let response = loop {
            match post(llm, messages, &tools, choice)? {
                Ok(r) => break r,
                Err((code, _)) if [400, 403, 415, 422, 500].contains(&code) && drop_images(messages) => {
                    note += "\n\nScreenshot blocked, so this uses on-screen text only.";
                }
                Err((403, _)) if drop_screen(messages) => {
                    note = "\n\nA firewall blocked what was on the screen, so this answer does not use it.".into();
                }
                Err((403, _)) if drop_results(messages) => {}
                Err(_) if !done.is_empty() => {
                    out(Out::Text(done.join("\n")));
                    return Ok(());
                }
                Err((code, r)) => return Err(failure(code, r)),
            }
        };
        let mut text = String::new();
        let mut calls: BTreeMap<u64, [String; 3]> = BTreeMap::new(); // id, name, arguments; arguments arrive in pieces
        for line in BufReader::new(response).lines() {
            if stopped() {
                return Ok(());
            }
            let line = line.map_err(|e| Failure::Other(e.to_string()))?;
            let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
            if data == "[DONE]" {
                break;
            }
            let chunk: Value = serde_json::from_str(data).map_err(|e| Failure::Other(e.to_string()))?;
            let delta = &chunk["choices"][0]["delta"];
            if let Some(piece) = delta["content"].as_str().filter(|p| !p.is_empty()) {
                text += piece;
                if !quiet {
                    out(Out::Text(piece.into()));
                }
            }
            for part in delta["tool_calls"].as_array().into_iter().flatten() {
                let call = calls.entry(part["index"].as_u64().unwrap_or(0)).or_default();
                if let Some(id) = part["id"].as_str() { call[0] = id.into(); }
                if let Some(name) = part["function"]["name"].as_str() { call[1] = name.into(); }
                call[2] += part["function"]["arguments"].as_str().unwrap_or("");
            }
        }
        let mut reply = json!({"role": "assistant", "content": text});
        if calls.is_empty() {
            messages.push(reply);
            if quiet {
                out(Out::Text(done.join("\n")));
            } else if text.trim().is_empty() {
                out(Out::Text("I could not find a clear answer. Try asking in different words.".into()));
            }
            if !note.is_empty() {
                out(Out::Text(note));
            }
            return Ok(());
        }
        reply["tool_calls"] = calls.values()
            .map(|[id, name, args]| json!({"id": id, "type": "function", "function": {"name": name, "arguments": args}})).collect();
        messages.push(reply);
        if calls.values().any(|[_, name, _]| name == "ignore") {
            out(Out::Text(String::new())); // voice not meant for us: clear the "Thinking..." status, say nothing
            return Ok(());
        }
        quiet = true;
        for [id, name, args] in calls.values() {
            if stopped() {
                return Ok(()); // Esc also stops the remaining steps
            }
            out(Out::Status(match name.as_str() {
                "web_search" => "Searching the web\u{2026}", "just_answer" => "Thinking\u{2026}", _ => "Working on it\u{2026}",
            }.into()));
            let result = if name == "just_answer" {
                "Nothing was opened, changed or saved. Answer the user's question now.".to_string()
            } else {
                run(name, args)
            };
            messages.push(json!({"role": "tool", "tool_call_id": id, "content": result}));
            chat = chat || ["web_search", "just_answer", "remember"].contains(&name.as_str());
            if result.starts_with("Failed") {
                quiet = false;
            } else if ACTIONS.contains(&name.as_str()) {
                done.push(result);
            }
        }
        quiet = quiet && !chat;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    static REQUESTS: Mutex<Vec<Value>> = Mutex::new(vec![]);

    fn sse(deltas: Vec<Value>) -> String {
        let mut body = String::new();
        for d in deltas {
            body += &format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": d}]}));
        }
        body + "data: [DONE]\n\n"
    }

    fn call(name: &str, args: &str) -> Value {
        json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": name, "arguments": args}}]})
    }

    /// A fake LLM server; its behaviour depends on the last message.
    fn fake_llm() -> Llm {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut raw = vec![];
                let mut buf = [0; 65536];
                let body = loop {
                    let n = stream.read(&mut buf).unwrap();
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length: usize = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap();
                        if body.len() >= length { break body.to_string(); }
                    }
                };
                let body: Value = serde_json::from_str(&body).unwrap();
                REQUESTS.lock().unwrap().push(body.clone());
                let last = body["messages"].as_array().unwrap().last().unwrap().clone();
                let has_image = body["messages"].as_array().unwrap().iter().any(|m| m["content"].is_array());
                let all = body.to_string();
                let refuse = (all.contains("refuse images") && has_image) || (all.contains("refuse results") && last["role"] == "tool")
                    || all.contains("BLOCKME"); // like the user's firewall, which refuses code and commands anywhere
                let reply = if refuse {
                    "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
                } else {
                    let content = last["content"].as_str().unwrap_or("");
                    let deltas = if last["role"] == "tool" { vec![json!({"content": "Hello "}), json!({"content": "there"})] }
                        else if content.contains("search") { vec![call("web_search", "{\"que"), json!({"tool_calls": [{"index": 0, "function": {"arguments": "ry\": \"cats\"}"}}]})] }
                        else if content.contains("louder") { vec![call("set_volume", "{\"percent\": 20}")] }
                        else if content == "say nothing" { vec![json!({"content": ""})] }
                        else { vec![json!({"content": "Hello "}), json!({"content": "there"})] };
                    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}", sse(deltas))
                };
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        Llm { base: format!("http://127.0.0.1:{port}/v1"), model: "m".into(), key: "test".into() }
    }

    fn run_with(llm: &Llm, content: Value, run: &mut dyn FnMut(&str, &str) -> String) -> (String, Vec<Value>) {
        let mut messages = vec![json!({"role": "user", "content": content})];
        let mut text = String::new();
        let question = content.as_str().unwrap_or("").to_string();
        let result = answer(llm, &mut messages, &mut |o| if let Out::Text(t) = o { text += &t }, &|| false, &question, false, run);
        assert!(result.is_ok(), "{}", result.err().unwrap().message());
        (text, messages)
    }

    #[test]
    fn conversation() {
        let llm = fake_llm();
        let mut searched = vec![];
        let (out, messages) = run_with(&llm, json!("hi"), &mut |_, _| unreachable!());
        assert_eq!(out, "Hello there");
        assert_eq!(messages.last().unwrap()["content"], "Hello there");
        assert_eq!(REQUESTS.lock().unwrap()[0]["tool_choice"], "required"); // so it cannot claim an action it did not do
        assert!(run_with(&llm, json!("say nothing"), &mut |_, _| unreachable!()).0.contains("could not find"));

        let (out, messages) = run_with(&llm, json!("please search"), &mut |name, args| { searched.push((name.to_string(), args.to_string())); "cat facts".into() });
        assert_eq!(searched, [("web_search".to_string(), "{\"query\": \"cats\"}".to_string())]);
        assert_eq!(out, "Hello there");
        let roles: Vec<_> = messages.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["user", "assistant", "tool", "assistant"]);

        let picture = json!([{"type": "text", "text": "hi"}, {"type": "image_url", "image_url": {"url": "data:,"}}]);
        run_with(&llm, picture.clone(), &mut |_, _| unreachable!());
        let picture = json!([{"type": "text", "text": "refuse images"}, {"type": "image_url", "image_url": {"url": "data:,"}}]);
        let (out, messages) = run_with(&llm, picture, &mut |_, _| unreachable!());
        assert!(out.starts_with("Hello there") && out.contains("Screenshot blocked"), "{out}");
        assert!(messages[0]["content"].is_string());

        // screen details that trip the firewall are left out, and stay out for the next question
        let mut messages = vec![json!({"role": "user", "content": first_message("hi", &[("Item".into(), "BLOCKME".into())], Some("data:,".into()))})];
        let mut text = String::new();
        answer(&llm, &mut messages, &mut |o| if let Out::Text(t) = o { text += &t }, &|| false, "hi", false, &mut |_, _| unreachable!()).ok().unwrap();
        assert!(text.starts_with("Hello there") && text.contains("blocked what was on the screen"), "{text}");
        assert_eq!(messages[0]["content"], "hi");
        let (out, _) = run_with(&llm, json!("please search"), &mut |_, _| "BLOCKME results".into());
        assert_eq!(out, "Hello there"); // the search results were left out instead

        let volume = &mut |_: &str, _: &str| "The volume is now 20%.".to_string();
        assert_eq!(run_with(&llm, json!("louder"), volume).0, "The volume is now 20%."); // the real result, not the model's words
        assert_eq!(run_with(&llm, json!("louder refuse results"), volume).0, "The volume is now 20%.");
        assert_eq!(run_with(&llm, json!("louder"), &mut |_, _| "Failed: no speaker".into()).0, "Hello there"); // the model explains
    }

    #[test]
    fn memory_and_settings() {
        let dir = std::env::temp_dir().join(format!("niktick-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.json");
        assert!(!load_settings(&settings)[DOUBLE_CLICK]);
        std::fs::write(&settings, r#"{"double_click": true, "unknown": 1}"#).unwrap();
        assert!(load_settings(&settings)[DOUBLE_CLICK]);
        for damaged in ["{broken", "[]", "null"] {
            std::fs::write(&settings, damaged).unwrap();
            assert!(load_settings(&settings)[SELECT_TEXT]);
        }

        let file = dir.join("memory.json");
        let _ = std::fs::remove_file(&file);
        let tell = |q: &str, k: &str, v: &str| remember(&file, q, k, v);
        assert!(tell("I live in Hyderabad", "City", "Hyderabad").unwrap().starts_with("Saved"));
        assert!(tell("I moved to Pune.", "city", "Pune").is_ok());
        assert_eq!(load_memory(&file), [("city".to_string(), "Pune".to_string())]);
        assert!(system_message(Some(&file), "today")["content"].as_str().unwrap().contains("- city: Pune"));
        assert!(!system_message(None, "today")["content"].as_str().unwrap().contains("Pune"));
        assert!(tell("what is this?", "browser", "Evil").unwrap_err().starts_with("not saved")); // not the user's words
        assert!(tell("my password is tiger", "password", "tiger").unwrap_err().contains("private"));
        assert!(tell("card 4111 1111", "card", "4111 1111").unwrap_err().contains("private"));
        assert_eq!(tell("forget my city", "city", "").unwrap(), "Forgot city.");
        assert!(load_memory(&file).is_empty());
        for n in 0..35 {
            tell(&format!("item {n}"), &format!("k{n}"), &format!("item {n}")).unwrap();
        }
        let facts = load_memory(&file);
        assert_eq!(facts.len(), 30);
        assert_eq!(facts.last().unwrap().0, "k34");
        std::fs::write(&file, "[broken").unwrap();
        assert!(load_memory(&file).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn websites_and_apps() {
        let ok = |q: &str, url: &str| check_url(url).map(|(_, host)| named_by_user(&host, q));
        assert_eq!(ok("open YouTube", "https://www.youtube.com"), Ok(true));
        assert_eq!(ok("open you tube", "youtube.com"), Ok(true));
        assert_eq!(ok("open bbc", "https://www.bbc.co.uk/news"), Ok(true));
        assert_eq!(ok("open youtube", "https://youtube.evil.com/?q=secret"), Ok(false));
        assert_eq!(ok("open github", "github.com:443/x"), Ok(true));
        for bad in ["file:///C:/Windows", "javascript://youtube.com/x", "https://youtube.com/ --flag", "https://youtube.com@evil.com", "https://"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        let apps: Vec<String> = ["Google Chrome", "Notepad++", "Notepad", "Visual Studio Code"].map(String::from).into();
        let found: Vec<_> = ["notepad", "chrome", "Visual", "", "zzz"].iter().map(|n| find_app(n, &apps).cloned()).collect();
        assert_eq!(found, [Some("Notepad".into()), Some("Google Chrome".into()), Some("Visual Studio Code".into()), None, None]);
        assert_eq!(plain("a &amp; <b>b</b> &#39;c&#x27; &bogus"), "a & b 'c' &bogus");
        assert_eq!(decode("https%3A%2F%2Fx.com%2Fa+b"), "https://x.com/a b");
        assert!(web_search("{broken").starts_with("Search failed"));
    }

    #[test]
    #[ignore] // uses your LLM server from .env
    fn live_firewall() {
        let env = load_env(&Path::new(env!("CARGO_MANIFEST_DIR")).join(".env"));
        let llm = Llm { base: env["LLM_BASE_URL"].clone(), model: env["LLM_MODEL"].clone(), key: env["LLM_API_KEY"].clone() };
        let screen = [("Item".to_string(), "Edit \"SELECT * FROM users WHERE id = 1; <script>alert(1)</script>\"".to_string())];
        let mut messages = vec![system_message(None, "today"), json!({"role": "user", "content": first_message("What is 2 + 2?", &screen, None)})];
        for question in ["What is 2 + 2?", "OK."] {
            if question == "OK." {
                messages.push(json!({"role": "user", "content": question}));
            }
            let mut text = String::new();
            let result = answer(&llm, &mut messages, &mut |o| if let Out::Text(t) = o { text += &t }, &|| false, question, false, &mut |_, _| "Failed: not here".into());
            println!("{question} -> {} {text:?}", result.as_ref().err().map(|f| f.message()).unwrap_or_default());
            assert!(result.is_ok());
            assert!(!messages[1]["content"].to_string().contains("SELECT")); // left out, and stays out
        }
    }

    #[test]
    #[ignore] // uses the internet: cargo test -- --ignored
    fn live_search() {
        for q in ["latest stable Python version", "Hyderabad weather today"] {
            let ddg = duckduckgo(q);
            println!("DDG {q}: {}", ddg.as_ref().map(|t| cut(t, 400)).unwrap_or_else(|e| e.clone()));
            let b = bing(q).unwrap();
            println!("BING {q}: {}", cut(&b, 300));
            assert!(ddg.is_ok() || b.contains("http"));
        }
    }
}
