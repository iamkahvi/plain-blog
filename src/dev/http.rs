use super::mime::mime_type;
use std::collections::HashMap;
use std::sync::OnceLock;

static NEW_MUX: OnceLock<bool> = OnceLock::new();

/// Capture the ServeMux compatibility mode before `.env.local` is loaded.
pub fn initialize() {
    NEW_MUX.get_or_init(|| go_debug("httpmuxgo121").is_some_and(|value| value != "1"));
}

/// An HTTP request for the in-memory development server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
}

/// An HTTP response from the in-memory development server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

const RELOAD_PATH: &str = "/__reload";
const RELOAD_SCRIPT_PREFIX: &str = "<script>setInterval(async()=>{try{if(await(await fetch('/__reload',{cache:'no-store'})).text()!==\"";
const RELOAD_SCRIPT_SUFFIX: &str = "\")location.reload()}catch(e){}},500)</script>";

/// Handle one request without access to the file system.
///
/// The route handler follows Go's 1.21 ServeMux and `http.ServeContent` defaults.
pub fn handle(files: &HashMap<String, Vec<u8>>, version: u64, request: &Request) -> Response {
    let (raw_path, raw_query) = split_target(&request.target);
    let Some(path) = percent_decode_bytes(raw_path) else {
        return bad_request();
    };
    initialize();
    if request.method != "CONNECT" {
        if *NEW_MUX.get().expect("initialized ServeMux mode") {
            let escaped = escaped_path(&path, raw_path);
            let mut clean = clean_path(&escaped);
            if escaped.ends_with('/') && clean != "/" {
                clean.push('/');
            }
            if clean != escaped {
                return redirect(
                    request,
                    format!("{clean}{}", query_suffix(raw_query)),
                    307,
                    false,
                );
            }
        } else {
            // Go 1.21 ServeMux cleans the decoded path before dispatch.
            let mut clean = clean_path_bytes(&path);
            if path.ends_with(b"/") && clean != b"/" {
                clean.push(b'/');
            }
            if clean != path {
                return redirect(
                    request,
                    format!("{}{}", escape_path(&clean), query_suffix(raw_query)),
                    301,
                    false,
                );
            }
        }
    }

    let mut headers = vec![("Cache-Control".to_owned(), "no-store".to_owned())];
    if path == RELOAD_PATH.as_bytes() {
        let body = version.to_string().into_bytes();
        headers.push((
            "Content-Type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        ));
        headers.push(("Content-Length".to_owned(), body.len().to_string()));
        return Response {
            status: 200,
            headers,
            body: if request.method == "HEAD" {
                Vec::new()
            } else {
                body
            },
        };
    }

    // The Go handler uses path.Clean on URL.Path, not the escaped mux path.
    let mut url_bytes = clean_path_bytes(&path);
    if path.ends_with(b"/") && url_bytes.as_slice() != b"/" {
        url_bytes.push(b'/');
    }
    let Ok(mut url) = String::from_utf8(url_bytes) else {
        return error_response(404, "404 page not found", headers, request);
    };

    let mut data = files.get(&url).cloned();
    if data.is_none() && url.ends_with("/index.html") {
        let directory = url.trim_end_matches("index.html").to_owned();
        if let Some(index_data) = files.get(&directory) {
            url = directory;
            data = Some(index_data.clone());
        }
    }

    if data.is_none() && !url.ends_with('/') && files.contains_key(&format!("{url}/")) {
        return redirect(
            request,
            format!("{}/{}", url, query_suffix(raw_query)),
            301,
            true,
        );
    }

    let Some(mut data) = data else {
        return error_response(404, "404 page not found", headers, request);
    };

    if url.ends_with('/') || url.ends_with(".html") {
        headers.push((
            "Content-Type".to_owned(),
            "text/html; charset=utf-8".to_owned(),
        ));
        let script = format!("{RELOAD_SCRIPT_PREFIX}{version}{RELOAD_SCRIPT_SUFFIX}");
        data = replace_first(&data, b"</body>", format!("{script}</body>").as_bytes());
    } else if url.ends_with(".m4a") {
        headers.push(("Content-Type".to_owned(), "audio/mp4".to_owned()));
    } else if let Some(ctype) = mime_type(path_extension(&url)) {
        headers.push(("Content-Type".to_owned(), ctype.to_owned()));
    }

    serve_content(data, path_base(&url), request, headers)
}

fn split_target(target: &str) -> (&str, &str) {
    let target = target.split_once('#').map_or(target, |(before, _)| before);
    let target = if let Some((_, authority_and_path)) = target.split_once("://") {
        let path_start = authority_and_path
            .find(['/', '?'])
            .unwrap_or(authority_and_path.len());
        &authority_and_path[path_start..]
    } else {
        target
    };
    match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    }
}

fn query_suffix(query: &str) -> String {
    if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    }
}

