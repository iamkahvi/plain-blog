use std::collections::HashMap;
use std::sync::OnceLock;

struct Types {
    exact: HashMap<String, String>,
    lower: HashMap<String, String>,
}

impl Types {
    fn insert(&mut self, extension: &str, mime: &str) {
        if !mime.contains('/') {
            return;
        }
        let mime = if mime.starts_with("text/") && !mime.to_ascii_lowercase().contains("charset=") {
            format!("{mime}; charset=utf-8")
        } else {
            mime.to_owned()
        };
        self.exact.insert(extension.to_owned(), mime.clone());
        self.lower.insert(extension.to_lowercase(), mime);
    }
}

/// Use the Go MIME defaults and the host's MIME database in Go's lookup order.
pub(super) fn mime_type(extension: &str) -> Option<&'static str> {
    static TYPES: OnceLock<Types> = OnceLock::new();
    let types = TYPES.get_or_init(load_types);
    types
        .exact
        .get(extension)
        .or_else(|| types.lower.get(&extension.to_lowercase()))
        .map(String::as_str)
}

fn load_types() -> Types {
    let mut types = Types {
        exact: HashMap::new(),
        lower: HashMap::new(),
    };
    for (extension, mime) in [
        (".ai", "application/postscript"),
        (".apk", "application/vnd.android.package-archive"),
        (".apng", "image/apng"),
        (".avif", "image/avif"),
        (".bin", "application/octet-stream"),
        (".bmp", "image/bmp"),
        (".com", "application/octet-stream"),
        (".css", "text/css"),
        (".csv", "text/csv"),
        (".doc", "application/msword"),
        (
            ".docx",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        (".ehtml", "text/html"),
        (".eml", "message/rfc822"),
        (".eps", "application/postscript"),
        (".exe", "application/octet-stream"),
        (".flac", "audio/flac"),
        (".gif", "image/gif"),
        (".gz", "application/gzip"),
        (".htm", "text/html"),
        (".html", "text/html"),
        (".ico", "image/vnd.microsoft.icon"),
        (".ics", "text/calendar"),
        (".jfif", "image/jpeg"),
        (".jpeg", "image/jpeg"),
        (".jpg", "image/jpeg"),
        (".js", "text/javascript"),
        (".json", "application/json"),
        (".m4a", "audio/mp4"),
        (".mjs", "text/javascript"),
        (".mp3", "audio/mpeg"),
        (".mp4", "video/mp4"),
        (".oga", "audio/ogg"),
        (".ogg", "audio/ogg"),
        (".ogv", "video/ogg"),
        (".opus", "audio/ogg"),
        (".pdf", "application/pdf"),
        (".pjp", "image/jpeg"),
        (".pjpeg", "image/jpeg"),
        (".png", "image/png"),
        (".ppt", "application/vnd.ms-powerpoint"),
        (
            ".pptx",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ),
        (".ps", "application/postscript"),
        (".rdf", "application/rdf+xml"),
        (".rtf", "application/rtf"),
        (".shtml", "text/html"),
        (".svg", "image/svg+xml"),
        (".text", "text/plain"),
        (".tif", "image/tiff"),
        (".tiff", "image/tiff"),
        (".txt", "text/plain"),
        (".vtt", "text/vtt"),
        (".wasm", "application/wasm"),
        (".wav", "audio/wav"),
        (".weba", "audio/webm"),
        (".webm", "video/webm"),
        (".webp", "image/webp"),
        (".xbl", "text/xml"),
        (".xbm", "image/x-xbitmap"),
        (".xht", "application/xhtml+xml"),
        (".xhtml", "application/xhtml+xml"),
        (".xls", "application/vnd.ms-excel"),
        (
            ".xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        (".xml", "text/xml"),
        (".xsl", "text/xml"),
        (".zip", "application/zip"),
    ] {
        types.insert(extension, mime);
    }
    #[cfg(unix)]
    load_unix_types(&mut types);
    types
}

#[cfg(unix)]
fn load_unix_types(types: &mut Types) {
    for path in ["/usr/local/share/mime/globs2", "/usr/share/mime/globs2"] {
        if let Ok(contents) = std::fs::read_to_string(path) {
            for line in contents.lines() {
                let fields: Vec<_> = line.split(':').collect();
                if fields.len() < 3 || fields[0].is_empty() || fields[0].starts_with('#') {
                    continue;
                }
                if let Some(extension) = fields[2].strip_prefix('*') {
                    if extension.starts_with('.')
                        && extension.len() >= 2
                        && !extension.contains(['?', '*', '['])
                        && !types.exact.contains_key(extension)
                    {
                        types.insert(extension, fields[1]);
                    }
                }
            }
            return;
        }
    }
    for path in [
        "/etc/mime.types",
        "/etc/apache2/mime.types",
        "/etc/apache/mime.types",
        "/etc/httpd/conf/mime.types",
    ] {
        if let Ok(contents) = std::fs::read_to_string(path) {
            for line in contents.lines() {
                let mut fields = line.split_whitespace();
                let Some(mime) = fields.next().filter(|field| !field.starts_with('#')) else {
                    continue;
                };
                for extension in fields.take_while(|extension| !extension.starts_with('#')) {
                    types.insert(&format!(".{extension}"), mime);
                }
            }
        }
    }
}
