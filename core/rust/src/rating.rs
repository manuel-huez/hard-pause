use html5gum::{State, Token, Tokenizer};
use serde::Deserialize;

const RTA: &str = "RTA-5042-1996-1400-1577-RTA";

#[derive(Deserialize)]
pub struct Response {
    pub header: String,
    pub html: String,
}

pub fn labelled(response: Response) -> bool {
    if response.header.to_ascii_uppercase().contains(RTA) {
        return true;
    }

    // Only metadata can precede the (possibly implied) start of the body.
    // Switch tokenization modes so markup in scripts, titles and styles is text.
    let mut tokens = Tokenizer::new(response.html.trim_start_matches('\u{feff}'));
    let mut in_text = false;
    while let Some(Ok(token)) = tokens.next() {
        match token {
            Token::StartTag(tag) => match tag.name.as_slice() {
                b"meta" => {
                    let attr = |name: &[u8]| {
                        tag.attributes
                            .get(name)
                            .and_then(|v| std::str::from_utf8(v).ok())
                            .unwrap_or_default()
                    };
                    let name = match attr(b"name") {
                        "" => attr(b"http-equiv"),
                        value => value,
                    };
                    if name.trim().eq_ignore_ascii_case("rating")
                        && attr(b"content").trim().eq_ignore_ascii_case(RTA)
                    {
                        return true;
                    }
                }
                b"html" | b"head" | b"base" | b"basefont" | b"bgsound" | b"link" => {}
                name @ (b"title" | b"script" | b"style" | b"noscript" | b"noframes") => {
                    in_text = true;
                    tokens.set_state(match name {
                        b"title" => State::RcData,
                        b"script" => State::ScriptData,
                        _ => State::RawText,
                    });
                }
                _ => break,
            },
            Token::EndTag(tag) => match tag.name.as_slice() {
                b"head" | b"html" | b"body" | b"br" => break,
                _ => in_text = false,
            },
            Token::String(text) if !in_text && !text.trim_ascii().is_empty() => break,
            _ => {}
        }
    }
    false
}
