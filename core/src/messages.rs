//! Stable codes for the texts the core returns.
//!
//! The core writes its user-facing texts (plans, reasons, details, errors)
//! in Chinese (zh-Hans), and those texts stay as they are: they are part of
//! manifests, reports and records that later runs resume and compare. Each
//! text also has a code with structured parameters, so every platform can
//! show it in its own language:
//!
//! ```json
//! {"code": "live.live_photo_converted", "params": {"p1": {"code": "live.converted_verified"}, "p2": "…"}}
//! ```
//!
//! A parameter is either plain text (shown as it is: a file name, a
//! number, an operating-system error) or a nested message. The code
//! `verbatim` carries a text no catalog entry describes (`params.text`).
//! Rendering a message with the catalog's zh-Hans templates gives back
//! exactly the text the core wrote.
//!
//! The catalog (`core/messages/catalog.json`) lists every Chinese literal of
//! the core with its code, its zh-Hans template and its English msgid, plus
//! the generic joins (`；`, newline, ` · `, `：`, `。`, `，`) texts are built
//! with. `encode` finds the message of a text: an exact entry, else the most
//! specific template (most literal characters), else a join, else
//! `verbatim`; parameters are encoded the same way.
//!
//! A request with `"messages": true` gets a `<key>_message` sibling for every
//! string with Chinese text in its response (and `<key>_messages` for a list
//! of them), except keys that hold paths, names or identifiers
//! (`annotate`). Error replies of the C bridge carry `error_message`.

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// The code of a text no catalog entry describes.
pub const VERBATIM: &str = "verbatim";
const MAX_DEPTH: usize = 12;

const CATALOG: &str = include_str!("../messages/catalog.json");

/// One catalog entry: literal pieces around named placeholders.
#[derive(Debug)]
struct Template {
    code: String,
    zh: String,
    en: String,
    pieces: Vec<String>,
    names: Vec<String>,
    literal: usize,
}

struct Catalog {
    exact: HashMap<String, usize>,
    templates: Vec<usize>,
    joins: Vec<usize>,
    entries: Vec<Template>,
    by_code: HashMap<String, usize>,
}

/// `{name}` placeholders; `{{` / `}}` are literal braces.
fn split(template: &str) -> (Vec<String>, Vec<String>) {
    let (mut pieces, mut names, mut cur) = (Vec::new(), Vec::new(), String::new());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                cur.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                cur.push('}');
            }
            '{' => {
                let mut name = String::new();
                for n in chars.by_ref() {
                    if n == '}' {
                        break;
                    }
                    name.push(n);
                }
                pieces.push(std::mem::take(&mut cur));
                names.push(name);
            }
            _ => cur.push(c),
        }
    }
    pieces.push(cur);
    (pieces, names)
}

fn catalog() -> &'static Catalog {
    static C: OnceLock<Catalog> = OnceLock::new();
    C.get_or_init(|| {
        let v: Value = serde_json::from_str(CATALOG).expect("core/messages/catalog.json");
        let mut entries = Vec::new();
        let mut push = |e: &Value| {
            let (zh, en) = (
                e["zh"].as_str().unwrap_or(""),
                e["en"].as_str().unwrap_or(""),
            );
            let (pieces, names) = split(zh);
            let literal = pieces.iter().map(|p| p.chars().count()).sum();
            entries.push(Template {
                code: e["code"].as_str().unwrap_or("").to_string(),
                zh: zh.to_string(),
                en: en.to_string(),
                pieces,
                names,
                literal,
            });
            entries.len() - 1
        };
        let messages: Vec<usize> = v["messages"]
            .as_array()
            .map(|a| a.iter().map(&mut push).collect())
            .unwrap_or_default();
        let joins: Vec<usize> = v["joins"]
            .as_array()
            .map(|a| a.iter().map(&mut push).collect())
            .unwrap_or_default();
        let mut exact = HashMap::new();
        let mut templates = Vec::new();
        for &i in &messages {
            if entries[i].names.is_empty() {
                exact.entry(entries[i].pieces[0].clone()).or_insert(i);
            } else {
                templates.push(i);
            }
        }
        // Most specific first; the order of the catalog breaks ties.
        templates.sort_by(|&a, &b| entries[b].literal.cmp(&entries[a].literal).then(a.cmp(&b)));
        let by_code = entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.code.clone(), i))
            .collect();
        Catalog {
            exact,
            templates,
            joins,
            entries,
            by_code,
        }
    })
}

