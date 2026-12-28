//! gettext for the UI. Lookups go through GLib (`g_dgettext`), and the
//! domain is bound with the C library's `bindtextdomain`, both provided by
//! the runtime and linked dynamically. No gettext implementation is
//! bundled or statically linked (see AGENTS.md, dependency rules).
//!
//! Message IDs are English; catalogs live in `linux/po` (zh_CN = zh-Hans,
//! zh_TW = zh-Hant). Extract with
//! `xgettext --language=C --from-code=UTF-8 -k -kgettext -kngettext:1,2`.

use crate::config::{GETTEXT_PACKAGE, LOCALEDIR};
use serde_json::Value;
use std::ffi::CString;
use std::os::raw::c_char;

extern "C" {
    fn bindtextdomain(domain: *const c_char, dir: *const c_char) -> *mut c_char;
    fn bind_textdomain_codeset(domain: *const c_char, codeset: *const c_char) -> *mut c_char;
}

/// Bind the app's domain. GTK sets the locale (`setlocale`) when it starts.
/// Uses `LOCALEDIR` when present (Flatpak / system installs), otherwise falls
/// back to a `locale` directory beside the running binary (native dev builds).
pub fn init() {
    let dir_path = {
        let configured = std::path::PathBuf::from(LOCALEDIR);
        if configured.is_dir() {
            configured
        } else {
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf));
            exe_dir
                .as_ref()
                .map(|d| d.join("locale"))
                .filter(|p| p.is_dir())
                .or_else(|| {
                    exe_dir
                        .as_ref()
                        .and_then(|d| d.parent().map(|p| p.join("locale")))
                        .filter(|p| p.is_dir())
                })
                .unwrap_or(configured)
        }
    };
    let (Ok(domain), Ok(dir), Ok(utf8)) = (
        CString::new(GETTEXT_PACKAGE),
        CString::new(dir_path.to_string_lossy().as_bytes()),
        CString::new("UTF-8"),
    ) else {
        return;
    };
    // SAFETY: valid NUL-terminated strings; glibc copies them.
    unsafe {
        bindtextdomain(domain.as_ptr(), dir.as_ptr());
        bind_textdomain_codeset(domain.as_ptr(), utf8.as_ptr());
    }
}

/// Translate `msgid` in the app's domain.
pub fn gettext(msgid: &str) -> String {
    gtk::glib::dgettext(Some(GETTEXT_PACKAGE), msgid).into()
}

/// A text the core returned, in the UI language: rendered from its message
/// code (`<key>_message`, see `momentstays_core::messages`) with the
/// catalog's msgids, or the text itself when it has none.
pub fn core_field(v: &Value, key: &str) -> String {
    v.get(format!("{key}_message"))
        .and_then(core_message)
        .unwrap_or_else(|| v[key].as_str().unwrap_or("").to_string())
}

/// Optional variant of [`core_field`]; returns `None` when `v[key]` is null or absent.
pub fn core_field_opt(v: &Value, key: &str) -> Option<String> {
    if v.get(key).is_none_or(Value::is_null) {
        None
    } else {
        Some(core_field(v, key))
    }
}

/// A core text in the UI language (rendered via its catalog message code).
pub fn core_text(text: &str) -> String {
    core_message(&momentstays_core::messages::encode(text)).unwrap_or_else(|| text.to_string())
}

/// A core error text in the UI language (the core gives its code).
pub fn core_error(text: &str) -> String {
    core_text(text)
}

/// Render a core message: `{name}` placeholders take plain text or nested
/// messages. None for an unknown code or a missing parameter.
pub fn core_message(m: &Value) -> Option<String> {
    render_with(m, &gettext)
}

fn render_with(m: &Value, translate: &dyn Fn(&str) -> String) -> Option<String> {
    let code = m["code"].as_str()?;
    let params = &m["params"];
    if code == momentstays_core::messages::VERBATIM {
        return params["text"].as_str().map(str::to_string);
    }
    let template = translate(crate::core_messages::msgid(code)?);
    let mut out = String::new();
    let mut rest = template.as_str();
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close = after.find('}')?;
        let value = match &params[&after[..close]] {
            Value::String(s) => s.clone(),
            v @ Value::Object(_) => render_with(v, translate)?,
            _ => return None,
        };
        out.push_str(&value);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Replace `{name}` placeholders, so translators can reorder them.
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (key, value) in args {
        out = out.replace(&format!("{{{key}}}"), value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{fill, render_with};
    use std::collections::HashMap;

    fn unquote(s: &str) -> String {
        let s = &s[1..s.len() - 1];
        let (mut out, mut it) = (String::new(), s.chars());
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(o) => out.push(o),
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn catalog(lang: &str) -> HashMap<String, String> {
        let path = format!("{}/po/{lang}.po", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(path).expect("po file");
        let (mut out, mut id) = (HashMap::new(), None);
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("msgid ") {
                id = Some(unquote(rest));
            } else if let (Some(rest), Some(key)) = (line.strip_prefix("msgstr "), id.take()) {
                out.insert(key, unquote(rest));
            }
        }
        out
    }

    /// Every core message code has its msgid, and the zh_CN catalog renders
    /// each text exactly as the core writes it (zh-Hans).
    #[test]
    fn core_messages_render_the_core_texts_in_zh_cn() {
        let zh = catalog("zh_CN");
        let tw = catalog("zh_TW");
        for (code, text, en) in momentstays_core::messages::entries() {
            assert_eq!(
                crate::core_messages::msgid(&code),
                Some(en.as_str()),
                "{code}"
            );
            assert_eq!(zh.get(&en), Some(&text), "zh_CN of {en:?}");
            assert!(
                tw.get(&en).is_some_and(|t| !t.is_empty()),
                "zh_TW of {en:?}"
            );
        }
        let to_zh = |id: &str| zh.get(id).cloned().unwrap_or_else(|| id.to_string());
        let mut n = 0;
        for case in momentstays_core::messages::corpus(20, 20_000, 9) {
            let text = case["text"].as_str().unwrap();
            assert_eq!(
                render_with(&case["message"], &to_zh).as_deref(),
                Some(text),
                "{case}"
            );
            let en = render_with(&case["message"], &|id: &str| id.to_string());
            assert_eq!(
                en,
                momentstays_core::messages::render(&case["message"], "en"),
                "{case}"
            );
            n += 1;
        }
        assert!(n > 20_000);
    }

    #[test]
    fn fill_replaces_named_placeholders() {
        assert_eq!(
            fill("{done} of {total}", &[("done", "3"), ("total", "9")]),
            "3 of 9"
        );
        assert_eq!(fill("{x}{x}", &[("x", "a")]), "aa");
        assert_eq!(fill("no args", &[]), "no args");
    }
}
