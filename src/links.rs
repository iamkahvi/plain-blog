//! Mark external web links in rendered HTML.
//!
//! This module preserves source text for tokens that it does not change. It
//! uses `pulldown-cmark` for entity lookup, with adjustments for x/net/html.

use std::net::Ipv6Addr;

use pulldown_cmark::{Event, Parser};

const EXTERNAL_LINK_ICON: &str = "<svg class=\"external-link-icon\" viewBox=\"0 0 16 16\" aria-hidden=\"true\"><path d=\"M9 3h4v4M13 3 7 9M13 9v4H3V3h4\"/></svg>";

/// Mark external HTTP links and add safe new-tab attributes by default.
pub fn external_links(input: &str) -> Result<String, String> {
    if !input.contains('<') {
        return Ok(input.to_owned());
    }

    let mut output = String::with_capacity(input.len());
    let mut position = 0;
    let mut anchor_suffixes = Vec::<String>::new();
    let mut raw_tag: Option<String> = None;

    while position < input.len() {
        if let Some(tag) = raw_tag.as_deref() {
            if tag == "plaintext" {
                output.push_str(&input[position..]);
                break;
            }
            let Some(relative_end) = find_raw_end_tag(&input[position..], tag) else {
                output.push_str(&input[position..]);
                break;
            };
            let end = position + relative_end;
            output.push_str(&input[position..end]);
            position = end;
            raw_tag = None;
        }

        let Some(relative_open) = input[position..].find('<') else {
            output.push_str(&input[position..]);
            break;
        };
        let open = position + relative_open;
        output.push_str(&input[position..open]);
        position = open;

        if input[position..].starts_with("<!--") {
            let end = find_comment_end(input, position + 4).unwrap_or(input.len());
            output.push_str(&input[position..end]);
            position = end;
            continue;
        }
        if input[position..].starts_with("<!") || input[position..].starts_with("<?") {
            let end = find_markup_declaration_end(input, position).unwrap_or(input.len());
            output.push_str(&input[position..end]);
            position = end;
            continue;
        }
        if input[position..].starts_with("</")
            && input
                .as_bytes()
                .get(position + 2)
                .is_some_and(|byte| !byte.is_ascii_alphabetic())
        {
            let end = input[position + 2..]
                .find('>')
                .map_or(input.len(), |relative| position + 3 + relative);
            output.push_str(&input[position..end]);
            position = end;
            continue;
        }

        let Some(token) = parse_tag(input, position) else {
            if looks_like_tag_opener(input, position) {
                break;
            }
            output.push('<');
            position += 1;
            continue;
        };
        position = token.end;

        if token.kind == TagKind::End {
            if token.name == "a" && !anchor_suffixes.is_empty() {
                let suffix = anchor_suffixes.pop().unwrap_or_default();
                if !suffix.is_empty() {
                    output.push_str(&suffix);
                }
            }
            output.push_str(&input[token.start..token.end]);
            continue;
        }

        let is_regular_start = token.kind == TagKind::Start && !token.self_closing;
        let mut serialized = None;
        let mut suffix = String::new();
        if token.name == "a" {
            let mut attrs = token.attrs;
            if external_web_link(&attrs) {
                let changed = new_tab_link(&mut attrs);
                let marked = attrs
                    .iter()
                    .any(|attr| attr.key == "data-external-link-icon");
                let is_new_tab = attrs
                    .iter()
                    .find(|attr| attr.key == "target")
                    .is_some_and(|attr| attr.value.eq_ignore_ascii_case("_blank"));
                let mut changed = changed;
                if !marked && is_regular_start {
                    attrs.push(Attribute {
                        key: "data-external-link-icon".to_owned(),
                        value: String::new(),
                    });
                    changed = true;
                    let description = if is_new_tab {
                        "external link, opens in a new tab"
                    } else {
                        "external link"
                    };
                    suffix = format!(
                        "{EXTERNAL_LINK_ICON}<span class=\"visually-hidden\"> ({description})</span>"
                    );
                }
                if changed {
                    serialized = Some(serialize_tag(&token.name, &attrs, token.self_closing));
                }
            }
            if is_regular_start {
                anchor_suffixes.push(suffix);
            }
        }

        if token.kind == TagKind::Start {
            raw_tag = raw_text_tag(&token.name).map(str::to_owned);
        }
        if let Some(serialized) = serialized {
            output.push_str(&serialized);
        } else {
            output.push_str(&input[token.start..token.end]);
        }
    }

    Ok(output)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TagKind {
    Start,
    End,
}

#[derive(Clone, Debug)]
struct Attribute {
    key: String,
    value: String,
}

#[derive(Debug)]
struct Tag {
    start: usize,
    end: usize,
    kind: TagKind,
    name: String,
    attrs: Vec<Attribute>,
    self_closing: bool,
}

fn looks_like_tag_opener(input: &str, start: usize) -> bool {
    let bytes = input.as_bytes();
    bytes.get(start + 1).is_some_and(u8::is_ascii_alphabetic)
        || (bytes.get(start + 1) == Some(&b'/')
            && bytes.get(start + 2).is_some_and(u8::is_ascii_alphabetic))
}

fn parse_tag(input: &str, start: usize) -> Option<Tag> {
    let bytes = input.as_bytes();
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let mut cursor = start + 1;
    let kind = if bytes.get(cursor) == Some(&b'/') {
        cursor += 1;
        TagKind::End
    } else {
        TagKind::Start
    };
    if !bytes.get(cursor).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }

    let name_start = cursor;
    while cursor < bytes.len()
        && !is_html_space(bytes[cursor])
        && bytes[cursor] != b'/'
        && bytes[cursor] != b'>'
    {
        cursor += 1;
    }
    let name = input[name_start..cursor].to_ascii_lowercase();

    if kind == TagKind::End {
        let end = find_end_tag_end(input, cursor)?;
        return Some(Tag {
            start,
            end,
            kind,
            name,
            attrs: Vec::new(),
            self_closing: false,
        });
    }

    let mut attrs = Vec::new();
    let mut self_closing = false;
    loop {
        while cursor < bytes.len() && is_html_space(bytes[cursor]) {
            cursor += 1;
        }
        match bytes.get(cursor).copied()? {
            b'>' => {
                self_closing |= cursor > start && bytes[cursor - 1] == b'/';
                return Some(Tag {
                    start,
                    end: cursor + 1,
                    kind,
                    name,
                    attrs,
                    self_closing,
                });
            }
            b'/' if bytes.get(cursor + 1) == Some(&b'>') => {
                self_closing = true;
                return Some(Tag {
                    start,
                    end: cursor + 2,
                    kind,
                    name,
                    attrs,
                    self_closing,
                });
            }
            b'/' => cursor += 1,
            _ => {
                let attr_start = cursor;
                if bytes[cursor] == b'=' {
                    cursor += 1;
                }
                while cursor < bytes.len()
                    && !is_html_space(bytes[cursor])
                    && !matches!(bytes[cursor], b'/' | b'>' | b'=')
                {
                    cursor += 1;
                }
                if cursor == attr_start {
                    cursor += 1;
                    continue;
                }
                let key = input[attr_start..cursor].to_ascii_lowercase();
                while cursor < bytes.len() && is_html_space(bytes[cursor]) {
                    cursor += 1;
                }
                let value = if bytes.get(cursor) == Some(&b'=') {
                    cursor += 1;
                    while cursor < bytes.len() && is_html_space(bytes[cursor]) {
                        cursor += 1;
                    }
                    let raw_value = match bytes.get(cursor).copied()? {
                        b'\'' | b'"' => {
                            let quote = bytes[cursor];
                            cursor += 1;
                            let value_start = cursor;
                            while cursor < bytes.len() && bytes[cursor] != quote {
                                cursor += 1;
                            }
                            let raw = &input[value_start..cursor];
                            if cursor < bytes.len() {
                                cursor += 1;
                            }
                            raw
                        }
                        _ => {
                            let value_start = cursor;
                            while cursor < bytes.len()
                                && !is_html_space(bytes[cursor])
                                && bytes[cursor] != b'>'
                            {
                                cursor += 1;
                            }
                            &input[value_start..cursor]
                        }
                    };
                    decode_attribute_value(raw_value)
                } else {
                    String::new()
                };
                attrs.push(Attribute { key, value });
            }
        }
    }
}

