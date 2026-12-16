use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Load optional `.env.local` values without replacing existing environment values.
pub fn load_dev_env(root: &Path) -> Result<(), String> {
    let path = root.join(".env.local");
    let source = match fs::read(&path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            let reason = match error.kind() {
                std::io::ErrorKind::NotFound => "no such file or directory".to_owned(),
                std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
                _ => error.to_string(),
            };
            return Err(format!("open {}: {reason}", path.display()));
        }
    };
    #[cfg(unix)]
    let (values, marker) = parse_env_bytes(&source)?;
    #[cfg(not(unix))]
    let values = {
        let source = std::str::from_utf8(&source)
            .map_err(|_| format!("{}: invalid UTF-8", path.display()))?;
        parse_env(source)?
    };

    for (key, value) in values {
        if std::env::var_os(&key).is_some() || !valid_env_pair(&key, &value) {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let value = match marker {
                Some(marker) => decode_env_value(&value, marker),
                None => value.into_bytes(),
            };
            std::env::set_var(key, std::ffi::OsString::from_vec(value));
        }
        #[cfg(not(unix))]
        std::env::set_var(key, value);
    }
    Ok(())
}

#[cfg(unix)]
fn parse_env_bytes(source: &[u8]) -> Result<(HashMap<String, String>, Option<char>), String> {
    match std::str::from_utf8(source) {
        Ok(source) => Ok((parse_env(source)?, None)),
        Err(_) => {
            let marker = '\u{e000}';
            let encoded = encode_env_source(source, marker);
            Ok((parse_env(&encoded)?, Some(marker)))
        }
    }
}

#[cfg(unix)]
fn encode_env_source(source: &[u8], marker: char) -> String {
    let mut encoded = String::with_capacity(source.len());
    let mut remaining = source;

    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(valid) => {
                push_escaped_text(&mut encoded, valid, marker);
                break;
            }
            Err(error) => {
                let valid_end = error.valid_up_to();
                let valid =
                    std::str::from_utf8(&remaining[..valid_end]).expect("valid UTF-8 prefix");
                push_escaped_text(&mut encoded, valid, marker);

                let invalid_len = error.error_len().unwrap_or(remaining.len() - valid_end);
                for byte in &remaining[valid_end..valid_end + invalid_len] {
                    encoded.push(marker);
                    encoded.push(char::from_digit((byte >> 4) as u32, 16).unwrap());
                    encoded.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap());
                }
                remaining = &remaining[valid_end + invalid_len..];
            }
        }
    }

    encoded
}

#[cfg(unix)]
fn push_escaped_text(encoded: &mut String, source: &str, marker: char) {
    for character in source.chars() {
        encoded.push(character);
        if character == marker {
            encoded.push(marker);
        }
    }
}

#[cfg(unix)]
fn decode_env_value(value: &str, marker: char) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(value.len());
    let mut marker_buffer = [0; 4];
    let marker_bytes = marker.encode_utf8(&mut marker_buffer).as_bytes();
    let mut characters = value.chars();

    while let Some(character) = characters.next() {
        if character != marker {
            let mut buffer = [0; 4];
            decoded.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            continue;
        }

        let next = characters.next().expect("escaped marker sequence");
        if next == marker {
            decoded.extend_from_slice(marker_bytes);
            continue;
        }

        let low = characters.next().expect("encoded byte sequence");
        let high = next.to_digit(16).expect("encoded byte high nibble") as u8;
        let low = low.to_digit(16).expect("encoded byte low nibble") as u8;
        decoded.push((high << 4) | low);
    }

    decoded
}

fn valid_env_pair(key: &str, value: &str) -> bool {
    !key.is_empty() && !key.contains(['=', '\0']) && !value.contains('\0')
}

fn parse_env(source: &str) -> Result<HashMap<String, String>, String> {
    let normalized = source.replace("\r\n", "\n");
    let mut values = HashMap::new();
    let mut remaining = normalized.as_str();

    while let Some(statement) = statement_start(remaining) {
        let (key, value_source) = locate_key_name(statement)?;
        let (value, rest) = extract_value(value_source, &values)?;
        values.insert(key, value);
        remaining = rest;
    }

    Ok(values)
}

fn statement_start(mut source: &str) -> Option<&str> {
    source = trim_start_unicode_space(source);
    if source.is_empty() {
        return None;
    }
    if !source.starts_with('#') {
        return Some(source);
    }

    let newline = source.find('\n')?;
    statement_start(&source[newline + 1..])
}

