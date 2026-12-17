use std::cell::RefCell;
use std::rc::Rc;

use crate::content::Article;
use lol_html::{element, end_tag, rewrite_str, text, RewriteStrSettings};

const SITEMAP_NAMESPACE: &str = "http://www.sitemaps.org/schemas/sitemap/0.9";

/// Return the HTTPS URL for a host and route.
pub fn canonical_url(domain: &str, route: &str) -> String {
    let mut url = String::with_capacity("https://".len() + domain.len() + route.len());
    url.push_str("https://");
    for byte in domain.bytes() {
        if byte.is_ascii() {
            url.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(&mut url, "%{byte:02X}").expect("write to String cannot fail");
        }
    }
    if !domain.is_empty() && !route.is_empty() && !route.starts_with('/') {
        url.push('/');
    }
    for byte in route.bytes() {
        if is_path_byte(byte) {
            url.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(&mut url, "%{byte:02X}").expect("write to String cannot fail");
        }
    }
    url
}

fn is_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'/'
        )
}

/// Return the explicit description or the first useful paragraph from an article.
pub fn article_description(article: &Article) -> String {
    let description = article.description.trim();
    if !description.is_empty() {
        return description.to_owned();
    }

    let state = Rc::new(RefCell::new(ParagraphState::default()));
    let paragraph_state = state.clone();
    let ignored_state = state.clone();
    let break_state = state.clone();
    let text_state = state.clone();
    let settings = RewriteStrSettings {
        element_content_handlers: vec![
            element!("p", move |element| {
                paragraph_state.borrow_mut().start_paragraph();
                let state = paragraph_state.clone();
                element.on_end_tag(end_tag!(move |_end| {
                    state.borrow_mut().finish_paragraph();
                    Ok(())
                }))?;
                Ok(())
            }),
            element!("script, style", move |element| {
                ignored_state.borrow_mut().ignored_depth += 1;
                let state = ignored_state.clone();
                element.on_end_tag(end_tag!(move |_end| {
                    let mut state = state.borrow_mut();
                    state.ignored_depth = state.ignored_depth.saturating_sub(1);
                    Ok(())
                }))?;
                Ok(())
            }),
            element!("br", move |_element| {
                let mut state = break_state.borrow_mut();
                if state.in_paragraph && state.ignored_depth == 0 && state.description.is_none() {
                    state.text.push(' ');
                }
                Ok(())
            }),
            text!("p", move |chunk| {
                let mut state = text_state.borrow_mut();
                if state.in_paragraph && state.ignored_depth == 0 && state.description.is_none() {
                    state.text.push_str(chunk.as_str());
                }
                Ok(())
            }),
        ],
        ..RewriteStrSettings::new()
    };

    if rewrite_str(&article.body, settings).is_err() {
        return String::new();
    }
    let mut state = state.borrow_mut();
    state.finish_paragraph();
    state.description.clone().unwrap_or_default()
}

#[derive(Default)]
struct ParagraphState {
    in_paragraph: bool,
    ignored_depth: usize,
    text: String,
    description: Option<String>,
}

impl ParagraphState {
    fn start_paragraph(&mut self) {
        if self.description.is_some() {
            return;
        }
        self.finish_paragraph();
        self.in_paragraph = true;
        self.text.clear();
    }

    fn finish_paragraph(&mut self) {
        if !self.in_paragraph {
            return;
        }
        let description = excerpt(html_escape::decode_html_entities(&self.text).as_ref());
        if !description.is_empty() {
            self.description = Some(description);
        }
        self.in_paragraph = false;
        self.text.clear();
    }
}

fn excerpt(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let characters = collapsed.chars().collect::<Vec<_>>();
    const LIMIT: usize = 160;
    if characters.len() <= LIMIT {
        return collapsed;
    }

    let mut cut = LIMIT - 1;
    while cut > 0 && !characters[cut].is_whitespace() {
        cut -= 1;
    }
    if cut == 0 {
        cut = LIMIT - 1;
    }
    let prefix = characters[..cut].iter().collect::<String>();
    format!("{}…", prefix.trim())
}