fn percent_decode_bytes(path: &str) -> Option<Vec<u8>> {
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let high = hex_value(bytes[i + 1])?;
            let low = hex_value(bytes[i + 2])?;
            decoded.push((high << 4) | low);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    Some(decoded)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn escaped_path(decoded: &[u8], raw: &str) -> String {
    let valid = raw.bytes().all(|byte| byte == b'%' || is_path_byte(byte));
    if valid && percent_decode_bytes(raw).as_deref() == Some(decoded) {
        raw.to_owned()
    } else {
        escape_path(decoded)
    }
}

fn escape_path(path: &[u8]) -> String {
    let mut escaped = String::with_capacity(path.len());
    for byte in path.iter().copied() {
        if is_path_byte(byte) {
            escaped.push(byte as char);
        } else {
            push_percent(&mut escaped, byte, true);
        }
    }
    escaped
}

fn is_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b'/'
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
        )
}

fn push_percent(output: &mut String, byte: u8, uppercase: bool) {
    const UPPER: &[u8; 16] = b"0123456789ABCDEF";
    const LOWER: &[u8; 16] = b"0123456789abcdef";
    let digits = if uppercase { UPPER } else { LOWER };
    output.push('%');
    output.push(digits[(byte >> 4) as usize] as char);
    output.push(digits[(byte & 0x0f) as usize] as char);
}

fn clean_path_bytes(path: &[u8]) -> Vec<u8> {
    let absolute = path.starts_with(b"/");
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in path.split(|byte| *byte == b'/') {
        match part {
            b"" | b"." => {}
            b".." => {
                if parts.last().is_some_and(|last| *last != b"..") {
                    parts.pop();
                } else if !absolute {
                    parts.push(part);
                }
            }
            _ => parts.push(part),
        }
    }
    let mut cleaned = Vec::with_capacity(path.len());
    if absolute {
        cleaned.push(b'/');
    }
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            cleaned.push(b'/');
        }
        cleaned.extend_from_slice(part);
    }
    if cleaned.is_empty() {
        if absolute {
            vec![b'/']
        } else {
            b".".to_vec()
        }
    } else {
        cleaned
    }
}

fn clean_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if absolute {
        if joined.is_empty() {
            "/".to_owned()
        } else {
            format!("/{joined}")
        }
    } else if joined.is_empty() {
        ".".to_owned()
    } else {
        joined
    }
}

fn path_extension(path: &str) -> &str {
    let base = path.rsplit('/').next().unwrap_or(path);
    base.rfind('.').map_or("", |dot| &base[dot..])
}