fn locate_key_name(mut source: &str) -> Result<(String, &str), String> {
    source = trim_start_space(source);
    if let Some(after_export) = source.strip_prefix("export") {
        if after_export.chars().next().is_some_and(is_space) {
            source = trim_start_space(after_export);
        }
    }

    let mut key_end = 0;
    let mut value_start = 0;
    for (index, byte) in source.bytes().enumerate() {
        let character = char::from(byte);
        if is_space(character) {
            continue;
        }
        match byte {
            b'=' | b':' => {
                key_end = index;
                value_start = index + 1;
                break;
            }
            b'_' => {}
            _ if character.is_alphabetic() || character.is_numeric() || character == '.' => {}
            _ => {
                return Err(format!(
                    "unexpected character {} in variable name near {}",
                    crate::config::go_quote(&character.to_string()),
                    crate::config::go_quote(source)
                ));
            }
        }
    }

    let key = source[..key_end]
        .trim_end_matches(is_unicode_space)
        .to_owned();
    let value_source = trim_start_space(&source[value_start..]);
    Ok((key, value_source))
}

fn extract_value<'a>(
    source: &'a str,
    values: &HashMap<String, String>,
) -> Result<(String, &'a str), String> {
    let Some(quote) = source.as_bytes().first().copied() else {
        return Ok((String::new(), ""));
    };

    if quote != b'\'' && quote != b'"' {
        let line_end = source
            .char_indices()
            .find_map(|(index, character)| matches!(character, '\n' | '\r').then_some(index))
            .unwrap_or(source.len());
        let line = &source[..line_end];
        let mut value_end = line.len();
        let characters: Vec<(usize, char)> = line.char_indices().collect();
        for index in (0..characters.len()).rev() {
            let (byte_index, character) = characters[index];
            if character == '#' && index > 0 && is_space(characters[index - 1].1) {
                value_end = byte_index;
                break;
            }
        }
        let value = line[..value_end].trim_matches(is_space);
        return Ok((expand_variables(value, values), &source[line_end..]));
    }

    for index in 1..source.len() {
        if source.as_bytes()[index] != quote || source.as_bytes()[index - 1] == b'\\' {
            continue;
        }
        let value = source[..index].trim_matches(char::from(quote));
        let value = if quote == b'"' {
            expand_variables(&expand_escapes(value), values)
        } else {
            value.to_owned()
        };
        return Ok((value, &source[index + 1..]));
    }

    let line_end = source.find('\n').unwrap_or(source.len());
    Err(format!("unterminated quoted value {}", &source[..line_end]))
}

fn expand_escapes(source: &str) -> String {
    let characters: Vec<char> = source.chars().collect();
    let mut escaped = String::with_capacity(source.len());
    let mut index = 0;
    while index < characters.len() {
        if characters[index] == '\\'
            && index + 1 < characters.len()
            && characters[index + 1] != '\n'
        {
            match characters[index + 1] {
                'n' => escaped.push('\n'),
                'r' => escaped.push('\r'),
                next => {
                    escaped.push('\\');
                    escaped.push(next);
                }
            }
            index += 2;
        } else {
            escaped.push(characters[index]);
            index += 1;
        }
    }

    let characters: Vec<char> = escaped.chars().collect();
    let mut unescaped = String::with_capacity(escaped.len());
    let mut index = 0;
    while index < characters.len() {
        if characters[index] == '\\' && index + 1 < characters.len() && characters[index + 1] != '$'
        {
            unescaped.push(characters[index + 1]);
            index += 2;
        } else {
            unescaped.push(characters[index]);
            index += 1;
        }
    }
    unescaped
}

fn expand_variables(source: &str, values: &HashMap<String, String>) -> String {
    let bytes = source.as_bytes();
    let mut expanded = String::with_capacity(source.len());
    let mut copied_until = 0;
    let mut index = 0;

    while index < bytes.len() {
        let match_start = if bytes[index] == b'$'
            || (bytes[index] == b'\\' && bytes.get(index + 1) == Some(&b'$'))
        {
            index
        } else {
            index += 1;
            continue;
        };
        let dollar = if bytes[match_start] == b'\\' {
            match_start + 1
        } else {
            match_start
        };
        let mut end = dollar + 1;
        if bytes.get(end) == Some(&b'(') {
            end += 1;
        }
        if bytes.get(end) == Some(&b'{') {
            end += 1;
        }
        let name_start = end;
        while bytes
            .get(end)
            .is_some_and(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || *byte == b'_')
        {
            end += 1;
        }
        let has_name = end > name_start;
        if bytes.get(end) == Some(&b'}') {
            end += 1;
        }

        expanded.push_str(&source[copied_until..match_start]);
        if bytes[match_start] == b'\\' {
            expanded.push_str(&source[match_start + 1..end]);
        } else if has_name {
            let name = &source[name_start..if bytes.get(end.wrapping_sub(1)) == Some(&b'}') {
                end - 1
            } else {
                end
            }];
            expanded.push_str(values.get(name).map(String::as_str).unwrap_or_default());
        } else {
            expanded.push_str(&source[match_start..end]);
        }
        copied_until = end;
        index = end;
    }
    expanded.push_str(&source[copied_until..]);
    expanded
}

