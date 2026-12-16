use blog::dev::{self, http::Request, DevSite, Refresh};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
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
        fs::create_dir_all(&path).unwrap();
        let root = Self(path);
        root.put("site.yaml", "domain: example.test\n");
        root.put(
            "templates/layout.html",
            "<html><body>{{.Article.Body}}</body></html>",
        );
        root.put("public/style.css", "body {}\n");
        root.put("public/assets/sound.m4a", "sound");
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

fn request(target: &str) -> Request {
    Request {
        method: "GET".to_owned(),
        target: target.to_owned(),
        headers: Vec::new(),
    }
}

fn body(site: &DevSite, target: &str) -> String {
    String::from_utf8(site.handle(&request(target)).body).unwrap()
}

fn available_content_env() -> bool {
    std::env::var_os("BLOG_CONTENT_DIR").is_none_or(|value| value.is_empty())
}

#[test]
fn refresh_uses_last_successful_build_and_does_not_retry_unchanged_failures() {
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    let mut site = DevSite::new(&fixture.0).unwrap();
    assert_eq!(body(&site, "/__reload"), "1");
    assert!(body(&site, "/").contains("Original."));
    fixture.put(
        "content/home/home.md",
        "---\ntitle: home\npermalink: /\n---\nChanged content.\n",
    );
    assert!(body(&site, "/").contains("Original."));
    assert_eq!(body(&site, "/__reload"), "1");
    assert_eq!(site.refresh().unwrap(), Refresh::Rebuilt);
    assert_eq!(body(&site, "/__reload"), "2");
    assert!(body(&site, "/").contains("Changed content."));
    assert_eq!(site.refresh().unwrap(), Refresh::Unchanged);

    fixture.put("site.yaml", "domain: not valid\n");
    assert!(site.refresh().unwrap_err().starts_with("build failed:"));
    assert_eq!(body(&site, "/__reload"), "2");
    assert!(body(&site, "/").contains("Changed content."));
    assert_eq!(site.refresh().unwrap(), Refresh::Unchanged);
    fixture.put("site.yaml", "domain: example.test\n");
    assert_eq!(site.refresh().unwrap(), Refresh::Rebuilt);
    assert_eq!(body(&site, "/__reload"), "3");

    fs::remove_file(fixture.0.join("site.yaml")).unwrap();
    assert!(site.refresh().unwrap_err().contains("site.yaml"));
    assert_eq!(body(&site, "/__reload"), "3");
    assert!(!fixture.0.join("dist").exists());
}

fn wire(addr: std::net::SocketAddr, method: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut data = String::new();
    stream.read_to_string(&mut data).unwrap();
    data
}

fn persistent_response(addr: std::net::SocketAddr, method: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\n\r\n"
    )
    .unwrap();
    let mut response = Vec::new();
    let mut byte = [0];
    while !response.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        response.push(byte[0]);
    }
    let mut body = [0; 15];
    stream.read_exact(&mut body).unwrap();
    response.extend_from_slice(&body);
    String::from_utf8(response).unwrap()
}

fn wait_version(addr: std::net::SocketAddr, version: &str) {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let response = wire(addr, "GET", "/__reload");
        if response.split("\r\n\r\n").nth(1) == Some(version) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "version {version} not reached: {response}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn listener_serves_and_watches_real_site_without_writing_dist() {
    if !available_content_env() {
        return;
    }
    let fixture = Fixture::new();
    let site = DevSite::new(&fixture.0).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let signal = Arc::clone(&stop);
    let server = thread::spawn(move || site.serve_listener(listener, signal));

    let home = wire(addr, "GET", "/");
    assert!(home.starts_with("HTTP/1.1 200 OK\r\n"));
    assert!(home.contains("Original."));
    assert!(home.contains("!==\"1\")"));
    let redirect = wire(addr, "GET", "/writing?x=a%2Fb");
    assert!(redirect.starts_with("HTTP/1.1 301 Moved Permanently\r\n"));
    assert!(redirect.contains("Location: /writing/?x=a%2Fb\r\n"));
    let audio = wire(addr, "HEAD", "/assets/sound.m4a");
    assert!(audio.contains("Content-Type: audio/mp4\r\n"));
    assert!(audio.contains("Content-Length: 5\r\n"));
    assert!(audio.ends_with("\r\n\r\n"));
    assert!(wire(addr, "GET", "/assets/").contains("404 page not found\n"));
    assert!(wire(addr, "GET", "/../../missing").starts_with("HTTP/1.1 301"));
    let malformed = wire(addr, "GET", "/%zz");
    assert_eq!(
        malformed,
        "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n400 Bad Request"
    );
    let persistent_malformed = persistent_response(addr, "GET", "/%zz");
    assert!(persistent_malformed.starts_with("HTTP/1.1 400 Bad Request\r\n"));
    assert!(persistent_malformed.contains("Connection: close\r\n"));
    // tiny_http does not let the handler close a persistent connection.
    // The length keeps this response readable until the server can close it like Go.
    assert!(persistent_malformed.contains("Content-Length: 15\r\n"));
    assert!(persistent_malformed.ends_with("\r\n\r\n400 Bad Request"));

    fixture.put(
        "content/home/home.md",
        "---\ntitle: home\npermalink: /\n---\nChanged by watcher.\n",
    );
    wait_version(addr, "2");
    assert!(wire(addr, "GET", "/").contains("Changed by watcher."));
    fixture.put("site.yaml", "domain: not valid\n");
    thread::sleep(Duration::from_millis(900));
    assert!(wire(addr, "GET", "/").contains("Changed by watcher."));
    assert!(wire(addr, "GET", "/__reload").ends_with("\r\n\r\n2"));
    fixture.put("site.yaml", "domain: example.test\n");
    wait_version(addr, "3");
    assert!(!Path::new(&fixture.0).join("dist").exists());
    stop.store(true, Ordering::Relaxed);
    server.join().unwrap().unwrap();
}

#[test]
fn cli_ignores_port_and_reports_bind_errors() {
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