fn path_base(path: &str) -> &str {
    if path.is_empty() {
        return ".";
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

fn replace_first(input: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return input.to_vec();
    }
    let Some(index) = input
        .windows(needle.len())
        .position(|window| window == needle)
    else {
        return input.to_vec();
    };
    let mut result = Vec::with_capacity(input.len() + replacement.len());
    result.extend_from_slice(&input[..index]);
    result.extend_from_slice(replacement);
    result.extend_from_slice(&input[index + needle.len()..]);
    result
}

fn header<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn response_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn serve_content(
    data: Vec<u8>,
    name: &str,
    request: &Request,
    mut headers: Vec<(String, String)>,
) -> Response {
    // ServeContent uses a zero modtime and does not add an ETag in dev.go.
    if if_match_fails(request) {
        return Response {
            status: 412,
            headers,
            body: Vec::new(),
        };
    }
    if let Some(if_none_match) = header(request, "If-None-Match") {
        if if_none_match_matches_absent_etag(if_none_match) {
            let status = if request.method == "GET" || request.method == "HEAD" {
                headers.retain(|(key, _)| {
                    !key.eq_ignore_ascii_case("Content-Type")
                        && !key.eq_ignore_ascii_case("Content-Length")
                        && !key.eq_ignore_ascii_case("Content-Encoding")
                });
                304
            } else {
                412
            };
            return Response {
                status,
                headers,
                body: Vec::new(),
            };
        }
    }

    let mut content_type = response_header(&headers, "Content-Type").map(str::to_owned);
    if content_type.is_none() {
        content_type = mime_type(path_extension(name)).map(str::to_owned);
    }
    if content_type.is_none() {
        content_type = Some(detect_content_type(&data).to_owned());
    }
    if response_header(&headers, "Content-Type").is_none() {
        headers.push((
            "Content-Type".to_owned(),
            content_type.clone().unwrap_or_default(),
        ));
    }

    let range_value = header(request, "Range").filter(|value| !value.is_empty());
    let range_value = if range_value.is_some() && if_range_fails(request) {
        None
    } else {
        range_value
    };
    let ranges = match range_value
        .map(|value| parse_ranges(value, data.len()))
        .transpose()
    {
        Ok(Some(ranges)) => ranges,
        Ok(None) => Vec::new(),
        Err(RangeError::NoOverlap) if data.is_empty() => Vec::new(),
        Err(RangeError::NoOverlap) => {
            headers.push((
                "Content-Range".to_owned(),
                format!("bytes */{}", data.len()),
            ));
            return serve_error("invalid range: failed to overlap", 416, headers, request);
        }
        Err(RangeError::Invalid) => return serve_error("invalid range", 416, headers, request),
    };

    let ranges = if ranges.len() > 1
        && ranges
            .iter()
            .fold(0usize, |sum, range| sum.saturating_add(range.length))
            > data.len()
    {
        Vec::new()
    } else {
        ranges
    };

    headers.push(("Accept-Ranges".to_owned(), "bytes".to_owned()));
    let (status, body, length) = match ranges.as_slice() {
        [] => (200, data.clone(), data.len()),
        [range] => {
            headers.push((
                "Content-Range".to_owned(),
                format!(
                    "bytes {}-{}/{size}",
                    range.start,
                    range_end(*range),
                    size = data.len()
                ),
            ));
            let end = range.start + range.length;
            (206, data[range.start..end].to_vec(), range.length)
        }
        many => {
            let mut random = [0u8; 30];
            getrandom::fill(&mut random).expect("generate multipart boundary");
            let boundary: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
            let (body, length) = multipart_ranges(
                &data,
                many,
                content_type.as_deref().unwrap_or(""),
                &boundary,
            );
            headers.retain(|(key, _)| !key.eq_ignore_ascii_case("Content-Type"));
            headers.push((
                "Content-Type".to_owned(),
                format!("multipart/byteranges; boundary={boundary}"),
            ));
            (206, body, length)
        }
    };

    if response_header(&headers, "Content-Encoding")
        .unwrap_or("")
        .is_empty()
        || !ranges.is_empty()
    {
        headers.push(("Content-Length".to_owned(), length.to_string()));
    }
    Response {
        status,
        headers,
        body: if request.method == "HEAD" {
            Vec::new()
        } else {
            body
        },
    }
}

fn if_match_fails(request: &Request) -> bool {
    let Some(value) = header(request, "If-Match") else {
        return false;
    };
    if value.is_empty() {
        return false;
    }
    // No ETag is set by this handler. The wildcard still matches an existing file.
    let mut rest = value;
    loop {
        rest = rest.trim_matches(is_header_space);
        if rest.is_empty() {
            return true;
        }
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma;
            continue;
        }
        if rest.starts_with('*') {
            return false;
        }
        let candidate = rest.strip_prefix("W/").unwrap_or(rest);
        let Some(end) = valid_etag_end(candidate) else {
            return true;
        };
        // The response has no ETag, so no parsed entity tag can match.
        rest = &candidate[end..];
    }
}

fn if_none_match_matches_absent_etag(value: &str) -> bool {
    let mut rest = value;
    loop {
        rest = rest.trim_matches(is_header_space);
        if rest.is_empty() {
            return false;
        }
        if let Some(after) = rest.strip_prefix(',') {
            rest = after;
            continue;
        }
        if rest.starts_with('*') {
            return true;
        }
        let candidate = rest.strip_prefix("W/").unwrap_or(rest);
        if let Some(end) = valid_etag_end(candidate) {
            rest = &candidate[end..];
            continue;
        }
        return false;
    }
}

fn valid_etag_end(value: &str) -> Option<usize> {
    let bytes = value.as_bytes();
    if bytes.first() != Some(&b'"') {
        return None;
    }
    for (index, byte) in bytes.iter().enumerate().skip(1) {
        match *byte {
            0x21 | 0x23..=0x7e | 0x80..=0xff => {}
            b'"' => return Some(index + 1),
            _ => return None,
        }
    }
    None
}