fn find_comment_end(input: &str, mut cursor: usize) -> Option<usize> {
    const COMMENT_START: u8 = 0;
    const COMMENT_START_DASH: u8 = 1;
    const COMMENT: u8 = 2;
    const COMMENT_END_DASH: u8 = 3;
    const COMMENT_END: u8 = 4;
    const COMMENT_END_BANG: u8 = 5;

    let bytes = input.as_bytes();
    let mut state = COMMENT_START;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        cursor += 1;
        state = match (state, byte) {
            (COMMENT_START, b'-') => COMMENT_START_DASH,
            (COMMENT_START, b'>') => return Some(cursor),
            (COMMENT_START, _) => COMMENT,
            (COMMENT_START_DASH, b'-') => COMMENT_END,
            (COMMENT_START_DASH, b'>') => return Some(cursor),
            (COMMENT_START_DASH, _) => COMMENT,
            (COMMENT, b'-') => COMMENT_END_DASH,
            (COMMENT, _) => COMMENT,
            (COMMENT_END_DASH, b'-') => COMMENT_END,
            (COMMENT_END_DASH, _) => COMMENT,
            (COMMENT_END, b'>') => return Some(cursor),
            (COMMENT_END, b'!') => COMMENT_END_BANG,
            (COMMENT_END, b'-') => COMMENT_END,
            (COMMENT_END, _) => COMMENT,
            (COMMENT_END_BANG, b'>') => return Some(cursor),
            (COMMENT_END_BANG, b'-') => COMMENT_END_DASH,
            (COMMENT_END_BANG, _) => COMMENT,
            _ => COMMENT,
        };
    }
    None
}

