//! The message catalog (core/messages/catalog.json) covers every Chinese
//! text literal of the library, with matching placeholders and stable,
//! unique codes and English msgids.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn has_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n != "bin") {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

/// String literals on one line (no raw strings, no multi-line literals).
fn literals(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < chars.len() {
        let prev_ok = i == 0
            || !(chars[i - 1].is_ascii_alphanumeric()
                || chars[i - 1] == '_'
                || chars[i - 1] == '#');
        if chars[i] == '"' && prev_ok {
            let mut j = i + 1;
            let mut raw = String::new();
            let mut closed = false;
            while j < chars.len() {
                match chars[j] {
                    '\\' if j + 1 < chars.len() => {
                        raw.push('\\');
                        raw.push(chars[j + 1]);
                        j += 2;
                    }
                    '"' => {
                        closed = true;
                        break;
                    }
                    c => {
                        raw.push(c);
                        j += 1;
                    }
                }
            }
            if closed {
                out.push(raw);
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let hex: String = it.by_ref().skip(1).take_while(|&c| c != '}').collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn is_format(s: &str) -> bool {
    if s.starts_with("{\"") {
        return false;
    }
    let b: Vec<char> = s.chars().collect();
    (0..b.len()).any(|i| {
        if b[i] != '{' {
            return false;
        }
        let mut j = i + 1;
        while j < b.len() && (b[j].is_ascii_lowercase() || b[j].is_ascii_digit() || b[j] == '_') {
            j += 1;
        }
        if j < b.len() && b[j] == ':' {
            while j < b.len() && b[j] != '}' {
                j += 1;
            }
        }
        j < b.len() && b[j] == '}'
    })
}

/// A Rust format string as a catalog template: `{}` → `{p1}`, `{0}` →
/// `{p1}`, `{name:?}` → `{name}`.
fn template(s: &str) -> String {
    if !is_format(s) {
        return s.replace('{', "{{").replace('}', "}}");
    }
    let (mut out, mut n) = (String::new(), 0);
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' if it.peek() == Some(&'{') => {
                it.next();
                out.push_str("{{");
            }
            '}' if it.peek() == Some(&'}') => {
                it.next();
                out.push_str("}}");
            }
            '{' => {
                let spec: String = it.by_ref().take_while(|&c| c != '}').collect();
                let name = spec.split(':').next().unwrap_or("").to_string();
                let name = if name.is_empty() {
                    n += 1;
                    format!("p{n}")
                } else if let Ok(k) = name.parse::<usize>() {
                    format!("p{}", k + 1)
                } else {
                    name
                };
                out.push('{');
                out.push_str(&name);
                out.push('}');
            }
            c => out.push(c),
        }
    }
    out
}

fn placeholders(t: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut it = t.chars().peekable();
    while let Some(c) = it.next() {
        if c == '{' {
            if it.peek() == Some(&'{') {
                it.next();
                continue;
            }
            out.insert(it.by_ref().take_while(|&c| c != '}').collect());
        }
    }
    out
}

fn catalog() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("messages/catalog.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn every_chinese_literal_has_a_catalog_entry() {
    let cat = catalog();
    let known: BTreeSet<String> = cat["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["zh"].as_str().unwrap().to_string())
        .collect();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    let mut missing = Vec::new();
    // messages.rs holds sample texts for its corpus, not texts it returns.
    for file in files.into_iter().filter(|f| !f.ends_with("messages.rs")) {
        let text = std::fs::read_to_string(&file).unwrap();
        let code = text.split("#[cfg(test)]").next().unwrap();
        for (n, line) in code.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for raw in literals(line) {
                let s = unescape(&raw);
                if has_han(&s) && !known.contains(&template(&s)) {
                    missing.push(format!("{}:{}: {}", file.display(), n + 1, template(&s)));
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "add these texts to core/messages/catalog.json (code, zh, en):\n{}",
        missing.join("\n")
    );
}

#[test]
fn catalog_entries_are_consistent() {
    let cat = catalog();
    let mut codes = BTreeSet::new();
    let mut by_en: BTreeMap<String, String> = BTreeMap::new();
    for m in cat["messages"]
        .as_array()
        .unwrap()
        .iter()
        .chain(cat["joins"].as_array().unwrap())
    {
        let (code, zh, en) = (
            m["code"].as_str().unwrap(),
            m["zh"].as_str().unwrap(),
            m["en"].as_str().unwrap(),
        );
        assert!(code.contains('.') && code != "verbatim", "{code}");
        assert!(codes.insert(code.to_string()), "duplicate code {code}");
        assert_eq!(placeholders(zh), placeholders(en), "{code}");
        assert!(
            !en.is_empty() && !has_han(en) || code.starts_with("join."),
            "English msgid of {code}: {en}"
        );
        // gettext looks a text up by its English msgid alone.
        if let Some(other) = by_en.insert(en.to_string(), zh.to_string()) {
            assert_eq!(other, zh, "two texts share the English msgid {en:?}");
        }
    }
}

#[test]
fn replies_carry_message_codes_when_asked() {
    use momentstays_core::engine::request::{handle, NoEvents};
    use momentstays_core::engine::StopToken;
    use momentstays_core::messages::{render, VERBATIM};
    use serde_json::json;
    let dir = std::env::temp_dir().join(format!("ms-messages-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("text.jpg");
    std::fs::write(&file, b"not a photo").unwrap();
    let ask = |messages: bool| {
        let req = json!({"mode": "scan-file", "input": file, "relative": "text.jpg", "direction": "to-apple", "messages": messages});
        handle(
            &momentstays_core::platform::SystemNative,
            &NoEvents,
            &StopToken::new(),
            &req,
        )
        .unwrap()
    };
    let plain = ask(false);
    assert!(
        plain
            .as_object()
            .unwrap()
            .keys()
            .all(|k| !k.ends_with("_message")),
        "{plain}"
    );
    let v = ask(true);
    let mut checked = 0;
    for (key, value) in v.as_object().unwrap() {
        let Some(text) = value.as_str().filter(|s| has_han(s)) else {
            continue;
        };
        let message = &v[format!("{key}_message")];
        assert_ne!(message["code"], VERBATIM, "{key}: {text}");
        assert_eq!(render(message, "zh").as_deref(), Some(text), "{key}");
        checked += 1;
    }
    assert!(checked > 0, "{v}");
    assert!(v.get("source_message").is_none() && v.get("relative_message").is_none());
    std::fs::remove_dir_all(&dir).ok();
}
