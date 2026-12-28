//! What a message contains, for Zulip's `has:` search operators.

use html5gum::{DefaultEmitter, Token, Tokenizer};

/// Which kinds of content a message body has, as `has:link`, `has:image`, and `has:attachment`
/// understand them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContentFeatures {
    /// Any link, also one to a Channel or around an image.
    pub link: bool,
    /// An uploaded, linked, or inline image, or the still of a video preview. Emoji are none.
    pub image: bool,
    /// A link to an uploaded file, or its player.
    pub attachment: bool,
}

/// Reads the features of a message from its HTML without building a document. Never panics.
pub fn content_features(html: &str) -> ContentFeatures {
    let mut found = ContentFeatures::default();
    // Every feature needs one of these tags, and most messages have none.
    if !["<a", "<img", "<audio", "<video"]
        .iter()
        .any(|tag| html.contains(tag))
    {
        return found;
    }
    let mut emitter = DefaultEmitter::default();
    emitter.naively_switch_states(true);
    for token in Tokenizer::new_with_emitter(html, emitter) {
        let Ok(Token::StartTag(tag)) = token else {
            continue;
        };
        let attribute = |name: &[u8]| {
            let mut all = tag.attributes.iter();
            all.find(|(k, _)| k.as_slice() == name)
                .map(|(_, v)| String::from_utf8_lossy(v))
        };
        let uploaded = |name: &[u8]| attribute(name).is_some_and(|url| is_upload(&url));
        match tag.name.as_slice() {
            b"a" => {
                found.link |= attribute(b"href").is_some();
                found.attachment |= uploaded(b"href");
            }
            b"img" => {
                let is_emoji = attribute(b"class")
                    .is_some_and(|c| c.split_ascii_whitespace().any(|c| c == "emoji"));
                found.image |= !is_emoji;
                found.attachment |=
                    !is_emoji && (uploaded(b"src") || uploaded(b"data-original-src"));
            }
            b"audio" | b"video" => found.attachment |= uploaded(b"src"),
            _ => {}
        }
    }
    found
}

/// Whether `url` is an upload of the Organization itself, which the server links by path.
fn is_upload(url: &str) -> bool {
    url.trim_start_matches('/').starts_with("user_uploads/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_follow_the_markup_and_not_the_text() {
        let features = |link, image, attachment| ContentFeatures {
            link,
            image,
            attachment,
        };
        for (html, expected) in [
            ("<p>plain a link</p>", features(false, false, false)),
            (
                "<p>&lt;a href=\"/user_uploads/1/a\"&gt; &lt;img&gt;</p>",
                features(false, false, false),
            ),
            (
                r#"<p><a href="https://zulip.com">z</a></p>"#,
                features(true, false, false),
            ),
            (
                r##"<p><a class="stream" data-stream-id="9" href="/#narrow/channel/9-x">#x</a></p>"##,
                features(true, false, false),
            ),
            (
                r#"<p><span class="user-mention" data-user-id="5">@Admin</span></p>"#,
                features(false, false, false),
            ),
            (
                r#"<p><img alt=":x:" class="emoji" src="/user_avatars/2/emoji/images/1.png"></p>"#,
                features(false, false, false),
            ),
            (
                r#"<p><a href="/user_uploads/2/ab/file.pdf">file</a></p>"#,
                features(true, false, true),
            ),
            (
                r#"<div class="message_inline_image"><a href="https://a.test/b.png"><img src="https://camo.test/x"></a></div>"#,
                features(true, true, false),
            ),
            (
                r#"<p><img alt="a>b" class="inline-image" data-original-src="/user_uploads/2/d.png" src="/user_uploads/thumbnail/2/d.png/840x560.webp"></p>"#,
                features(false, true, true),
            ),
            (
                r#"<p><audio controls src="/user_uploads/2/voice.m4a"></audio></p>"#,
                features(false, false, true),
            ),
            (
                r#"<p><a href="https://other.test/user_uploads/2/a">elsewhere</a></p>"#,
                features(true, false, false),
            ),
            ("<a", features(false, false, false)),
        ] {
            assert_eq!(content_features(html), expected, "{html}");
        }
    }
}
