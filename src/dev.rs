mod env;
mod fingerprint;
pub mod http;
mod mime;

pub use env::load_dev_env;
pub use fingerprint::fingerprint;

use std::collections::HashMap;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const WATCH_INTERVAL: Duration = Duration::from_millis(400);

type Files = HashMap<String, Vec<u8>>;

struct Snapshot {
    files: Arc<Files>,
    version: u64,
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
        let files = crate::build::build(&root)?;
        let stamp = fingerprint(&root)?;
        Ok(Self {
            root,
            stamp,
            snapshot: Arc::new(RwLock::new(Snapshot {
                files: Arc::new(files),
                version: 1,
            })),
        })
    }

    /// Check metadata and rebuild only after a change.
    /// A failed build leaves the previous site and version intact.
    pub fn refresh(&mut self) -> Result<Refresh, String> {
        let next = fingerprint(&self.root)?;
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

    /// Handle a request against the most recent successful build.
    pub fn handle(&self, request: &http::Request) -> http::Response {
        handle_snapshot(&self.snapshot, request)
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
            let mut next_tick = Instant::now() + WATCH_INTERVAL;
            while !watch_stop.load(Ordering::Relaxed) {
                thread::sleep(next_tick.saturating_duration_since(Instant::now()));
                if watch_stop.load(Ordering::Relaxed) {
                    break;
                }
                let now = Instant::now();
                while next_tick <= now {
                    next_tick += WATCH_INTERVAL;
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

fn handle_snapshot(snapshot: &RwLock<Snapshot>, request: &http::Request) -> http::Response {
    let (files, version) = {
        let snapshot = snapshot.read().unwrap_or_else(|error| error.into_inner());
        (Arc::clone(&snapshot.files), snapshot.version)
    };
    http::handle(&files, version, request)
}

fn serve_request(request: tiny_http::Request, snapshot: &RwLock<Snapshot>) {
    let method = request.method().as_str().to_owned();
    let input = http::Request {
        method: method.clone(),
        target: request.url().to_owned(),
        headers: request
            .headers()
            .iter()
            .map(|header| {
                (
                    header.field.as_str().to_string(),
                    header.value.as_str().to_owned(),
                )
            })
            .collect(),
    };
    let version = if request.http_version().1 == 0 {
        "HTTP/1.0"
    } else {
        "HTTP/1.1"
    };
    let mut response = handle_snapshot(snapshot, &input);
    let closes = version == "HTTP/1.0"
        || input.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("Connection") && value.to_ascii_lowercase().contains("close")
        });
    if !response
        .headers
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("Content-Length"))
        && !matches!(response.status, 100..=199 | 204 | 304)
        && (method != "HEAD" || response.status == 400)
        && (response.status != 400 || !closes)
    {
        response
            .headers
            .push(("Content-Length".to_owned(), response.body.len().to_string()));
    }
    if response.status != 400 {
        response.headers.push((
            "Date".to_owned(),
            httpdate::fmt_http_date(SystemTime::now()),
        ));
    }
    let reason = match response.status {
        200 => "OK",
        206 => "Partial Content",
        301 => "Moved Permanently",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        400 => "Bad Request",
        404 => "Not Found",
        412 => "Precondition Failed",
        416 => "Requested Range Not Satisfiable",
        _ => "Unknown Status",
    };
    let mut writer = request.into_writer();
    let _ = write!(writer, "{version} {} {reason}\r\n", response.status);
    for (name, value) in response.headers {
        let _ = write!(writer, "{name}: {value}\r\n");
    }
    let _ = writer.write_all(b"\r\n");
    if method != "HEAD" || response.status == 400 {
        let _ = writer.write_all(&response.body);
    }
    let _ = writer.flush();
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
            std::io::ErrorKind::AddrInUse => "bind: address already in use".to_owned(),
            std::io::ErrorKind::AddrNotAvailable => {
                "bind: cannot assign requested address".to_owned()
            }
            std::io::ErrorKind::PermissionDenied => "bind: permission denied".to_owned(),
            _ => error.to_string(),
        };
        format!("listen tcp {addr}: {message}")
    })?;
    site.serve_listener(listener, Arc::new(AtomicBool::new(false)))
}
