use std::fs;
use std::path::Path;
use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blog"))
        .args(args)
        .output()
        .expect("run blog")
}

#[test]
fn source_hash_prints_compile_time_value() {
    let expected = option_env!("BLOG_SOURCE_HASH").unwrap_or("");
    let output = Command::new(env!("CARGO_BIN_EXE_blog"))
        .arg("source-hash")
        .env("BLOG_SOURCE_HASH", "runtime-only-value")
        .output()
        .expect("run blog");
    assert!(output.status.success());
    assert_eq!(output.stdout, format!("{expected}\n").as_bytes());
    assert!(output.stderr.is_empty());
}

#[test]
fn invalid_arguments_exit_with_usage() {
    for args in [
        &[][..],
        &["help"][..],
        &["--help"][..],
        &["source-hash", "extra"][..],
        &["build", "extra"][..],
        &["dev", "extra"][..],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.ends_with(" usage: cargo run -- [build|dev]\n"),
            "{error}"
        );
        assert_eq!(error.as_bytes()[4], b'/');
        assert_eq!(error.as_bytes()[7], b'/');
        assert_eq!(error.as_bytes()[10], b' ');
    }
}

#[test]
fn build_command_uses_current_directory_and_preserves_dist_on_error() {
    let root = std::env::temp_dir().join(format!("blog-cli-build-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let put = |path: &str, contents: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    };
    put("site.yaml", "domain: test.example.org\n");
    put(
        "templates/layout.html",
        "<h1>{{ article.title }}</h1>{{ article.body | safe }}\n",
    );
    put(".env.local", "not a valid assignment\n");
    put("dist/stale.txt", "old");
    for (name, route) in [
        ("home", "/"),
        ("writing", "/writing/"),
        ("book-shelf", "/book-shelf/"),
        ("projects", "/projects/"),
    ] {
        put(
            &format!("content/{name}/{name}.md"),
            &format!("---\ntitle: {name}\npermalink: {route}\n---\nBody.\n"),
        );
    }
    let run_build = || {
        Command::new(env!("CARGO_BIN_EXE_blog"))
            .arg("build")
            .current_dir(&root)
            .env_remove("BLOG_CONTENT_DIR")
            .output()
            .unwrap()
    };
    let failed = run_build();
    assert_eq!(failed.status.code(), Some(1));
    assert!(String::from_utf8(failed.stderr)
        .unwrap()
        .contains("missing public/style.css"));
    assert!(root.join("dist/stale.txt").exists());
    put("public/style.css", "body {}\n");
    let built = run_build();
    assert!(built.status.success());
    assert!(built.stdout.is_empty());
    assert!(String::from_utf8(built.stderr)
        .unwrap()
        .ends_with(" wrote 6 files to dist/\n"));
    assert!(!root.join("dist/stale.txt").exists());
    assert_eq!(
        fs::read_to_string(root.join("dist/index.html")).unwrap(),
        "<h1>home</h1><p>Body.</p>\n\n"
    );
    assert!(Path::new(&root).join("dist/sitemap.xml").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dev_accepts_a_missing_dotenv_file() {
    let root = std::env::temp_dir().join(format!("blog-cli-missing-dotenv-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_blog"))
        .arg("dev")
        .current_dir(&root)
        .env_remove("BLOG_CONTENT_DIR")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("site.yaml"), "{error}");
    assert!(!error.contains("unexpected character"), "{error}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dev_loads_dotenv_without_overriding_shell_values() {
    let root = std::env::temp_dir().join(format!("blog-cli-dev-env-{}", std::process::id()));
    let local = root.join("local-content");
    let shell = root.join("shell-content");
    for path in [
        local.join("home"),
        shell.join("home"),
        root.join("content/home"),
        root.join("templates"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(root.join("site.yaml"), "domain: example.test\n").unwrap();
    fs::write(
        root.join("templates/layout.html"),
        "{{ article.body | safe }}",
    )
    .unwrap();
    for path in [&local, &shell, &root.join("content")] {
        fs::write(path.join("home/home.md"), "---\npermalink: /\n---\nbody\n").unwrap();
    }
    fs::write(
        root.join(".env.local"),
        format!("export BLOG_CONTENT_DIR='{}'\n", local.display()),
    )
    .unwrap();
    let run = |content: Option<&Path>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_blog"));
        command
            .arg("dev")
            .current_dir(&root)
            .env_remove("BLOG_CONTENT_DIR");
        if let Some(content) = content {
            command.env("BLOG_CONTENT_DIR", content);
        }
        command.output().unwrap()
    };
    for (output, expected) in [(run(None), &local), (run(Some(&shell)), &shell)] {
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains(&expected.join("home/home.md").display().to_string()),
            "{stderr}"
        );
        assert!(stderr.contains("missing title"), "{stderr}");
    }
    let empty = run(Some(Path::new("")));
    assert_eq!(empty.status.code(), Some(1));
    let error = String::from_utf8(empty.stderr).unwrap();
    assert!(error.contains("content/home/home.md"), "{error}");
    assert!(!error.contains(&local.display().to_string()), "{error}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dev_reports_dotenv_errors_before_build() {
    let root = std::env::temp_dir().join(format!("blog-cli-dev-error-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join(".env.local"), "BROKEN$KEY=value\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_blog"))
        .arg("dev")
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains(".env.local"), "{error}");
    assert!(error.contains("Error parsing line"), "{error}");
    assert!(!error.contains("site.yaml"), "{error}");
    fs::write(root.join(".env.local"), b"VALUE=bad\0value\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_blog"))
        .arg("dev")
        .current_dir(&root)
        .output()
        .unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(error.contains("NUL in environment value"), "{error}");
    assert!(!error.contains("panicked"), "{error}");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn dev_preserves_non_utf8_shell_values() {
    use std::os::unix::ffi::OsStringExt;
    let root = std::env::temp_dir().join(format!("blog-cli-non-utf8-{}", std::process::id()));
    fs::create_dir_all(root.join("templates")).unwrap();
    let shell = std::ffi::OsString::from_vec(b"nonexistent-\xff".to_vec());
    fs::create_dir_all(root.join("local-content/home")).unwrap();
    fs::write(
        root.join("local-content/home/home.md"),
        "---\npermalink: /\n---\nbody\n",
    )
    .unwrap();
    fs::write(root.join("site.yaml"), "domain: example.test\n").unwrap();
    fs::write(
        root.join("templates/layout.html"),
        "{{ article.body | safe }}",
    )
    .unwrap();
    fs::write(root.join(".env.local"), "BLOG_CONTENT_DIR=local-content\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_blog"))
        .arg("dev")
        .current_dir(&root)
        .env("BLOG_CONTENT_DIR", &shell)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("home/home.md must have permalink /"),
        "{error}"
    );
    assert!(!error.contains("missing title"), "{error}");
    fs::remove_dir_all(root).unwrap();
}