fn trim_start_space(source: &str) -> &str {
    source.trim_start_matches(is_space)
}

fn trim_start_unicode_space(source: &str) -> &str {
    source.trim_start_matches(is_unicode_space)
}

fn is_space(character: char) -> bool {
    matches!(
        character,
        '\t' | '\u{000b}' | '\u{000c}' | '\r' | ' ' | '\u{0085}' | '\u{00a0}'
    )
}

fn is_unicode_space(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{0085}' | '\u{00a0}')
}

#[cfg(test)]
mod tests {
    use super::{load_dev_env, parse_env};
    use std::collections::HashMap;

    #[test]
    fn parses_godotenv_syntax_and_comments() {
        let parsed = parse_env(
            "# comment\r\nexport FIRST = one\r\nSECOND: two # trailing\r\nTHIRD=three#literal\n",
        )
        .unwrap();

        assert_eq!(parsed.get("FIRST").map(String::as_str), Some("one"));
        assert_eq!(parsed.get("SECOND").map(String::as_str), Some("two"));
        assert_eq!(
            parsed.get("THIRD").map(String::as_str),
            Some("three#literal")
        );
    }

    #[test]
    fn expands_only_prior_values_with_godotenv_rules() {
        let parsed = parse_env(
            "BASE=first\nEXPANDED=$BASE/${BASE}/$FROM_SHELL\nDOUBLE=\"$BASE\\nline\"\nSINGLE='$BASE'\nESCAPED=\"\\$BASE\"\n",
        )
        .unwrap();

        assert_eq!(
            parsed.get("EXPANDED").map(String::as_str),
            Some("first/first/")
        );
        assert_eq!(
            parsed.get("DOUBLE").map(String::as_str),
            Some("first\nline")
        );
        assert_eq!(parsed.get("SINGLE").map(String::as_str), Some("$BASE"));
        assert_eq!(parsed.get("ESCAPED").map(String::as_str), Some("$BASE"));
    }

    #[test]
    fn duplicate_keys_update_later_expansions() {
        let parsed = parse_env("VALUE=old\nBEFORE=$VALUE\nVALUE=new\nAFTER=$VALUE").unwrap();

        assert_eq!(parsed.get("BEFORE").map(String::as_str), Some("old"));
        assert_eq!(parsed.get("AFTER").map(String::as_str), Some("new"));
        assert_eq!(parsed.get("VALUE").map(String::as_str), Some("new"));
    }

    #[test]
    fn reports_godotenv_parse_errors() {
        assert_eq!(
            parse_env("BROKEN$KEY=value").unwrap_err(),
            "unexpected character \"$\" in variable name near \"BROKEN$KEY=value\""
        );
        assert_eq!(
            parse_env("VALUE=\"unfinished").unwrap_err(),
            "unterminated quoted value \"unfinished"
        );
    }

    #[test]
    fn empty_input_produces_an_empty_map() {
        assert_eq!(parse_env("").unwrap(), HashMap::new());
    }

    #[cfg(unix)]
    #[test]
    fn loads_non_utf8_values_as_unix_environment_bytes() {
        use std::os::unix::ffi::OsStrExt;
        use std::sync::atomic::{AtomicUsize, Ordering};

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let key = format!(
            "BLOG_DEV_ENV_NON_UTF8_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(format!("{key}_root"));
        std::fs::create_dir_all(&root).unwrap();
        let value = b"before\xff\xee\x80\x80after";
        let mut contents = key.as_bytes().to_vec();
        contents.push(b'=');
        contents.extend_from_slice(value);
        contents.push(b'\n');
        std::fs::write(root.join(".env.local"), contents).unwrap();

        let original = std::env::var_os(&key);
        std::env::remove_var(&key);
        let result = load_dev_env(&root);
        let loaded = std::env::var_os(&key);
        match original {
            Some(value) => std::env::set_var(&key, value),
            None => std::env::remove_var(&key),
        }
        std::fs::remove_dir_all(root).unwrap();
        result.unwrap();
        assert_eq!(loaded.unwrap().as_os_str().as_bytes(), value);
    }
}