/// Return an XML sitemap and sort its locations in place.
pub fn make_sitemap(locations: &mut [String]) -> Vec<u8> {
    locations.sort();
    let mut sitemap = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if locations.is_empty() {
        sitemap.push_str("<urlset xmlns=\"");
        sitemap.push_str(SITEMAP_NAMESPACE);
        sitemap.push_str("\"></urlset>\n");
    } else {
        sitemap.push_str("<urlset xmlns=\"");
        sitemap.push_str(SITEMAP_NAMESPACE);
        sitemap.push_str("\">\n");
        for location in locations {
            sitemap.push_str("  <url>\n    <loc>");
            escape_xml_text(location, &mut sitemap);
            sitemap.push_str("</loc>\n  </url>\n");
        }
        sitemap.push_str("</urlset>\n");
    }
    sitemap.into_bytes()
}

fn escape_xml_text(text: &str, output: &mut String) {
    for character in text.chars() {
        match character {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&#34;"),
            '\'' => output.push_str("&#39;"),
            '\r' => output.push_str("&#xD;"),
            '\0'..='\u{8}' | '\u{b}'..='\u{c}' | '\u{e}'..='\u{1f}' => output.push('\u{fffd}'),
            _ => output.push(character),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{article_description, canonical_url, make_sitemap};
    use crate::content::Article;

    #[test]
    fn descriptions_use_first_visible_paragraph_and_decode_entities() {
        let article = Article {
            body: "<h2>Title</h2><p>Hello <b>world</b>, &amp; friends<br>today.</p><p>Later.</p>"
                .to_owned(),
            ..Article::default()
        };
        assert_eq!(
            article_description(&article),
            "Hello world, & friends today."
        );

        let article = Article {
            body: "<p>hidden<script>not text</script><style>nor this</style> visible</p>"
                .to_owned(),
            ..Article::default()
        };
        assert_eq!(article_description(&article), "hidden visible");

        let article = Article {
            body: "<p><img src=x></p><p>Useful &#x41; &copy; &NotEqualTilde; text</p>".to_owned(),
            ..Article::default()
        };
        assert_eq!(article_description(&article), "Useful A © ≂̸ text");
    }

    #[test]
    fn explicit_descriptions_and_excerpts_keep_go_rules() {
        let article = Article {
            description: "  Written by the author  ".to_owned(),
            body: "<p>Ignored.</p>".to_owned(),
            ..Article::default()
        };
        assert_eq!(article_description(&article), "Written by the author");

        let long = Article {
            body: format!("<p>{}</p>", "é ".repeat(100)),
            ..Article::default()
        };
        let result = article_description(&long);
        assert!(result.chars().count() <= 160);
        assert!(result.ends_with('…'));
    }

    #[test]
    fn canonical_urls_escape_paths_as_go_does() {
        assert_eq!(
            canonical_url("K.example", "/"),
            "https://%E2%84%AA.example/"
        );
        assert_eq!(
            canonical_url("test.example.org", "/writing/café & tea/"),
            "https://test.example.org/writing/caf%C3%A9%20&%20tea/"
        );
        assert_eq!(
            canonical_url("example.org", "/a?b#c%2F"),
            "https://example.org/a%3Fb%23c%252F"
        );
    }

    #[test]
    fn sitemap_sorts_and_escapes_locations() {
        let mut locations = vec![
            "https://example.org/z".to_owned(),
            "https://example.org/a&b\r".to_owned(),
            "https://example.org/a".to_owned(),
        ];
        let xml = String::from_utf8(make_sitemap(&mut locations)).unwrap();
        assert_eq!(
            locations,
            [
                "https://example.org/a",
                "https://example.org/a&b\r",
                "https://example.org/z"
            ]
        );
        assert!(xml.contains("https://example.org/a&amp;b&#xD;"));
        assert!(xml.ends_with("</urlset>\n"));
    }
}