fn has_han(s: &str) -> bool {
    s.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

/// Captures of `text` against a template's pieces (leftmost match).
fn captures<'a>(t: &Template, text: &'a str) -> Option<Vec<&'a str>> {
    let first = t.pieces.first()?;
    let last = t.pieces.last()?;
    if text.len() < first.len() + last.len()
        || !text.starts_with(first.as_str())
        || !text.ends_with(last.as_str())
    {
        return None;
    }
    let end = text.len() - last.len();
    let mut pos = first.len();
    let mut out = Vec::with_capacity(t.names.len());
    for piece in &t.pieces[1..t.pieces.len() - 1] {
        let rest = &text[pos..end];
        let at = if piece.is_empty() {
            0
        } else {
            rest.find(piece.as_str())?
        };
        out.push(&rest[..at]);
        pos += at + piece.len();
    }
    out.push(&text[pos..end]);
    Some(out)
}

fn message(t: &Template, caps: &[&str], depth: usize) -> Value {
    let mut params = Map::new();
    for (name, cap) in t.names.iter().zip(caps) {
        params
            .entry(name.clone())
            .or_insert_with(|| param(cap, depth + 1));
    }
    json!({"code": t.code, "params": params})
}

fn param(text: &str, depth: usize) -> Value {
    let m = encode_at(text, depth);
    if m["code"] == VERBATIM {
        Value::String(text.to_string())
    } else {
        m
    }
}

fn verbatim(text: &str) -> Value {
    json!({"code": VERBATIM, "params": {"text": text}})
}

fn encode_at(text: &str, depth: usize) -> Value {
    let c = catalog();
    if let Some(&i) = c.exact.get(text) {
        return json!({"code": c.entries[i].code});
    }
    if depth >= MAX_DEPTH || !has_han(text) {
        return verbatim(text);
    }
    for &i in c.templates.iter().chain(&c.joins) {
        let t = &c.entries[i];
        if let Some(caps) = captures(t, text) {
            // A repeated placeholder must capture the same text twice.
            let consistent = t.names.iter().enumerate().all(|(a, n)| {
                t.names
                    .iter()
                    .enumerate()
                    .all(|(b, m)| n != m || caps[a] == caps[b])
            });
            if consistent {
                return message(t, &caps, depth);
            }
        }
    }
    verbatim(text)
}

/// The message of a text the core wrote.
pub fn encode(text: &str) -> Value {
    static CACHE: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(text) {
        return v.clone();
    }
    let v = encode_at(text, 0);
    let mut c = cache.lock().unwrap_or_else(|p| p.into_inner());
    if c.len() > 8192 {
        c.clear();
    }
    c.insert(text.to_string(), v.clone());
    v
}

/// Render a message with the catalog's zh-Hans (`zh`) or English (`en`)
/// templates. None for an unknown code or a malformed message.
pub fn render(message: &Value, language: &str) -> Option<String> {
    let code = message["code"].as_str()?;
    let params = &message["params"];
    if code == VERBATIM {
        return params["text"].as_str().map(str::to_string);
    }
    let c = catalog();
    let t = &c.entries[*c.by_code.get(code)?];
    let (pieces, names) = if language == "zh" {
        (t.pieces.clone(), t.names.clone())
    } else {
        split(&t.en)
    };
    let mut out = pieces[0].clone();
    for (name, piece) in names.iter().zip(&pieces[1..]) {
        match &params[name.as_str()] {
            Value::String(s) => out.push_str(s),
            v @ Value::Object(_) => out.push_str(&render(v, language)?),
            _ => return None,
        }
        out.push_str(piece);
    }
    Some(out)
}

/// Keys whose strings are paths, names or identifiers, never messages.
const DATA_KEYS: &[&str] = &[
    "source",
    "sources",
    "relative",
    "path",
    "paths",
    "input",
    "inputs",
    "output",
    "outputs",
    "target",
    "file",
    "folder",
    "dir",
    "root",
    "base",
    "report",
    "name",
    "names",
    "filename",
    "filenames",
    "original",
    "originals",
    "stage",
    "stem",
    "stems",
    "id",
    "group_id",
    "signature",
    "representative",
    "album_title",
    "identifier",
    "asset",
    "key",
    "relative_path",
    "destination",
    "staging",
    "url",
];

/// Add `<key>_message` (`<key>_messages` for a list of strings) beside
/// every string with Chinese text in `value`.
pub fn annotate(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(annotate),
        Value::Object(map) => {
            let mut add = Vec::new();
            for (k, v) in map.iter_mut() {
                if k.ends_with("_message")
                    || k.ends_with("_messages")
                    || DATA_KEYS.contains(&k.as_str())
                {
                    continue;
                }
                match v {
                    Value::String(s) if has_han(s) => add.push((format!("{k}_message"), encode(s))),
                    Value::Array(items)
                        if !items.is_empty() && items.iter().all(Value::is_string) =>
                    {
                        if items.iter().any(|s| s.as_str().is_some_and(has_han)) {
                            let m = items
                                .iter()
                                .map(|s| encode(s.as_str().unwrap_or("")))
                                .collect();
                            add.push((format!("{k}_messages"), Value::Array(m)));
                        }
                    }
                    _ => annotate(v),
                }
            }
            for (k, m) in add {
                map.entry(k).or_insert(m);
            }
        }
        _ => {}
    }
}

