use blog::dev::{self, DevSite, Refresh};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "blog-dev-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let root = Self(path);
        root.put("site.yaml", "domain: example.test\n");
        root.put(
            "templates/layout.html",
            "<html><body>{{ article.body | safe }}</body></html>",
        );
        root.put("public/style.css", "body {}\n");
        root.put("public/assets/sound.m4a", "sound");
        root.put("public/page.html", "first</body>second</body>");
        root.put("public/UPPER.HTM", "<body>upper</body>");
        root.put("public/space name.txt", "spaced");
        for (name, route) in [
            ("home", "/"),
            ("writing", "/writing/"),
            ("book-shelf", "/book-shelf/"),
            ("projects", "/projects/"),
        ] {
            root.put(
                &format!("content/{name}/{name}.md"),
                &format!("---\ntitle: {name}\npermalink: {route}\n---\nOriginal.\n"),
            );
        }
        root
    }

    fn put(&self, name: &str, contents: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn available_content_env() -> bool {
    std::env::var_os("BLOG_CONTENT_DIR").is_none_or(|value| value.is_empty())
}

struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Server {
    fn start(root: &Path) -> Self {
        let site = DevSite::new(root).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let signal = Arc::clone(&stop);
        let thread = thread::spawn(move || site.serve_listener(listener, signal));
        Self {
            addr,
            stop,
            thread: Some(thread),
        }
    }

    fn request(&self, method: &str, path: &str) -> WireResponse {
        let mut stream = TcpStream::connect(self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut data = Vec::new();
        stream.read_to_end(&mut data).unwrap();
        let response = String::from_utf8(data).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        WireResponse {
            headers: headers.to_owned(),
            body: body.to_owned(),
        }
    }

    fn wait_version(&self, version: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let response = self.request("GET", "/__reload");
            if response.body == version {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "version {version} not reached: {}",
                response.body
            );
            thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap().unwrap();
        }
    }
}

struct WireResponse {
    headers: String,
    body: String,
}

impl WireResponse {
    fn status(&self) -> u16 {
        self.headers
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }
}

#[test]
fn cli_uses_default_port_and_reports_bind_errors() {
    if !available_content_env() {
        return;
    }
    let Ok(_occupied) = TcpListener::bind("127.0.0.1:8080") else {
        return;
    };
    let fixture = Fixture::new();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_blog"))
        .arg("dev")
        .current_dir(&fixture.0)
        .env_remove("BLOG_CONTENT_DIR")
        .env("PORT", "0")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("dev did not fail on the occupied default port");
        }
        thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("serving http://127.0.0.1:8080"), "{stderr}");
    assert!(
        stderr.contains("listen tcp 127.0.0.1:8080: bind: address already in use"),
        "{stderr}"
    );
    assert!(!fixture.0.join("dist").exists());
}

#[test]
fn initial_build_errors_return_before_listen() {
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    fixture.put("site.yaml", "domain: not valid\n");
    assert!(dev::serve(&fixture.0, "invalid address")
        .unwrap_err()
        .contains("invalid domain"));
}

#[test]
fn listener_serves_routes_assets_redirects_and_reload() {
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    let server = Server::start(&fixture.0);
    for path in ["/", "/writing/"] {
        let page = server.request("GET", path);
        assert_eq!(page.status(), 200);
        assert_eq!(
            page.header("Content-Type"),
            Some("text/html; charset=utf-8")
        );
        assert!(page.body.contains("Original."));
        assert!(page.body.contains("fetch('/__reload',{cache:'no-store'})"));
        assert!(page.body.contains("!==\"1\")"));
        assert!(page.body.find("<script>").unwrap() < page.body.find("</body>").unwrap());
        let head = server.request("HEAD", path);
        assert_eq!(head.status(), 200);
        assert!(head.body.is_empty());
        assert_eq!(
            head.header("Content-Length"),
            Some(page.body.len().to_string().as_str())
        );
    }
    let html = server.request("GET", "/page.html");
    assert!(html.body.starts_with("first<script>"));
    assert!(html.body.ends_with("</body>second</body>"));
    assert_eq!(html.body.matches("<script>").count(), 1);
    let upper_html = server.request("GET", "/UPPER.HTM");
    assert_eq!(
        upper_html.header("Content-Type"),
        Some("text/html; charset=utf-8")
    );
    assert!(upper_html.body.contains("upper<script>"));
    for (path, location) in [
        ("/writing?x=a%2Fb&y=1", "/writing/?x=a%2Fb&y=1"),
        ("/writing/index.html?x=%2F", "/writing/?x=%2F"),
        ("/index.html?x=1", "/?x=1"),
        ("/writing%2Findex.html", "/writing/"),
    ] {
        let redirect = server.request("GET", path);
        assert_eq!(redirect.status(), 301, "{path}");
        assert_eq!(redirect.header("Location"), Some(location));
        let head = server.request("HEAD", path);
        assert_eq!(head.status(), 301);
        assert!(head.body.is_empty());
    }
    let css = server.request("GET", "/style.css");
    assert_eq!(css.status(), 200);
    assert!(css.header("Content-Type").unwrap().starts_with("text/css"));
    assert_eq!(css.body, "body {}\n");
    let audio = server.request("HEAD", "/assets/sound.m4a");
    assert_eq!(audio.status(), 200);
    assert_eq!(audio.header("Content-Type"), Some("audio/mp4"));
    assert_eq!(audio.header("Content-Length"), Some("5"));
    assert!(audio.body.is_empty());
    assert_eq!(server.request("GET", "/space%20name.txt").body, "spaced");
    for path in [
        "/missing",
        "/assets/",
        "/../../style.css",
        "/%2e%2e/style.css",
        "/writing/%2e%2e/style.css",
        "/%2e%2e%2fstyle.css",
        "/%zz",
        "//style.css",
        "/%5cstyle.css",
    ] {
        assert_eq!(server.request("GET", path).status(), 404, "{path}");
    }
    let reload = server.request("GET", "/__reload?x=1");
    assert_eq!(reload.status(), 200);
    assert_eq!(reload.body, "1");
    assert_eq!(reload.header("Cache-Control"), Some("no-store"));
    let head = server.request("HEAD", "/__reload");
    assert_eq!(head.status(), 200);
    assert_eq!(head.header("Content-Length"), Some("1"));
    assert_eq!(head.header("Cache-Control"), Some("no-store"));
    assert!(head.body.is_empty());
    let post = server.request("POST", "/__reload");
    assert_eq!(post.status(), 405);
    assert_eq!(post.header("Allow"), Some("GET, HEAD"));
    assert!(!fixture.0.join("dist").exists());
}

