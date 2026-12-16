use crate::content::Article;
use pulldown_cmark::{Event, Parser};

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

    let mut position = 0;
    let mut in_paragraph = false;
    let mut text = String::new();
    while position < article.body.len() {
        if article.body[position..].starts_with("<!--") {
            position = skip_comment(&article.body, position);
            continue;
        }
        if article.body[position..].starts_with("<!") || article.body[position..].starts_with("<?")
        {
            position = skip_declaration(&article.body, position);
            continue;
        }

        if article.body.as_bytes()[position] == b'<' {
            if let Some(tag) = parse_tag(&article.body, position) {
                position = tag.end;
                match (tag.closing, tag.name.as_str()) {
                    (false, "p") if !tag.self_closing && !in_paragraph => {
                        in_paragraph = true;
                    }
                    (false, "br") if in_paragraph && !tag.self_closing => text.push(' '),
                    (false, "script" | "style") if !tag.self_closing => {
                        position = skip_raw_element(&article.body, position, &tag.name);
                    }
                    (false, "title" | "textarea") if !tag.self_closing => {
                        let end = skip_raw_element(&article.body, position, &tag.name);
                        if in_paragraph {
                            text.push_str(&decode_html_entities(&article.body[position..end]));
                        }
                        position = end;
                    }
                    (false, "iframe" | "noembed" | "noframes" | "noscript" | "xmp")
                        if !tag.self_closing =>
                    {
                        let end = skip_raw_element(&article.body, position, &tag.name);
                        if in_paragraph {
                            text.push_str(&article.body[position..end]);
                        }
                        position = end;
                    }
                    (false, "plaintext") if !tag.self_closing => {
                        if in_paragraph {
                            text.push_str(&article.body[position..]);
                        }
                        position = article.body.len();
                    }
                    (true, "p") if in_paragraph => {
                        let description = excerpt(&text);
                        if !description.is_empty() {
                            return description;
                        }
                        in_paragraph = false;
                        text.clear();
                    }
                    _ => {}
                }
                if tag.self_closing && in_paragraph && tag.name == "br" {
                    text.push(' ');
                }
                continue;
            }
            let remaining = &article.body.as_bytes()[position..];
            if remaining.get(1).is_some_and(u8::is_ascii_alphabetic)
                || (remaining.get(1) == Some(&b'/')
                    && remaining.get(2).is_some_and(u8::is_ascii_alphabetic))
            {
                break;
            }
        }

        let next = article.body[position..]
            .find('<')
            .map(|offset| position + offset)
            .unwrap_or(article.body.len());
        let end = if next == position {
            position
                + article.body[position..]
                    .chars()
                    .next()
                    .expect("position is before the end")
                    .len_utf8()
        } else {
            next
        };
        if in_paragraph {
            text.push_str(&decode_html_entities(&article.body[position..end]));
        }
        position = end;
    }
    excerpt(&text)
}

struct Tag {
    name: String,
    closing: bool,
    self_closing: bool,
    end: usize,
}

fn parse_tag(source: &str, start: usize) -> Option<Tag> {
    let bytes = source.as_bytes();
    let mut cursor = start + 1;
    let closing = bytes.get(cursor) == Some(&b'/');
    if closing {
        cursor += 1;
    }
    if !bytes.get(cursor).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let name_start = cursor;
    while bytes
        .get(cursor)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'-' || *byte == b':')
    {
        cursor += 1;
    }
    let name = source[name_start..cursor].to_ascii_lowercase();
    let mut quote = None;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        match (quote, byte) {
            (Some(delimiter), value) if value == delimiter => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'>') => {
                let self_closing = source[start..cursor].trim_end().ends_with('/');
                return Some(Tag {
                    name,
                    closing,
                    self_closing,
                    end: cursor + 1,
                });
            }
            _ => {}
        }
        cursor += 1;
    }
    None
}