fn find_markup_declaration_end(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let doctype = input
        .get(start..start + 9)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<!doctype"))
        && bytes
            .get(start + 9)
            .is_none_or(|byte| is_html_space(*byte) || *byte == b'>');
    if doctype {
        find_tag_end(input, start + 2)
    } else {
        bytes[start + 2..]
            .iter()
            .position(|&byte| byte == b'>')
            .map(|relative| start + 2 + relative + 1)
    }
}

fn find_end_tag_end(input: &str, cursor: usize) -> Option<usize> {
    input.as_bytes()[cursor..]
        .iter()
        .position(|&byte| byte == b'>')
        .map(|relative| cursor + relative + 1)
}

fn find_tag_end(input: &str, mut cursor: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut quote = None;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if let Some(active_quote) = quote {
            if byte == active_quote {
                quote = None;
            }
        } else if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
        } else if byte == b'>' {
            return Some(cursor + 1);
        }
        cursor += 1;
    }
    None
}

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn raw_text_tag(tag: &str) -> Option<&'static str> {
    match tag {
        "iframe" => Some("iframe"),
        "noembed" => Some("noembed"),
        "noframes" => Some("noframes"),
        "noscript" => Some("noscript"),
        "plaintext" => Some("plaintext"),
        "script" => Some("script"),
        "style" => Some("style"),
        "textarea" => Some("textarea"),
        "title" => Some("title"),
        "xmp" => Some("xmp"),
        _ => None,
    }
}

fn find_raw_end_tag(input: &str, tag: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut search_from = 0;
    while search_from < bytes.len() {
        let relative = input[search_from..].find("</")?;
        let candidate = search_from + relative;
        let name_start = candidate + 2;
        let name_end = name_start + tag.len();
        if input
            .get(name_start..name_end)
            .is_some_and(|name| name.eq_ignore_ascii_case(tag))
            && name_end < bytes.len()
            && (is_html_space(bytes[name_end]) || matches!(bytes[name_end], b'/' | b'>'))
        {
            return Some(candidate);
        }
        search_from = candidate + 2;
    }
    None
}

fn external_web_link(attrs: &[Attribute]) -> bool {
    let Some(href) = attrs.iter().find(|attr| attr.key == "href") else {
        return false;
    };
    parsed_web_url(&href.value)
}