#[test]
fn watcher_keeps_last_valid_snapshot_and_recovers() {
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    let server = Server::start(&fixture.0);
    fixture.put(
        "content/home/home.md",
        "---\ntitle: home\npermalink: /\n---\nChanged by watcher.\n",
    );
    server.wait_version("2");
    assert!(server
        .request("GET", "/")
        .body
        .contains("Changed by watcher."));
    fixture.put("site.yaml", "domain: not valid\n");
    thread::sleep(Duration::from_millis(1000));
    assert_eq!(server.request("GET", "/__reload").body, "2");
    assert!(server
        .request("GET", "/")
        .body
        .contains("Changed by watcher."));
    fixture.put("site.yaml", "domain: example.test\n");
    server.wait_version("3");
    assert!(server.request("GET", "/").body.contains("!==\"3\")"));
    assert!(!fixture.0.join("dist").exists());
}

#[test]
fn refresh_fingerprints_inputs_and_preserves_previous_version_on_errors() {
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    let mut site = DevSite::new(&fixture.0).unwrap();
    assert_eq!(site.refresh().unwrap(), Refresh::Unchanged);
    fixture.put("public/new.txt", "added");
    assert_eq!(site.refresh().unwrap(), Refresh::Rebuilt);
    fixture.put("site.yaml", "domain: not valid\n");
    assert!(site.refresh().unwrap_err().starts_with("build failed:"));
    assert_eq!(site.refresh().unwrap(), Refresh::Unchanged);
    fixture.put("site.yaml", "domain: example.test\n");
    assert_eq!(site.refresh().unwrap(), Refresh::Rebuilt);
    fs::remove_file(fixture.0.join("site.yaml")).unwrap();
    assert!(site.refresh().unwrap_err().contains("site.yaml"));
}

#[test]
fn fingerprint_tracks_optional_public_files_and_metadata() {
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    fs::remove_dir_all(fixture.0.join("public")).unwrap();
    let absent = dev::fingerprint(&fixture.0).unwrap();
    fixture.put("public/asset.txt", "one");
    let added = dev::fingerprint(&fixture.0).unwrap();
    assert_ne!(absent, added);
    fixture.put("public/asset.txt", "different size");
    let changed = dev::fingerprint(&fixture.0).unwrap();
    assert_ne!(added, changed);
    let asset = fs::File::open(fixture.0.join("public/asset.txt")).unwrap();
    let earlier = asset.metadata().unwrap().modified().unwrap() - Duration::from_secs(10);
    asset
        .set_times(fs::FileTimes::new().set_modified(earlier))
        .unwrap();
    assert_ne!(changed, dev::fingerprint(&fixture.0).unwrap());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            fixture.0.join("public/asset.txt"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let first = dev::fingerprint(&fixture.0).unwrap();
        fs::set_permissions(
            fixture.0.join("public/asset.txt"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();
        assert_ne!(first, dev::fingerprint(&fixture.0).unwrap());
    }
    fs::remove_file(fixture.0.join("public/asset.txt")).unwrap();
    assert_ne!(changed, dev::fingerprint(&fixture.0).unwrap());
    fs::remove_file(fixture.0.join("templates/layout.html")).unwrap();
    assert!(dev::fingerprint(&fixture.0).is_err());
}

#[cfg(unix)]
#[test]
fn fingerprint_follows_content_symlinks_used_by_the_builder() {
    use std::os::unix::fs::symlink;
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    fixture.put("external/post.md", "one");
    symlink(
        fixture.0.join("external"),
        fixture.0.join("content/external"),
    )
    .unwrap();
    let before = dev::fingerprint(&fixture.0).unwrap();
    fixture.put("external/post.md", "different size");
    assert_ne!(before, dev::fingerprint(&fixture.0).unwrap());
}