/// The catalog's entries (`code`, `zh`, `en`), for the platform catalogs
/// and the parity checks.
pub fn entries() -> Vec<(String, String, String)> {
    catalog()
        .entries
        .iter()
        .map(|t| (t.code.clone(), t.zh.clone(), t.en.clone()))
        .collect()
}

/// A deterministic corpus of texts as the core writes them, each with its
/// message: every entry with generated parameters (plain values, other
/// entries, nested templates) and joined chains of entries.
pub fn corpus(per_entry: usize, chains: usize, seed: u64) -> Vec<Value> {
    let c = catalog();
    let mut state = seed | 1;
    let mut next = move |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n.max(1) as u64) as usize
    };
    let plain = [
        "",
        "0",
        "1",
        "3",
        "42",
        "1.500000",
        "-7",
        "/p/IMG_1.jpg",
        "/照片/实况/a b.heic",
        "IMG_20240101_120000.jpg",
        "No such file or directory (os error 2)",
        "Permission denied",
        "{}",
        "{p1}",
        "a；b",
        "x：y",
        "中文",
        "mett",
        "stco",
        "Google",
        "HONOR",
        "\n",
        "；",
        " · ",
        "100%",
        "😀",
        "e\u{301}",
    ];
    let plain_texts: Vec<usize> = c
        .exact
        .values()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let fill = |t: &Template, values: &HashMap<String, String>| -> String {
        let mut out = t.pieces[0].clone();
        for (name, piece) in t.names.iter().zip(&t.pieces[1..]) {
            out.push_str(&values[name]);
            out.push_str(piece);
        }
        out
    };
    let mut texts = Vec::new();
    let all: Vec<usize> = (0..c.entries.len()).collect();
    for &i in &all {
        let t = &c.entries[i];
        let rounds = if t.names.is_empty() { 1 } else { per_entry };
        for _ in 0..rounds {
            let mut values = HashMap::new();
            for name in &t.names {
                if values.contains_key(name) {
                    continue;
                }
                let v = match next(4) {
                    0 | 1 => plain[next(plain.len())].to_string(),
                    2 => c.entries[plain_texts[next(plain_texts.len())]].pieces[0].clone(),
                    _ => {
                        let inner = &c.entries[c.templates[next(c.templates.len())]];
                        let mut iv = HashMap::new();
                        for n in &inner.names {
                            iv.entry(n.clone())
                                .or_insert_with(|| plain[next(plain.len())].to_string());
                        }
                        fill(inner, &iv)
                    }
                };
                values.insert(name.clone(), v);
            }
            texts.push(fill(t, &values));
        }
    }
    let seps = ["；", "\n", " · ", "：", "。", "，"];
    let base = texts.len();
    for _ in 0..chains {
        let n = 2 + next(3);
        let mut s = String::new();
        for k in 0..n {
            if k > 0 {
                s.push_str(seps[next(seps.len())]);
            }
            s.push_str(&texts[next(base)]);
        }
        texts.push(s);
    }
    texts
        .into_iter()
        .map(|t| json!({"text": t, "message": encode_at(&t, 0)}))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_renders_back_to_its_text() {
        for case in corpus(3, 2000, 7) {
            let text = case["text"].as_str().unwrap();
            assert_eq!(
                render(&case["message"], "zh").as_deref(),
                Some(text),
                "{case}"
            );
            assert!(render(&case["message"], "en").is_some(), "{case}");
        }
    }

    #[test]
    fn codes_and_params() {
        assert_eq!(encode("已停止"), json!({"code": "burst.stopped"}));
        let m = encode("实况已转换；已转换并校验；x");
        assert_eq!(m["code"], "live.live_photo_converted");
        assert_eq!(
            m["params"]["p1"],
            json!({"code": "live.converted_verified"})
        );
        assert_eq!(m["params"]["p2"], "x");
        assert_eq!(
            render(&m, "en").unwrap(),
            "Live Photo converted; Converted and verified; x"
        );
        assert_eq!(
            encode("plain"),
            json!({"code": "verbatim", "params": {"text": "plain"}})
        );
        let v = encode("你好世界");
        assert_eq!(v["code"], VERBATIM);
    }

    #[test]
    fn annotate_skips_paths() {
        let mut v = json!({"source": "/照片/a.jpg", "detail": "已停止", "notes": ["已停止", "x"], "n": 1,
                           "rows": [{"reason": "连拍目前仅支持 Apple 目标"}]});
        annotate(&mut v);
        assert!(v.get("source_message").is_none());
        assert_eq!(v["detail_message"]["code"], "burst.stopped");
        assert_eq!(v["notes_messages"][1]["code"], VERBATIM);
        assert!(v["rows"][0]["reason_message"].is_object());
    }
}
