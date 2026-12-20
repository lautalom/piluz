//! Removes secrets and personal data from recorded JSON before it is written as a fixture.

use serde_json::Value;

/// Replacement for every scrubbed string.
pub const PLACEHOLDER: &str = "[SCRUBBED]";

/// JSON keys whose string values are replaced before a fixture is written.
const SCRUBBED_KEYS: &[&str] = &[
    "api_key",
    "email",
    "delivery_email",
    "sender_email",
    "otp_encrypted_api_key",
    "mobile_flow_otp",
    "password",
    "token",
    "bot_email",
    "owner_email",
];

/// Replaces scrubbed keys anywhere in `value` with [`PLACEHOLDER`] and removes raw email
/// addresses from every other string.
///
/// Only string values are replaced, so numbers, booleans, nulls, arrays and objects keep the
/// shape the server sent. Message HTML keeps its structure; only an email address inside it
/// changes.
pub fn scrub(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if SCRUBBED_KEYS.contains(&key.as_str()) && v.is_string() {
                    *v = Value::String(PLACEHOLDER.to_owned());
                } else {
                    scrub(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::String(s) if s.contains('@') => *s = scrub_emails(s),
        _ => {}
    }
}

fn is_local_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

fn is_domain_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-')
}

/// Replaces every `local@domain.tld` in `text` with [`PLACEHOLDER`].
///
/// `@` signs with no local part before them (Zulip mentions such as `@**Name**`, or the
/// rendered `@Name`) and domains without a dot are left alone.
pub fn scrub_emails(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let (head, tail) = rest.split_at(at);
        let after = &tail[1..];
        let local_len: usize = head
            .chars()
            .rev()
            .take_while(|c| is_local_char(*c))
            .map(char::len_utf8)
            .sum();
        let domain_full: usize = after
            .chars()
            .take_while(|c| is_domain_char(*c))
            .map(char::len_utf8)
            .sum();
        let domain = after[..domain_full].trim_end_matches(['.', '-']);
        let valid_domain = domain.contains('.') && !domain.starts_with(['.', '-']);
        if local_len > 0 && valid_domain {
            out.push_str(&head[..head.len() - local_len]);
            out.push_str(PLACEHOLDER);
            rest = &after[domain.len()..];
        } else {
            out.push_str(head);
            out.push('@');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scrubs_nested_secrets() {
        let mut v = json!({
            "api_key": "k", "messages": [{"sender_email": "a@b.test", "content": "<p>x</p>"}]
        });
        scrub(&mut v);
        assert_eq!(v["api_key"], PLACEHOLDER);
        assert_eq!(v["messages"][0]["sender_email"], PLACEHOLDER);
        assert_eq!(v["messages"][0]["content"], "<p>x</p>");
    }

    #[test]
    fn removes_inline_emails_and_keeps_html() {
        let html = concat!(
            "<p>ping <span class=\"user-mention\" data-user-id=\"7\">@Bob Example</span> ",
            "or <a href=\"mailto:carol.x@zune.test\">carol.x@zune.test</a>.</p>",
            "<div class=\"codehilite\"><pre><span></span><code>x = 1\n</code></pre></div>"
        );
        let mut v = json!({"content": html, "id": 5, "nested": {"n": null, "ok": true}});
        scrub(&mut v);
        let out = v["content"].as_str().unwrap_or_default();
        assert!(!out.contains("zune.test"), "{out}");
        assert!(
            out.contains("<span class=\"user-mention\" data-user-id=\"7\">@Bob Example</span>")
        );
        assert!(
            out.contains("<a href=\"mailto:[SCRUBBED]\">[SCRUBBED]</a>.</p>"),
            "{out}"
        );
        assert!(out.contains(
            "<div class=\"codehilite\"><pre><span></span><code>x = 1\n</code></pre></div>"
        ));
        assert_eq!(v["id"], 5);
        assert_eq!(v["nested"], json!({"n": null, "ok": true}));
    }

    #[test]
    fn keeps_value_types_for_scrubbed_keys() {
        let mut v = json!({"email": null, "password": 3, "delivery_email": "a@b.test", "user": {"email": "x@y.test"}});
        scrub(&mut v);
        assert_eq!(v["email"], Value::Null);
        assert_eq!(v["password"], 3);
        assert_eq!(v["delivery_email"], PLACEHOLDER);
        assert_eq!(v["user"]["email"], PLACEHOLDER);
    }

    #[test]
    fn mentions_and_bare_at_signs_survive() {
        for s in [
            "@**Alice Example**",
            "a @ b",
            "@channel",
            "see @topic.",
            "x@y",
        ] {
            assert_eq!(scrub_emails(s), s);
        }
        assert_eq!(scrub_emails("a@b.co, c@d.org."), "[SCRUBBED], [SCRUBBED].");
    }

    #[test]
    fn scrub_is_idempotent() {
        let mut v = json!({"content": "mail a@b.test now", "email": "a@b.test"});
        scrub(&mut v);
        let once = v.clone();
        scrub(&mut v);
        assert_eq!(v, once);
    }
}