fn skip_comment(source: &str, start: usize) -> usize {
    source[start + 4..]
        .find("-->")
        .map(|offset| start + 4 + offset + 3)
        .unwrap_or(source.len())
}

fn skip_declaration(source: &str, start: usize) -> usize {
    let bytes = source.as_bytes();
    let mut quote = None;
    let mut cursor = start + 2;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        match (quote, byte) {
            (Some(delimiter), value) if value == delimiter => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'>') => return cursor + 1,
            _ => {}
        }
        cursor += 1;
    }
    source.len()
}

fn skip_raw_element(source: &str, start: usize, name: &str) -> usize {
    let bytes = source.as_bytes();
    let name_bytes = name.as_bytes();
    let mut candidate = start;
    while candidate + name_bytes.len() + 2 <= bytes.len() {
        if bytes[candidate] == b'<'
            && bytes[candidate + 1] == b'/'
            && bytes[candidate + 2..candidate + 2 + name_bytes.len()]
                .eq_ignore_ascii_case(name_bytes)
        {
            let delimiter = bytes.get(candidate + name_bytes.len() + 2).copied();
            if delimiter
                .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
                && parse_tag(source, candidate).is_some_and(|tag| tag.closing && tag.name == name)
            {
                return candidate;
            }
        }
        candidate += 1;
    }
    source.len()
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

fn decode_html_entities(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut position = 0;
    while position < text.len() {
        if text.as_bytes()[position] == b'&' {
            if let Some((end, value)) = decode_character_reference(text, position) {
                decoded.push_str(&value);
                position = end;
                continue;
            }
        }
        let character = text[position..]
            .chars()
            .next()
            .expect("position is before the end");
        decoded.push(character);
        position += character.len_utf8();
    }
    decoded
}

fn decode_character_reference(text: &str, ampersand: usize) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    let start = ampersand + 1;
    if bytes.get(start) == Some(&b'#') {
        let mut digits_start = start + 1;
        let radix = if matches!(bytes.get(digits_start), Some(b'x' | b'X')) {
            digits_start += 1;
            16
        } else {
            10
        };
        let mut end = digits_start;
        while bytes.get(end).is_some_and(|byte| {
            if radix == 16 {
                byte.is_ascii_hexdigit()
            } else {
                byte.is_ascii_digit()
            }
        }) {
            end += 1;
        }
        if end == digits_start {
            return None;
        }
        let value = u32::from_str_radix(&text[digits_start..end], radix).unwrap_or(u32::MAX);
        if bytes.get(end) == Some(&b';') {
            end += 1;
        }
        return Some((end, numeric_html_character(value).to_string()));
    }

    let mut name_end = start;
    while bytes.get(name_end).is_some_and(u8::is_ascii_alphanumeric) {
        name_end += 1;
    }
    if name_end == start {
        return None;
    }
    if bytes.get(name_end) == Some(&b';') {
        let value = decode_named_entity(&text[start..name_end])?;
        return Some((name_end + 1, value));
    }

    for end in (start + 1..=name_end).rev() {
        let name = &text[start..end];
        if is_legacy_entity(name) {
            if let Some(value) = decode_named_entity(name) {
                return Some((end, value));
            }
        }
    }
    None
}

fn is_legacy_entity(name: &str) -> bool {
    const LEGACY_NAMES: &str = "AElig AMP Aacute Acirc Agrave Aring Atilde Auml COPY Ccedil ETH Eacute Ecirc Egrave Euml GT Iacute Icirc Igrave Iuml LT Ntilde Oacute Ocirc Ograve Oslash Otilde Ouml QUOT REG THORN Uacute Ucirc Ugrave Uuml Yacute aacute acirc acute aelig agrave amp aring atilde auml brvbar ccedil cedil cent copy curren deg divide eacute ecirc egrave eth euml frac12 frac14 frac34 gt iacute icirc iexcl igrave iquest iuml laquo lt macr micro middot nbsp not ntilde oacute ocirc ograve ordf ordm oslash otilde ouml para plusmn pound quot raquo reg sect shy sup1 sup2 sup3 szlig thorn times uacute ucirc ugrave uml uuml yacute yen yuml";
    LEGACY_NAMES
        .split_ascii_whitespace()
        .any(|legacy| legacy == name)
}