fn parsed_web_url(value: &str) -> bool {
    let value = value.trim_matches(char::is_whitespace);
    if value.is_empty() || has_url_control_byte(value) || !valid_percent_escapes(value) {
        return false;
    }

    let url = value.split('#').next().unwrap_or(value);
    let url = url.split('?').next().unwrap_or(url);
    let scheme_end = url.find(':').filter(|&colon| {
        let scheme = &url[..colon];
        !scheme.is_empty()
            && scheme.as_bytes()[0].is_ascii_alphabetic()
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    });
    let (scheme, rest) = if let Some(end) = scheme_end {
        (&url[..end], &url[end + 1..])
    } else {
        ("", url)
    };
    if !scheme.is_empty()
        && !scheme.eq_ignore_ascii_case("http")
        && !scheme.eq_ignore_ascii_case("https")
    {
        return false;
    }

    if !rest.starts_with("//") || (scheme.is_empty() && rest.starts_with("///")) {
        return false;
    }
    let authority = rest[2..].split('/').next().unwrap_or_default();
    let (userinfo, host) = authority
        .rsplit_once('@')
        .map_or((None, authority), |(userinfo, host)| (Some(userinfo), host));
    if userinfo.is_some_and(|value| !valid_userinfo(value)) {
        return false;
    }
    !host.is_empty() && valid_authority_host(host)
}

fn has_url_control_byte(value: &str) -> bool {
    value.bytes().any(|byte| byte <= 0x1f || byte == 0x7f)
}

fn valid_userinfo(value: &str) -> bool {
    value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'.'
                    | b'_'
                    | b':'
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
                    | b'%'
                    | b'@'
            )
    })
}

fn valid_percent_escapes(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return false;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    true
}

fn valid_authority_host(host: &str) -> bool {
    if host.starts_with('[') {
        let Some(close) = host.rfind(']') else {
            return false;
        };
        if host[1..close].contains(['[', ']']) || !valid_optional_port(&host[close + 1..]) {
            return false;
        }
        let literal = &host[1..close];
        let (address, zone) = literal
            .split_once("%25")
            .map_or((literal, None), |(address, zone)| (address, Some(zone)));
        if zone.is_some_and(|zone| !valid_ipv6_zone(zone)) {
            return false;
        }
        return address.parse::<Ipv6Addr>().is_ok();
    }

    if host.contains('[') {
        return false;
    }
    let (hostname, port) = if let Some((hostname, port)) = host.rsplit_once(':') {
        (hostname, Some(port))
    } else {
        (host, None)
    };
    !hostname.is_empty()
        && !port.is_some_and(|port| !port.bytes().all(|byte| byte.is_ascii_digit()))
        && valid_unbracketed_host(hostname)
}

fn valid_optional_port(port: &str) -> bool {
    port.is_empty()
        || (port.starts_with(':') && port[1..].bytes().all(|byte| byte.is_ascii_digit()))
}

fn valid_unbracketed_host(host: &str) -> bool {
    let bytes = host.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == b'%' {
            let Some(escape) = bytes.get(cursor..cursor + 3) else {
                return false;
            };
            if !escape[1].is_ascii_hexdigit()
                || !escape[2].is_ascii_hexdigit()
                || (hex_value(escape[1]) < 8 && escape != b"%25")
            {
                return false;
            }
            cursor += 3;
            continue;
        }
        if byte.is_ascii() && !valid_host_ascii(byte) {
            return false;
        }
        cursor += 1;
    }
    true
}

fn valid_ipv6_zone(zone: &str) -> bool {
    if zone.is_empty() {
        return false;
    }
    let bytes = zone.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] == b'%' {
            let Some(escape) = bytes.get(cursor..cursor + 3) else {
                return false;
            };
            if !escape[1].is_ascii_hexdigit() || !escape[2].is_ascii_hexdigit() {
                return false;
            }
            let decoded = hex_value(escape[1]) * 16 + hex_value(escape[2]);
            if escape != b"%25" && decoded != b' ' && !valid_host_ascii(decoded) {
                return false;
            }
            cursor += 3;
            continue;
        }
        if bytes[cursor] < 0x80 && !valid_host_ascii(bytes[cursor]) {
            return false;
        }
        cursor += 1;
    }
    true
}

fn valid_host_ascii(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'_'
                | b'.'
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
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        )
}

fn hex_value(byte: u8) -> u8 {
    match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => 0,
    }
}

fn new_tab_link(attrs: &mut Vec<Attribute>) -> bool {
    let target = attrs.iter().position(|attr| attr.key == "target");
    let rel = attrs.iter().position(|attr| attr.key == "rel");
    if target.is_some_and(|index| !attrs[index].value.eq_ignore_ascii_case("_blank")) {
        return false;
    }

    let mut changed = false;
    if target.is_none() {
        attrs.push(Attribute {
            key: "target".to_owned(),
            value: "_blank".to_owned(),
        });
        changed = true;
    }
    let Some(rel) = rel else {
        attrs.push(Attribute {
            key: "rel".to_owned(),
            value: "noopener noreferrer".to_owned(),
        });
        return true;
    };

    let mut values = attrs[rel]
        .value
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    for required in ["noopener", "noreferrer"] {
        if !values
            .iter()
            .any(|value| value.eq_ignore_ascii_case(required))
        {
            values.push(required.to_owned());
            changed = true;
        }
    }
    if changed {
        attrs[rel].value = values.join(" ");
    }
    changed
}