fn is_header_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n')
}

fn if_range_fails(request: &Request) -> bool {
    if request.method != "GET" && request.method != "HEAD" {
        return false;
    }
    // A non-empty validator cannot match: dev.go supplies neither an ETag nor a modtime.
    header(request, "If-Range").is_some_and(|value| !value.is_empty())
}

#[derive(Clone, Copy, Debug)]
struct ByteRange {
    start: usize,
    length: usize,
}

#[derive(Clone, Copy, Debug)]
enum RangeError {
    Invalid,
    NoOverlap,
}

fn parse_ranges(value: &str, size: usize) -> Result<Vec<ByteRange>, RangeError> {
    let Some(value) = value.strip_prefix("bytes=") else {
        return Err(RangeError::Invalid);
    };
    // The go.mod language version selects the Go 1.21 compatibility default.
    let max_ranges = match go_debug("httpservecontentmaxranges") {
        None => 1,
        Some(value) => match value.parse::<i64>() {
            Ok(0) => usize::MAX,
            Ok(value) if value > 0 => usize::try_from(value).unwrap_or(usize::MAX),
            _ => 200,
        },
    };
    if value.matches(',').count() + 1 > max_ranges {
        return Ok(Vec::new());
    }
    let mut ranges = Vec::new();
    let mut no_overlap = false;
    for item in value.split(',') {
        let item = item.trim_matches(is_header_space);
        if item.is_empty() {
            continue;
        }
        let Some((start_text, end_text)) = item.split_once('-') else {
            return Err(RangeError::Invalid);
        };
        let start_text = start_text.trim_matches(is_header_space);
        let end_text = end_text.trim_matches(is_header_space);
        if start_text.is_empty() {
            if end_text.is_empty() || end_text.starts_with('-') {
                return Err(RangeError::Invalid);
            }
            let suffix = parse_nonnegative(end_text).ok_or(RangeError::Invalid)?;
            let suffix = suffix.min(size);
            ranges.push(ByteRange {
                start: size - suffix,
                length: suffix,
            });
            continue;
        }
        let start = parse_nonnegative(start_text).ok_or(RangeError::Invalid)?;
        if start >= size {
            no_overlap = true;
            continue;
        }
        let length = if end_text.is_empty() {
            size - start
        } else {
            let end = parse_nonnegative(end_text).ok_or(RangeError::Invalid)?;
            if start > end {
                return Err(RangeError::Invalid);
            }
            end.min(size - 1) - start + 1
        };
        ranges.push(ByteRange { start, length });
    }
    if no_overlap && ranges.is_empty() {
        Err(RangeError::NoOverlap)
    } else {
        Ok(ranges)
    }
}

fn parse_nonnegative(value: &str) -> Option<usize> {
    let value = value.strip_prefix('+').unwrap_or(value);
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let parsed = value.parse::<i64>().ok()?;
    usize::try_from(parsed).ok()
}

fn range_end(range: ByteRange) -> i64 {
    if range.length == 0 {
        range.start as i64 - 1
    } else {
        (range.start + range.length - 1) as i64
    }
}