fn decode_named_entity(name: &str) -> Option<String> {
    let reference = format!("&{name};");
    let mut decoded = String::new();
    for event in Parser::new(&reference) {
        if let Event::Text(text) = event {
            decoded.push_str(&text);
        }
    }
    (decoded != reference).then_some(decoded)
}

fn numeric_html_character(value: u32) -> char {
    const WINDOWS_1252: [u32; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039,
        0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014,
        0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    let value = if (0x80..=0x9f).contains(&value) {
        WINDOWS_1252[(value - 0x80) as usize]
    } else {
        value
    };
    if value == 0 || value > 0x10ffff || (0xd800..=0xdfff).contains(&value) {
        '\u{fffd}'
    } else {
        char::from_u32(value).unwrap_or('\u{fffd}')
    }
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
    use super::{article_description, canonical_url, excerpt, make_sitemap};
    use crate::content::Article;

    #[test]
    fn article_description_matches_go_cases() {
        for body in ["<p>Hello <a", "<p>Hello </a", "<p>Hello <a x=\""] {
            assert_eq!(
                article_description(&Article {
                    body: body.to_owned(),
                    ..Article::default()
                }),
                "Hello"
            );
        }
        let cases = [
            (
                "explicit",
                "  Written by the author  ",
                "<p>Other text.</p>",
                "Written by the author",
            ),
            (
                "markup",
                "",
                r#"<p>Hello <strong>world</strong> &amp; <a href="/">friends</a>.</p><p>Second.</p>"#,
                "Hello world & friends.",
            ),
            (
                "empty paragraph",
                "",
                r#"<p><img src="x"></p><p>Useful text.</p>"#,
                "Useful text.",
            ),
            (
                "line breaks",
                "",
                "<p>First<br>second<br/>third.</p>",
                "First second third.",
            ),
            (
                "script",
                "",
                "<p>Hello <script>bad()</script>world.</p>",
                "Hello world.",
            ),
            (
                "style and comments",
                "",
                "<p>A<!-- hidden --><style>.hidden { content: 'x'; }</style>B</p>",
                "AB",
            ),
            (
                "entities",
                "",
                "<p>&#x41; &copy; &nbsp;done</p>",
                "A © done",
            ),
            (
                "full named and legacy references",
                "",
                "<p>&eacute; &NotEqualTilde; &copy &copycat</p>",
                "é ≂̸ © ©cat",
            ),
            (
                "numeric references without semicolons",
                "",
                "<p>&#65 &#x1F642; &#128;</p>",
                "A 🙂 €",
            ),
            (
                "unclosed paragraph at EOF",
                "",
                "<p>Useful text without a closing tag",
                "Useful text without a closing tag",
            ),
            (
                "raw script end-tag matching",
                "",
                "<p>A<script>hidden</scriptx><p>also hidden</p></script>B</p>",
                "AB",
            ),
            (
                "raw script outside paragraph",
                "",
                "<script><p>hidden</p></script><p>Visible.</p>",
                "Visible.",
            ),
            (
                "RCDATA tags remain text",
                "",
                "<p>A<textarea>&copy;<b>x</b></textarea>B</p>",
                "A©<b>x</b>B",
            ),
            (
                "declarations are not text",
                "",
                "<p>A<!DOCTYPE x>B</p>",
                "AB",
            ),
            ("no paragraph", "", "<h2>Heading</h2>", ""),
        ];
        for (name, description, body, expected) in cases {
            let article = Article {
                description: description.to_owned(),
                body: body.to_owned(),
                ..Article::default()
            };
            assert_eq!(article_description(&article), expected, "{name}");
        }
    }

    #[test]
    fn excerpts_match_go_rune_and_word_limits() {
        for text in ["é".repeat(200), "long words ".repeat(30)] {
            let result = excerpt(&text);
            assert!(result.chars().count() <= 160, "{result:?}");
            assert!(result.ends_with('…'), "{result:?}");
        }
        assert_eq!(excerpt(&"x".repeat(200)).chars().count(), 160);
        assert_eq!(excerpt("small text"), "small text");
        assert_eq!(excerpt(" one\n\t two  "), "one two");
    }

    #[test]
    fn canonical_urls_escape_path_bytes_like_go() {
        assert_eq!(
            canonical_url("K.example", "/"),
            "https://%E2%84%AA.example/"
        );
        assert_eq!(
            canonical_url("example.com", "foo"),
            "https://example.com/foo"
        );
        assert_eq!(
            canonical_url("test.example.org", "/writing/café & tea/"),
            "https://test.example.org/writing/caf%C3%A9%20&%20tea/"
        );
        assert_eq!(
            canonical_url("example.org", "/a?b#c%2F"),
            "https://example.org/a%3Fb%23c%252F"
        );
        assert_eq!(
            canonical_url("example.org", "/a!$&'()*+,;=:@/~"),
            "https://example.org/a!$&'()*+,;=:@/~"
        );
        assert_eq!(canonical_url("example.org", "/"), "https://example.org/");
    }

    #[test]
    fn sitemap_sorts_and_escapes_locations() {
        let mut locations = vec![
            "https://example.org/z".to_owned(),
            "https://example.org/a&b".to_owned(),
            "https://example.org/a".to_owned(),
        ];
        let xml = String::from_utf8(make_sitemap(&mut locations)).unwrap();
        assert_eq!(
            locations,
            [
                "https://example.org/a",
                "https://example.org/a&b",
                "https://example.org/z"
            ]
        );
        assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(xml.contains(&format!("xmlns=\"{}\"", super::SITEMAP_NAMESPACE)));
        assert!(xml.contains("<loc>https://example.org/a&amp;b</loc>"));
        assert!(xml.contains("<loc>https://example.org/a</loc>"));
        let ordered = xml.find("<loc>https://example.org/a</loc>").unwrap()
            < xml.find("<loc>https://example.org/a&amp;b</loc>").unwrap();
        assert!(ordered);
        assert!(xml.ends_with("</urlset>\n"));

        let exact = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"{}\">\n  <url>\n    <loc>https://example.org/a</loc>\n  </url>\n  <url>\n    <loc>https://example.org/a&amp;b</loc>\n  </url>\n  <url>\n    <loc>https://example.org/z</loc>\n  </url>\n</urlset>\n",
            super::SITEMAP_NAMESPACE
        );
        assert_eq!(xml, exact);
    }

    #[test]
    fn sitemap_text_escaping_matches_go_encoding_xml() {
        let mut locations = vec!["https://example.org/a&b<\"'\r".to_owned()];
        let xml = String::from_utf8(make_sitemap(&mut locations)).unwrap();
        assert!(xml.contains("<loc>https://example.org/a&amp;b&lt;&#34;&#39;&#xD;</loc>"));
    }

    #[test]
    fn empty_sitemap_matches_xml_marshaler_shape() {
        let mut locations: Vec<String> = Vec::new();
        let xml = String::from_utf8(make_sitemap(&mut locations)).unwrap();
        assert!(xml.ends_with(&format!(
            "<urlset xmlns=\"{}\"></urlset>\n",
            super::SITEMAP_NAMESPACE
        )));
    }

    #[test]
    fn sitemap_sorts_and_keeps_duplicate_locations() {
        let mut locations = vec!["b".to_owned(), "a".to_owned(), "b".to_owned()];
        let xml = String::from_utf8(make_sitemap(&mut locations)).unwrap();
        assert_eq!(locations, ["a", "b", "b"]);
        assert_eq!(xml.matches("<url>").count(), 3);
    }
}