fn serialize_tag(name: &str, attrs: &[Attribute], self_closing: bool) -> String {
    let mut tag = String::from("<");
    tag.push_str(name);
    for attr in attrs {
        tag.push(' ');
        tag.push_str(&attr.key);
        tag.push_str("=\"");
        tag.push_str(&escape_attribute_value(&attr.value));
        tag.push('"');
    }
    if self_closing {
        tag.push_str("/>");
    } else {
        tag.push('>');
    }
    tag
}

fn escape_attribute_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '\'' => escaped.push_str("&#39;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&#34;"),
            '\r' => escaped.push_str("&#13;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn decode_attribute_value(value: &str) -> String {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    let bytes = normalized.as_bytes();
    let mut output = String::with_capacity(normalized.len());
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] != b'&' {
            let character = normalized[cursor..].chars().next().unwrap_or('\u{fffd}');
            output.push(character);
            cursor += character.len_utf8();
            continue;
        }

        if let Some((end, decoded)) = decode_numeric_reference(&normalized, cursor) {
            output.push(decoded);
            cursor = end;
            continue;
        }
        if let Some((end, decoded)) = decode_named_reference(&normalized, cursor) {
            output.push_str(&decoded);
            cursor = end;
            continue;
        }
        output.push('&');
        cursor += 1;
    }
    output
}

fn decode_numeric_reference(value: &str, start: usize) -> Option<(usize, char)> {
    let bytes = value.as_bytes();
    let mut cursor = start + 1;
    if bytes.get(cursor) != Some(&b'#') {
        return None;
    }
    cursor += 1;
    let radix = if matches!(bytes.get(cursor), Some(b'x' | b'X')) {
        cursor += 1;
        16
    } else {
        10
    };
    let digits_start = cursor;
    while cursor < bytes.len()
        && if radix == 16 {
            bytes[cursor].is_ascii_hexdigit()
        } else {
            bytes[cursor].is_ascii_digit()
        }
    {
        cursor += 1;
    }
    if cursor == digits_start {
        return None;
    }
    let number = u32::from_str_radix(&value[digits_start..cursor], radix).unwrap_or(u32::MAX);
    let has_semicolon = bytes.get(cursor) == Some(&b';');
    if has_semicolon {
        cursor += 1;
    } else {
        let digits = cursor - digits_start;
        if digits < if radix == 10 { 2 } else { 1 } {
            return None;
        }
    }
    Some((cursor, numeric_character(number)))
}