fn multipart_ranges(
    data: &[u8],
    ranges: &[ByteRange],
    content_type: &str,
    boundary: &str,
) -> (Vec<u8>, usize) {
    let mut body = Vec::new();
    for range in ranges {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Range: bytes {}-{}/{}\r\nContent-Type: {content_type}\r\n\r\n", range.start, range_end(*range), data.len()).as_bytes());
        body.extend_from_slice(&data[range.start..range.start + range.length]);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let length = body.len();
    (body, length)
}

fn detect_content_type(data: &[u8]) -> &'static str {
    let bytes = &data[..data.len().min(512)];
    let first_non_ws = bytes
        .iter()
        .position(|byte| !is_sniff_whitespace(*byte))
        .unwrap_or(bytes.len());
    let after_ws = &bytes[first_non_ws..];
    if looks_like_html(after_ws) {
        return "text/html; charset=utf-8";
    }
    if after_ws.starts_with(b"<?xml") {
        return "text/xml; charset=utf-8";
    }
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    if bytes.starts_with(b"%!PS-Adobe-") {
        return "application/postscript";
    }
    if bytes.len() >= 4 && bytes[0..2] == [0xfe, 0xff] {
        return "text/plain; charset=utf-16be";
    }
    if bytes.len() >= 4 && bytes[0..2] == [0xff, 0xfe] {
        return "text/plain; charset=utf-16le";
    }
    if bytes.starts_with(b"\xef\xbb\xbf") {
        return "text/plain; charset=utf-8";
    }
    if bytes.starts_with(b"\0\0\x01\0") || bytes.starts_with(b"\0\0\x02\0") {
        return "image/x-icon";
    }
    if bytes.starts_with(b"BM") {
        return "image/bmp";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.len() >= 14 && bytes.starts_with(b"RIFF") && &bytes[8..14] == b"WEBPVP" {
        return "image/webp";
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && bytes.starts_with(b"FORM") && &bytes[8..12] == b"AIFF" {
        return "audio/aiff";
    }
    if bytes.starts_with(b"ID3") {
        return "audio/mpeg";
    }
    if bytes.starts_with(b"OggS\0") {
        return "application/ogg";
    }
    if bytes.starts_with(b"MThd\0\0\0\x06") {
        return "audio/midi";
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"AVI " {
        return "video/avi";
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WAVE" {
        return "audio/wave";
    }
    if is_mp4(bytes) {
        return "video/mp4";
    }
    if bytes.starts_with(b"\x1aE\xdf\xa3") {
        return "video/webm";
    }
    if bytes.len() >= 36 && bytes[34..36] == *b"LP" && bytes[..34].iter().all(|byte| *byte == 0) {
        return "application/vnd.ms-fontobject";
    }
    if bytes.starts_with(b"\0\x01\0\0") {
        return "font/ttf";
    }
    if bytes.starts_with(b"OTTO") {
        return "font/otf";
    }
    if bytes.starts_with(b"ttcf") {
        return "font/collection";
    }
    if bytes.starts_with(b"wOFF") {
        return "font/woff";
    }
    if bytes.starts_with(b"wOF2") {
        return "font/woff2";
    }
    if bytes.starts_with(b"\x1f\x8b\x08") {
        return "application/x-gzip";
    }
    if bytes.starts_with(b"PK\x03\x04") {
        return "application/zip";
    }
    if bytes.starts_with(b"Rar!\x1a\x07\0") || bytes.starts_with(b"Rar!\x1a\x07\x01\0") {
        return "application/x-rar-compressed";
    }
    if bytes.starts_with(b"\0asm") {
        return "application/wasm";
    }
    if is_text(after_ws) {
        return "text/plain; charset=utf-8";
    }
    "application/octet-stream"
}

fn is_sniff_whitespace(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

fn looks_like_html(bytes: &[u8]) -> bool {
    const SIGNATURES: &[&[u8]] = &[
        b"<!DOCTYPE HTML",
        b"<HTML",
        b"<HEAD",
        b"<SCRIPT",
        b"<IFRAME",
        b"<H1",
        b"<DIV",
        b"<FONT",
        b"<TABLE",
        b"<A",
        b"<STYLE",
        b"<TITLE",
        b"<B",
        b"<BODY",
        b"<BR",
        b"<P",
        b"<!--",
    ];
    SIGNATURES.iter().any(|signature| {
        bytes.len() > signature.len()
            && signature.iter().zip(bytes).all(|(expected, actual)| {
                if expected.is_ascii_uppercase() {
                    expected == &(actual & !0x20)
                } else {
                    expected == actual
                }
            })
            && matches!(bytes[signature.len()], b' ' | b'>')
    })
}

fn is_text(bytes: &[u8]) -> bool {
    !bytes
        .iter()
        .any(|byte| matches!(*byte, 0x00..=0x08 | 0x0b | 0x0e..=0x1a | 0x1c..=0x1f))
}

fn is_mp4(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size < 12 || box_size > bytes.len() || !box_size.is_multiple_of(4) {
        return false;
    }
    (8..box_size)
        .step_by(4)
        .any(|index| index != 12 && &bytes[index..index + 3] == b"mp4")
}

fn redirect(request: &Request, destination: String, status: u16, cache: bool) -> Response {
    let mut headers = Vec::new();
    if cache {
        headers.push(("Cache-Control".to_owned(), "no-store".to_owned()));
    }
    let location = redirect_location(&destination);
    headers.push(("Location".to_owned(), hex_escape_non_ascii(&location)));
    if request.method == "GET" || request.method == "HEAD" {
        headers.push((
            "Content-Type".to_owned(),
            "text/html; charset=utf-8".to_owned(),
        ));
    }
    let body = if request.method == "GET" {
        format!(
            "<a href=\"{}\">{}</a>.\n\n",
            html_escape(&location),
            status_text(status)
        )
        .into_bytes()
    } else {
        Vec::new()
    };
    Response {
        status,
        headers,
        body,
    }
}

fn redirect_location(destination: &str) -> String {
    // http.Redirect only normalizes a relative URL when url.Parse accepts it.
    if destination.bytes().enumerate().any(|(index, byte)| {
        byte == b'%'
            && (index + 2 >= destination.len()
                || hex_value(destination.as_bytes()[index + 1]).is_none()
                || hex_value(destination.as_bytes()[index + 2]).is_none())
    }) {
        return destination.to_owned();
    }
    let (path, suffix) = match destination.find('?') {
        Some(index) => (&destination[..index], &destination[index..]),
        None => (destination, ""),
    };
    if path.starts_with("//") || path.contains("://") {
        return destination.to_owned();
    }
    let trailing_slash = path.ends_with('/');
    let mut cleaned = clean_path(path);
    if trailing_slash && !cleaned.ends_with('/') {
        cleaned.push('/');
    }
    format!("{cleaned}{suffix}")
}

fn hex_escape_non_ascii(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte >= 0x80 {
            push_percent(&mut result, byte, false);
        } else {
            result.push(byte as char);
        }
    }
    result
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
        .replace('\'', "&#39;")
}

fn status_text(status: u16) -> &'static str {
    match status {
        301 => "Moved Permanently",
        307 => "Temporary Redirect",
        _ => "",
    }
}

fn error_response(
    status: u16,
    message: &str,
    headers: Vec<(String, String)>,
    request: &Request,
) -> Response {
    error_response_with_cache(status, message, headers, request)
}

fn serve_error(
    message: &str,
    status: u16,
    mut headers: Vec<(String, String)>,
    request: &Request,
) -> Response {
    // The Go 1.21 module default preserves cache headers on ServeContent errors.
    let keep_headers = go_debug("httpservecontentkeepheaders").is_none_or(|value| value == "1");
    headers.retain(|(key, _)| {
        !key.eq_ignore_ascii_case("Content-Type")
            && (keep_headers
                || !(key.eq_ignore_ascii_case("Cache-Control")
                    || key.eq_ignore_ascii_case("Content-Encoding")
                    || key.eq_ignore_ascii_case("Etag")
                    || key.eq_ignore_ascii_case("Last-Modified")))
    });
    error_response_with_cache(status, message, headers, request)
}

fn error_response_with_cache(
    status: u16,
    message: &str,
    mut headers: Vec<(String, String)>,
    request: &Request,
) -> Response {
    headers.retain(|(key, _)| {
        !key.eq_ignore_ascii_case("Content-Length")
            && !key.eq_ignore_ascii_case("Content-Type")
            && !key.eq_ignore_ascii_case("X-Content-Type-Options")
    });
    headers.push((
        "Content-Type".to_owned(),
        "text/plain; charset=utf-8".to_owned(),
    ));
    headers.push(("X-Content-Type-Options".to_owned(), "nosniff".to_owned()));
    let body = format!("{message}\n").into_bytes();
    headers.push(("Content-Length".to_owned(), body.len().to_string()));
    let body = if request.method == "HEAD" {
        Vec::new()
    } else {
        body
    };
    Response {
        status,
        headers,
        body,
    }
}

fn bad_request() -> Response {
    Response {
        status: 400,
        headers: vec![
            (
                "Content-Type".to_owned(),
                "text/plain; charset=utf-8".to_owned(),
            ),
            ("Connection".to_owned(), "close".to_owned()),
        ],
        body: b"400 Bad Request".to_vec(),
    }
}

fn go_debug(name: &str) -> Option<String> {
    std::env::var("GODEBUG")
        .ok()?
        .split(',')
        .rev()
        .find_map(|setting| {
            let (key, value) = setting.split_once('=')?;
            (key == name).then(|| value.to_owned())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str, target: &str) -> Request {
        Request {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: Vec::new(),
        }
    }

    fn with_header(mut request: Request, name: &str, value: &str) -> Request {
        request.headers.push((name.to_owned(), value.to_owned()));
        request
    }

    fn files(entries: &[(&str, &[u8])]) -> HashMap<String, Vec<u8>> {
        entries
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_vec()))
            .collect()
    }

    fn header_value<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
        response_header(&response.headers, name)
    }

    #[test]
    fn reload_route_is_exact_cache_disabled_and_head_safe() {
        let empty = HashMap::new();
        let response = handle(&empty, 42, &request("GET", "/__reload?ignored=1"));
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"42");
        assert_eq!(header_value(&response, "Cache-Control"), Some("no-store"));
        let head = handle(&empty, 42, &request("HEAD", "/__reload"));
        assert!(head.body.is_empty());
        assert_eq!(head.status, 200);
        let nested = handle(&empty, 42, &request("GET", "/__reload/"));
        assert_eq!(nested.status, 404);
    }

    #[test]
    fn serve_mux_redirect_precedes_handler_and_has_distinct_cache_headers() {
        let response = handle(&HashMap::new(), 1, &request("GET", "/a//b?x=%2F"));
        assert_eq!(response.status, 301);
        assert_eq!(header_value(&response, "Location"), Some("/a/b?x=%2F"));
        assert_eq!(header_value(&response, "Cache-Control"), None);
        assert_eq!(
            response.body,
            b"<a href=\"/a/b?x=%2F\">Moved Permanently</a>.\n\n"
        );

        let post = handle(&HashMap::new(), 1, &request("POST", "/a/../b"));
        assert_eq!(post.status, 301);
        assert!(post.body.is_empty());
        assert_eq!(header_value(&post, "Content-Type"), None);
    }

    #[test]
    fn ported_go_directory_redirect_cases() {
        let site = files(&[("/pronounce/", b"page")]);
        for (target, location) in [
            ("/pronounce", "/pronounce/"),
            (
                "/pronounce?font=geist&x=a%2Fb",
                "/pronounce/?font=geist&x=a%2Fb",
            ),
        ] {
            let response = handle(&site, 1, &request("GET", target));
            assert_eq!(response.status, 301);
            assert_eq!(header_value(&response, "Location"), Some(location));
        }
    }

    #[test]
    fn handler_directory_redirect_keeps_query_and_no_store() {
        let site = files(&[("/guide/", b"guide")]);
        let response = handle(&site, 1, &request("GET", "/guide?draft=1&x=%2F"));
        assert_eq!(response.status, 301);
        assert_eq!(
            header_value(&response, "Location"),
            Some("/guide/?draft=1&x=%2F")
        );
        assert_eq!(header_value(&response, "Cache-Control"), Some("no-store"));
        assert_eq!(
            response.body,
            b"<a href=\"/guide/?draft=1&amp;x=%2F\">Moved Permanently</a>.\n\n"
        );
    }

    #[test]
    fn index_alias_and_exact_file_priority_are_preserved() {
        let site = files(&[
            ("/x/", b"<body>directory</body>"),
            ("/x/index.html", b"<body>index</body>"),
        ]);
        let exact = handle(&site, 7, &request("GET", "/x/index.html"));
        assert!(String::from_utf8(exact.body)
            .unwrap()
            .contains("index<script>"));
        let alias = handle(&site, 7, &request("GET", "/x/"));
        assert!(String::from_utf8(alias.body.clone())
            .unwrap()
            .contains("directory<script>"));
        assert_eq!(
            header_value(&alias, "Content-Type"),
            Some("text/html; charset=utf-8")
        );
    }

    #[test]
    fn html_injection_is_first_exact_close_tag_only() {
        let site = files(&[("/page.html", b"a</body>b</body>")]);
        let response = handle(&site, 3, &request("GET", "/page.html"));
        let body = String::from_utf8(response.body).unwrap();
        assert_eq!(body.matches("<script>").count(), 1);
        assert!(body.ends_with("</body>b</body>"));
        assert!(body.contains("!==\"3\")"));
    }

    #[test]
    fn mime_override_sniffing_and_head_content_length_work() {
        let site = files(&[
            ("/sound.m4a", b"not really audio"),
            ("/unknown.data", b"<html><body>sniffed</body></html>"),
            ("/plain.data", b"hello"),
        ]);
        assert_eq!(
            header_value(
                &handle(&site, 1, &request("GET", "/sound.m4a")),
                "Content-Type"
            ),
            Some("audio/mp4")
        );
        assert_eq!(
            header_value(
                &handle(&site, 1, &request("GET", "/unknown.data")),
                "Content-Type"
            ),
            Some("text/html; charset=utf-8")
        );
        let head = handle(&site, 1, &request("HEAD", "/plain.data"));
        assert_eq!(head.status, 200);
        assert!(head.body.is_empty());
        assert_eq!(header_value(&head, "Content-Length"), Some("5"));
        assert_eq!(header_value(&head, "Accept-Ranges"), Some("bytes"));
    }

    #[test]
    fn conditional_headers_follow_zero_modtime_and_absent_etag_rules() {
        let site = files(&[("/data.bin", b"abcdef")]);
        let not_modified = handle(
            &site,
            1,
            &with_header(request("GET", "/data.bin"), "If-None-Match", "*"),
        );
        assert_eq!(not_modified.status, 304);
        assert!(not_modified.body.is_empty());
        assert_eq!(header_value(&not_modified, "Content-Type"), None);
        assert_eq!(
            header_value(&not_modified, "Cache-Control"),
            Some("no-store")
        );

        let failed = handle(
            &site,
            1,
            &with_header(request("GET", "/data.bin"), "If-Match", "\"tag\""),
        );
        assert_eq!(failed.status, 412);
        assert_eq!(header_value(&failed, "Cache-Control"), Some("no-store"));

        let if_range = with_header(request("GET", "/data.bin"), "Range", "bytes=1-2");
        let if_range = with_header(if_range, "If-Range", "\"tag\"");
        let full = handle(&site, 1, &if_range);
        assert_eq!(full.status, 200);
        assert_eq!(full.body, b"abcdef");

        let post_condition = with_header(request("POST", "/data.bin"), "If-None-Match", "*");
        assert_eq!(handle(&site, 1, &post_condition).status, 412);
    }

    #[test]
    fn byte_ranges_support_single_multiple_and_failures() {
        let site = files(&[("/data.bin", b"abcdef")]);
        let partial = handle(
            &site,
            1,
            &with_header(request("GET", "/data.bin"), "Range", "bytes=1-3"),
        );
        assert_eq!(partial.status, 206);
        assert_eq!(partial.body, b"bcd");
        assert_eq!(header_value(&partial, "Content-Range"), Some("bytes 1-3/6"));
        assert_eq!(header_value(&partial, "Content-Length"), Some("3"));

        let multi = handle(
            &site,
            1,
            &with_header(request("GET", "/data.bin"), "Range", "bytes=0-0,4-5"),
        );
        assert_eq!(multi.status, 200);
        assert_eq!(multi.body, b"abcdef");

        let bad = handle(
            &site,
            1,
            &with_header(request("GET", "/data.bin"), "Range", "items=0-1"),
        );
        assert_eq!(bad.status, 416);
        assert_eq!(bad.body, b"invalid range\n");
        assert_eq!(header_value(&bad, "Cache-Control"), Some("no-store"));
        assert_eq!(
            header_value(&bad, "X-Content-Type-Options"),
            Some("nosniff")
        );

        let beyond = handle(
            &site,
            1,
            &with_header(request("GET", "/data.bin"), "Range", "bytes=99-"),
        );
        assert_eq!(beyond.status, 416);
        assert_eq!(header_value(&beyond, "Content-Range"), Some("bytes */6"));
    }

    #[test]
    fn malformed_percent_escape_returns_bad_request() {
        let response = handle(&HashMap::new(), 1, &request("GET", "/%zz"));
        assert_eq!(response.status, 400);
        assert_eq!(response.body, b"400 Bad Request");
        assert_eq!(header_value(&response, "Connection"), Some("close"));
        assert_eq!(header_value(&response, "Cache-Control"), None);
    }

    #[test]
    fn not_found_is_handler_response_and_traversal_stays_rooted() {
        let site = files(&[("/secret", b"private")]);
        let missing = handle(&site, 1, &request("GET", "/missing"));
        assert_eq!(missing.status, 404);
        assert_eq!(missing.body, b"404 page not found\n");
        assert_eq!(header_value(&missing, "Cache-Control"), Some("no-store"));

        let traversal = handle(&site, 1, &request("GET", "/../../secret"));
        assert_eq!(traversal.status, 301);
        assert_eq!(header_value(&traversal, "Location"), Some("/secret"));
        let encoded = handle(&site, 1, &request("GET", "/%2e%2e/%2e%2e/secret"));
        assert_eq!(encoded.status, 301);
        assert_eq!(header_value(&encoded, "Location"), Some("/secret"));

        let connect = handle(&site, 1, &request("CONNECT", "/../../secret"));
        assert_eq!(connect.status, 200);
        assert_eq!(connect.body, b"private");
    }
}
