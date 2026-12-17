use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response};
use walkdir::WalkDir;

const WATCH_INTERVAL: Duration = Duration::from_millis(400);
const PATH_CHARS: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');
const RELOAD_SCRIPT_PREFIX: &str = "<script>setInterval(async()=>{try{if(await(await fetch('/__reload',{cache:'no-store'})).text()!==\"";
const RELOAD_SCRIPT_SUFFIX: &str = "\")location.reload()}catch(e){}},500)</script>";

type Files = HashMap<String, Vec<u8>>;

struct Snapshot {
    files: Arc<Files>,
    version: u64,
}

/// Load `.env.local` if present, without replacing shell variables.
pub fn load_dev_env(root: &Path) -> Result<(), String> {
    let path = root.join(".env.local");
    let load = || -> Result<(), dotenvy::Error> {
        let values = dotenvy::from_path_iter(&path)?.collect::<Result<Vec<_>, _>>()?;
        if values.iter().any(|(_, value)| value.contains('\0')) {
            return Err(dotenvy::Error::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "NUL in environment value",
            )));
        }
        // dotenvy checks var(), which treats non-UTF-8 shell values as absent.
        if values
            .iter()
            .any(|(key, _)| std::env::var_os(key).is_some() && std::env::var(key).is_err())
        {
            for (key, value) in values {
                if std::env::var_os(&key).is_none() {
                    std::env::set_var(key, value);
                }
            }
            Ok(())
        } else {
            dotenvy::from_path(&path)
        }
    };
    match load() {
        Ok(()) => Ok(()),
        Err(dotenvy::Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Hash the metadata of all inputs used by the site builder.
pub fn fingerprint(root: &Path) -> Result<String, String> {
    let paths = [
        (crate::content::content_dir(root), false, true),
        (root.join("public"), true, false),
        (root.join("site.yaml"), false, true),
        (root.join("templates/layout.html"), false, true),
    ];
    let mut hash = Sha256::new();
    for (path, optional, follow_links) in paths {
        if optional {
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("{}: {error}", path.display())),
                Ok(_) => {}
            }
        }
        for entry in WalkDir::new(&path)
            .follow_links(follow_links)
            .sort_by_file_name()
        {
            let entry = entry.map_err(|error| error.to_string())?;
            let name = entry.path().as_os_str().as_encoded_bytes();
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name);
            let link = fs::symlink_metadata(entry.path()).map_err(|error| error.to_string())?;
            hash_metadata(&mut hash, &link)?;
            if follow_links && link.file_type().is_symlink() {
                let target = entry.metadata().map_err(|error| error.to_string())?;
                hash_metadata(&mut hash, &target)?;
            }
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn hash_metadata(hash: &mut Sha256, metadata: &fs::Metadata) -> Result<(), String> {
    hash.update(metadata.len().to_le_bytes());
    hash.update(format!(
        "{:?}",
        metadata.modified().map_err(|error| error.to_string())?
    ));
    hash.update(format!("{:?}", metadata.file_type()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hash.update(metadata.mode().to_le_bytes());
    }
    #[cfg(not(unix))]
    hash.update([u8::from(metadata.permissions().readonly())]);
    Ok(())
}

/// An in-memory site and its last observed filesystem fingerprint.
pub struct DevSite {
    root: PathBuf,
    stamp: String,
    snapshot: Arc<RwLock<Snapshot>>,
}

/// The result of one metadata check.
#[derive(Debug, Eq, PartialEq)]
pub enum Refresh {
    Unchanged,
    Rebuilt,
}

impl DevSite {
    /// Build the initial site and fingerprint its inputs.
    pub fn new(root: impl AsRef<Path>) -> Result<Self, String> {
        let root = root.as_ref().to_path_buf();
        let stamp = fingerprint(&root);
        let files = crate::build::build(&root)?;
        let stamp = stamp?;
        Ok(Self {
            root,
            stamp,
            snapshot: Arc::new(RwLock::new(Snapshot {
                files: Arc::new(files),
                version: 1,
            })),
        })
    }

    /// Rebuild after a change, and retain the last valid snapshot on failure.
    pub fn refresh(&mut self) -> Result<Refresh, String> {
        let next = fingerprint(&self.root).map_err(|error| format!("build failed: {error}"))?;
        if next == self.stamp {
            return Ok(Refresh::Unchanged);
        }
        self.stamp = next;
        let files =
            crate::build::build(&self.root).map_err(|error| format!("build failed: {error}"))?;
        let mut snapshot = self
            .snapshot
            .write()
            .unwrap_or_else(|error| error.into_inner());
        snapshot.files = Arc::new(files);
        snapshot.version += 1;
        Ok(Refresh::Rebuilt)
    }

    /// Serve a pre-bound listener until `stop` becomes true.
    pub fn serve_listener(
        self,
        listener: TcpListener,
        stop: Arc<AtomicBool>,
    ) -> Result<(), String> {
        let server =
            tiny_http::Server::from_listener(listener, None).map_err(|error| error.to_string())?;
        let snapshot = Arc::clone(&self.snapshot);
        let watch_stop = Arc::clone(&stop);
        let watcher = thread::spawn(move || {
            let mut site = self;
            while !watch_stop.load(Ordering::Relaxed) {
                thread::sleep(WATCH_INTERVAL);
                if watch_stop.load(Ordering::Relaxed) {
                    break;
                }
                match site.refresh() {
                    Ok(Refresh::Rebuilt) => log("site rebuilt"),
                    Ok(Refresh::Unchanged) => {}
                    Err(error) => log(&error),
                }
            }
        });
        let result = loop {
            if stop.load(Ordering::Relaxed) {
                break Ok(());
            }
            match server.recv_timeout(Duration::from_millis(100)) {
                Ok(Some(request)) => {
                    let snapshot = Arc::clone(&snapshot);
                    thread::spawn(move || serve_request(request, &snapshot));
                }
                Ok(None) => {}
                Err(error) => break Err(error.to_string()),
            }
        };
        stop.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        result
    }
}

fn serve_request(request: Request, snapshot: &RwLock<Snapshot>) {
    let (files, version) = {
        let snapshot = snapshot.read().unwrap_or_else(|error| error.into_inner());
        (Arc::clone(&snapshot.files), snapshot.version)
    };
    let mut response = route(&files, version, request.method(), request.url());
    response.add_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    let _ = request.respond(response);
}

fn route(
    files: &Files,
    version: u64,
    method: &Method,
    target: &str,
) -> Response<io::Cursor<Vec<u8>>> {
    if !matches!(method, Method::Get | Method::Head) {
        return response(
            405,
            b"Method not allowed\n".to_vec(),
            "text/plain; charset=utf-8",
        )
        .with_header(Header::from_bytes("Allow", "GET, HEAD").unwrap());
    }
    let (raw_path, query) = target
        .find('?')
        .map_or((target, ""), |index| target.split_at(index));
    let bytes = raw_path.as_bytes();
    if bytes.iter().enumerate().any(|(index, byte)| {
        *byte == b'%'
            && (index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit())
    }) {
        return not_found();
    }
    let Ok(path) = percent_decode_str(raw_path).decode_utf8() else {
        return not_found();
    };
    if !path.starts_with('/')
        || path.contains(['\\', '\0'])
        || path
            .split('/')
            .skip(1)
            .any(|part| part == "." || part == "..")
        || path.contains("//")
    {
        return not_found();
    }
    if path == "/__reload" {
        return response(
            200,
            version.to_string().into_bytes(),
            "text/plain; charset=utf-8",
        );
    }
    if let Some(directory) = path.strip_suffix("index.html") {
        if directory.ends_with('/') && files.contains_key(directory) {
            let location = utf8_percent_encode(directory, PATH_CHARS);
            return redirect(&format!("{location}{query}"));
        }
    }
    if !path.ends_with('/') && files.contains_key(&format!("{path}/")) {
        return redirect(&format!("{raw_path}/{query}"));
    }
    let Some(data) = files.get(path.as_ref()) else {
        return not_found();
    };
    let guessed = mime_guess::from_path(path.as_ref()).first_or_octet_stream();
    let html = path.ends_with('/') || guessed.essence_str() == "text/html";
    let mut data = data.clone();
    if html {
        if let Some(index) = data.windows(7).position(|window| window == b"</body>") {
            let script = format!("{RELOAD_SCRIPT_PREFIX}{version}{RELOAD_SCRIPT_SUFFIX}");
            data.splice(index..index, script.bytes());
        }
    }
    let mime = if html {
        "text/html; charset=utf-8".to_owned()
    } else if path.to_ascii_lowercase().ends_with(".m4a") {
        "audio/mp4".to_owned()
    } else {
        guessed.to_string()
    };
    response(200, data, &mime)
}

fn response(status: u16, body: Vec<u8>, content_type: &str) -> Response<io::Cursor<Vec<u8>>> {
    Response::from_data(body)
        .with_status_code(status)
        .with_header(Header::from_bytes("Content-Type", content_type).unwrap())
}

fn not_found() -> Response<io::Cursor<Vec<u8>>> {
    response(
        404,
        b"404 page not found\n".to_vec(),
        "text/plain; charset=utf-8",
    )
}

fn redirect(location: &str) -> Response<io::Cursor<Vec<u8>>> {
    match Header::from_bytes("Location", location) {
        Ok(header) => Response::from_data(Vec::new())
            .with_status_code(301)
            .with_header(header),
        Err(_) => not_found(),
    }
}

fn log(message: &str) {
    eprintln!(
        "{} {message}",
        chrono::Local::now().format("%Y/%m/%d %H:%M:%S")
    );
}

/// Build the site and serve it at the supplied address.
pub fn serve(root: impl AsRef<Path>, addr: &str) -> Result<(), String> {
    let site = DevSite::new(root)?;
    log(&format!("serving http://{addr}"));
    let listener = TcpListener::bind(addr).map_err(|error| {
        let message = match error.kind() {
            io::ErrorKind::AddrInUse => "bind: address already in use".to_owned(),
            io::ErrorKind::AddrNotAvailable => "bind: cannot assign requested address".to_owned(),
            io::ErrorKind::PermissionDenied => "bind: permission denied".to_owned(),
            _ => error.to_string(),
        };
        format!("listen tcp {addr}: {message}")
    })?;
    site.serve_listener(listener, Arc::new(AtomicBool::new(false)))
}