fn numeric_character(number: u32) -> char {
    const WINDOWS_1252: [u32; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039,
        0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014,
        0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    let number = if (0x80..=0x9f).contains(&number) {
        WINDOWS_1252[(number - 0x80) as usize]
    } else {
        number
    };
    if number == 0 || number > 0x10ffff || (0xd800..=0xdfff).contains(&number) {
        '\u{fffd}'
    } else {
        char::from_u32(number).unwrap_or('\u{fffd}')
    }
}

fn decode_named_reference(value: &str, start: usize) -> Option<(usize, String)> {
    let bytes = value.as_bytes();
    let mut name_end = start + 1;
    while name_end < bytes.len() && bytes[name_end].is_ascii_alphanumeric() {
        name_end += 1;
    }
    if name_end == start + 1 {
        return None;
    }

    if bytes.get(name_end) == Some(&b';') {
        let name = &value[start + 1..name_end];
        let decoded = decode_entity_name(name)?;
        return Some((name_end + 1, decoded));
    }

    let mut prefix_end = name_end;
    while prefix_end > start + 1 {
        let candidate = &value[start + 1..prefix_end];
        if is_legacy_entity(candidate)
            && !bytes
                .get(prefix_end)
                .is_some_and(|next| next.is_ascii_alphanumeric() || *next == b'=')
        {
            if let Some(decoded) = decode_entity_name(candidate) {
                return Some((prefix_end, decoded));
            }
        }
        prefix_end -= 1;
    }
    None
}

fn is_legacy_entity(name: &str) -> bool {
    const LEGACY_NAMES: &str = "AElig AMP Aacute Acirc Agrave Aring Atilde Auml COPY Ccedil ETH Eacute Ecirc Egrave Euml GT Iacute Icirc Igrave Iuml LT Ntilde Oacute Ocirc Ograve Oslash Otilde Ouml QUOT REG THORN Uacute Ucirc Ugrave Uuml Yacute aacute acirc acute aelig agrave amp aring atilde auml brvbar ccedil cedil cent copy curren deg divide eacute ecirc egrave eth euml frac12 frac14 frac34 gt iacute icirc iexcl igrave iquest iuml laquo lt macr micro middot nbsp not ntilde oacute ocirc ograve ordf ordm oslash otilde ouml para plusmn pound quot raquo reg sect shy sup1 sup2 sup3 szlig thorn times uacute ucirc ugrave uml uuml yacute yen yuml";
    LEGACY_NAMES
        .split_ascii_whitespace()
        .any(|legacy| legacy == name)
}

fn decode_entity_name(name: &str) -> Option<String> {
    if matches!(name, "nGt" | "nLt") {
        return None;
    }
    let reference = format!("&{name};");
    let mut decoded = String::new();
    for event in Parser::new(&reference) {
        if let Event::Text(text) = event {
            decoded.push_str(&text);
        }
    }
    (decoded != reference).then_some(decoded)
}

#[cfg(test)]
mod tests {
    use super::external_links;

    const ICON: &str = "<svg class=\"external-link-icon\" viewBox=\"0 0 16 16\" aria-hidden=\"true\"><path d=\"M9 3h4v4M13 3 7 9M13 9v4H3V3h4\"/></svg>";

    fn marked_link(link: &str, new_tab: bool) -> String {
        let description = if new_tab {
            "external link, opens in a new tab"
        } else {
            "external link"
        };
        let link = link.replacen(">", " data-external-link-icon=\"\">", 1);
        link.replacen(
            "</a>",
            &format!("{ICON}<span class=\"visually-hidden\"> ({description})</span></a>"),
            1,
        )
    }

    #[test]
    fn returns_plain_text_without_markup_unchanged() {
        for input in ["", "plain text", "text &amp; more", "Unicode: café"] {
            assert_eq!(external_links(input).unwrap(), input);
        }
    }

    #[test]
    fn ports_go_external_link_cases() {
        let tests = [
            (
                "external",
                r#"<a href="https://example.com/?a=1&amp;b=2">link</a>"#,
                marked_link(
                    r#"<a href="https://example.com/?a=1&amp;b=2" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "http",
                r#"<a href="http://example.com">link</a>"#,
                marked_link(
                    r#"<a href="http://example.com" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "protocol relative",
                r#"<a href="//example.com/path">link</a>"#,
                marked_link(
                    r#"<a href="//example.com/path" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "subdomain",
                r#"<a href="https://archive.kahvipatel.com">link</a>"#,
                marked_link(
                    r#"<a href="https://archive.kahvipatel.com" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "lookalike host",
                r#"<a href="https://kahvipatel.com.example.org">link</a>"#,
                marked_link(
                    r#"<a href="https://kahvipatel.com.example.org" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "relative",
                r#"<a href="/writing/">link</a>"#,
                r#"<a href="/writing/">link</a>"#.to_owned(),

            ),
            (
                "fragment",
                r##"<a href="#section">link</a>"##,
                r##"<a href="#section">link</a>"##.to_owned(),

            ),
            (
                "canonical host",
                r#"<a href="https://kahvipatel.com/page">link</a>"#,
                marked_link(
                    r#"<a href="https://kahvipatel.com/page" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "www host",
                r#"<a href="//WWW.KAHVIPATEL.COM./page">link</a>"#,
                marked_link(
                    r#"<a href="//WWW.KAHVIPATEL.COM./page" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "mail",
                r#"<a href="mailto:hi@example.com">link</a>"#,
                r#"<a href="mailto:hi@example.com">link</a>"#.to_owned(),

            ),
            (
                "other scheme",
                r#"<a href="ftp://example.com/file">link</a>"#,
                r#"<a href="ftp://example.com/file">link</a>"#.to_owned(),

            ),
            (
                "invalid",
                r#"<a href="http://[bad">link</a>"#,
                r#"<a href="http://[bad">link</a>"#.to_owned(),

            ),
            (
                "no href",
                r#"<a id="section">link</a>"#,
                r#"<a id="section">link</a>"#.to_owned(),

            ),
            (
                "explicit target",
                r#"<a href="https://example.com" target="_self">link</a>"#,
                marked_link(
                    r#"<a href="https://example.com" target="_self">link</a>"#,
                    false,
                ),
            ),
            (
                "blank target",
                r#"<a href="https://example.com" target="_blank">link</a>"#,
                marked_link(
                    r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "existing rel",
                r#"<a href="https://example.com" rel="nofollow NOOPENER">link</a>"#,
                marked_link(
                    r#"<a href="https://example.com" rel="nofollow NOOPENER noreferrer" target="_blank">link</a>"#,
                    true,
                ),
            ),
            (
                "complete attributes",
                r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer">link</a>"#,
                marked_link(
                    r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer">link</a>"#,
                    true,
                ),
            ),
            (
                "inline content",
                r#"<a href="https://example.com"><strong>link</strong></a>"#,
                marked_link(
                    r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer"><strong>link</strong></a>"#,
                    true,
                ),
            ),
            (
                "duplicate href",
                r#"<a href="" href="https://example.com">link</a>"#,
                r#"<a href="" href="https://example.com">link</a>"#.to_owned(),

            ),
            (
                "unchanged html",
                r#"<DIV DATA-X="a&amp;b"><a href="/?a=1&amp;b=2">link</a><script>const x = '<a href="https://example.com">';</script></DIV>"#,
                r#"<DIV DATA-X="a&amp;b"><a href="/?a=1&amp;b=2">link</a><script>const x = '<a href="https://example.com">';</script></DIV>"#.to_owned(),

            ),
        ];

        for (name, input, expected) in tests {
            let actual = external_links(input).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(actual, expected, "case: {name}");
            assert_eq!(
                external_links(&actual).unwrap(),
                actual,
                "second pass: {name}"
            );
        }
    }

    #[test]
    fn decodes_html_entities_before_url_parsing_and_serializes_changed_tags() {
        let got =
            external_links(r#"<A HREF="https&colon;&sol;&sol;example.com/?x=1&notin;=2">x</A>"#)
                .unwrap();
        let want = marked_link(
            r#"<a href="https://example.com/?x=1∉=2" target="_blank" rel="noopener noreferrer">x</a>"#,
            true,
        )
        .replace("</a>", "</A>");
        assert_eq!(got, want);
    }

    #[test]
    fn preserves_raw_text_and_comments_and_drops_incomplete_tags() {
        let input = r#"<!-- <a href="https://hidden.example"> --><script>"<a href='https://hidden.example'>"</script><a href="http://[bad">bad</a>< <a href="/local">local</a>"#;
        assert_eq!(external_links(input).unwrap(), input);

        let incomplete = r#"<a href="unterminated <a href=https://hidden.example"#;
        assert_eq!(external_links(incomplete).unwrap(), "");
        assert_eq!(
            external_links(r#"<p>kept</p><a href="unterminated"#).unwrap(),
            "<p>kept</p>"
        );
        assert_eq!(
            external_links("<script>x</script").unwrap(),
            "<script>x</script"
        );
    }

    #[test]
    fn adds_only_missing_rel_tokens_and_respects_nonblank_target() {
        let input = r#"<a href="https://example.com" rel="author NOREFERRER">a</a><a href="https://example.org" target="_self" rel="author">b</a>"#;
        let expected = format!(
            "{}{}",
            marked_link(
                r#"<a href="https://example.com" rel="author NOREFERRER noopener" target="_blank">a</a>"#,
                true,
            ),
            marked_link(
                r#"<a href="https://example.org" target="_self" rel="author">b</a>"#,
                false,
            ),
        );
        assert_eq!(external_links(input).unwrap(), expected);
    }

    #[test]
    fn keeps_explicit_marker_and_self_closing_tag_behavior() {
        let input = r#"<a href="https://example.com" data-external-link-icon="custom">x</a><a href="https://example.org"/>"#;
        let expected = r#"<a href="https://example.com" data-external-link-icon="custom" target="_blank" rel="noopener noreferrer">x</a><a href="https://example.org" target="_blank" rel="noopener noreferrer"/>"#;
        assert_eq!(external_links(input).unwrap(), expected);
    }

    #[test]
    fn handles_tokenizer_self_closing_detection_for_unquoted_values() {
        let input = r#"<a href=https://example.org/>"#;
        let expected =
            r#"<a href="https://example.org/" target="_blank" rel="noopener noreferrer"/>"#;
        assert_eq!(external_links(input).unwrap(), expected);
    }

    #[test]
    fn accepts_html_comment_termination_forms() {
        let input = r#"<!-- note --!><a href="https://example.com">link</a>"#;
        let expected = format!(
            "<!-- note --!>{}",
            marked_link(
                r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer">link</a>"#,
                true,
            )
        );
        assert_eq!(external_links(input).unwrap(), expected);

        let input = r#"<!---><a href="https://example.com">link</a>"#;
        let expected = format!(
            "<!--->{}",
            marked_link(
                r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer">link</a>"#,
                true,
            )
        );
        assert_eq!(external_links(input).unwrap(), expected);
    }

    #[test]
    fn trims_url_whitespace_and_rejects_invalid_percent_escapes() {
        let input =
            r#"<a href=" https://example.com/path ">a</a><a href="https://example.com/%zz">b</a>"#;
        let expected = format!(
            "{}<a href=\"https://example.com/%zz\">b</a>",
            marked_link(
                r#"<a href=" https://example.com/path " target="_blank" rel="noopener noreferrer">a</a>"#,
                true,
            )
        );
        assert_eq!(external_links(input).unwrap(), expected);
    }

    #[test]
    fn matches_go_url_parse_for_path_characters_and_invalid_authorities() {
        let input = r#"<a href="https://example.com/a b">space</a><a href="https://example.com/a\b">backslash</a><a href="https://example.com/a&lt;b">less-than</a><a href="https://example.com:bad/">bad-port</a><a href="https://[bad]/">bad-ip</a><a href="https://example.com/%zz">bad-escape</a>"#;
        let expected = format!(
            "{}{}{}<a href=\"https://example.com:bad/\">bad-port</a><a href=\"https://[bad]/\">bad-ip</a><a href=\"https://example.com/%zz\">bad-escape</a>",
            marked_link(
                r#"<a href="https://example.com/a b" target="_blank" rel="noopener noreferrer">space</a>"#,
                true,
            ),
            marked_link(
                r#"<a href="https://example.com/a\b" target="_blank" rel="noopener noreferrer">backslash</a>"#,
                true,
            ),
            marked_link(
                r#"<a href="https://example.com/a&lt;b" target="_blank" rel="noopener noreferrer">less-than</a>"#,
                true,
            ),
        );
        assert_eq!(external_links(input).unwrap(), expected);
    }

    #[test]
    fn matches_go_entity_decoding_edges() {
        let input = r#"<a href="https://example.com/&#9">no-semicolon</a><a href="https://example.com/&#9;">semicolon</a><a href="https://example.com/&nGt;">unsupported-two-codepoint</a><a href="https://example.com/&notin;">supported-two-codepoint</a>"#;
        let expected = format!(
            "{}{}{}{}",
            marked_link(
                r#"<a href="https://example.com/&amp;#9" target="_blank" rel="noopener noreferrer">no-semicolon</a>"#,
                true,
            ),
            marked_link(
                &format!(
                    r#"<a href="https://example.com/{}" target="_blank" rel="noopener noreferrer">semicolon</a>"#,
                    '\t'
                ),
                true,
            ),
            marked_link(
                r#"<a href="https://example.com/&amp;nGt;" target="_blank" rel="noopener noreferrer">unsupported-two-codepoint</a>"#,
                true,
            ),
            marked_link(
                r#"<a href="https://example.com/∉" target="_blank" rel="noopener noreferrer">supported-two-codepoint</a>"#,
                true,
            ),
        );
        assert_eq!(external_links(input).unwrap(), expected);
    }

    #[test]
    fn malformed_end_tag_candidates_do_not_close_anchors() {
        let input = r#"<a href="https://example.com">text</</a>"#;
        let expected = r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer" data-external-link-icon="">text</</a>"#;
        assert_eq!(external_links(input).unwrap(), expected);
    }
}
