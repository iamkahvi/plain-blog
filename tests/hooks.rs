#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "blog-hooks-{}-{}",
            std::process::id(),
            NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let fixture = Self(path);
        let hook = Path::new(env!("CARGO_MANIFEST_DIR")).join(".githooks/pre-commit");
        fixture.copy_executable(&hook, ".githooks/pre-commit");
        fixture.put(
            "src/main.rs",
            "fn main() { println!(\"initial source\"); }\n",
        );
        fixture.put(
            "src/nested/module.rs",
            "pub fn value() -> &'static str { \"initial\" }\n",
        );
        fixture.put("tests/unit.rs", "#[test]\nfn unit_test() {}\n");
        fixture.put(
            "Cargo.toml",
            "[package]\nname = \"example\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        fixture.put("Cargo.lock", "version = 3\n");
        fixture.put("scripts/source-hash.sh", "#!/bin/sh\nexit 0\n");
        fixture.put(
            "scripts/build-linux.sh",
            "#!/bin/sh\nset -eu\nprintf 'CARGO_TARGET_DIR=%s\\n' \"${CARGO_TARGET_DIR:-<unset>}\" >> \"$HOOK_LOG\"\necho BUILT >&2\nmkdir -p bin\ncp src/main.rs bin/blog-linux-amd64\nchmod 755 bin/blog-linux-amd64\n",
        );
        fixture.executable("scripts/source-hash.sh");
        fixture.executable("scripts/build-linux.sh");
        fixture.put("bin/blog-linux-amd64", "initial binary\n");
        fixture.executable("bin/blog-linux-amd64");

        git_ok(&fixture.0, &["init", "--quiet"]);
        git_ok(&fixture.0, &["add", "--all"]);
        git_ok(&fixture.0, &["commit", "--quiet", "-m", "initial"]);
        git_ok(&fixture.0, &["config", "core.hooksPath", ".githooks"]);
        fixture
    }

    fn put(&self, name: &str, contents: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn copy_executable(&self, source: &Path, name: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(source, &path).unwrap();
        self.executable(name);
    }

    fn executable(&self, name: &str) {
        let path = self.0.join(name);
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    fn hook_log(&self) -> String {
        fs::read_to_string(self.0.join("hook.log")).unwrap_or_default()
    }

    fn install_build_script_with_fake_cargo(&self) {
        let build_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/build-linux.sh");
        self.copy_executable(&build_script, "scripts/build-linux.sh");
        self.put(
            "fake-bin/cargo",
            "#!/bin/sh\nset -eu\nprintf 'CARGO_TARGET_DIR=%s\\n' \"${CARGO_TARGET_DIR:-<unset>}\" >> \"$HOOK_LOG\"\necho BUILT >&2\ntarget_dir=${CARGO_TARGET_DIR:-target}\nmkdir -p \"$target_dir/x86_64-unknown-linux-musl/release\"\ncp src/main.rs \"$target_dir/x86_64-unknown-linux-musl/release/blog\"\n",
        );
        self.executable("fake-bin/cargo");
        self.put("mock-musl-lib/libstd-mock.rlib", "");
        self.put(
            "fake-bin/rustc",
            &format!(
                "#!/bin/sh\n[ \"$*\" = '--print target-libdir --target x86_64-unknown-linux-musl' ] || exit 1\nprintf '%s\\n' '{}'\n",
                self.0.join("mock-musl-lib").display(),
            ),
        );
        self.executable("fake-bin/rustc");
    }

    fn add_fake_cargo_to_path(&self, command: &mut Command) {
        let mut paths = vec![self.0.join("fake-bin")];
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        command.env("PATH", std::env::join_paths(paths).unwrap());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .current_dir(root)
        .env("HOOK_LOG", root.join("hook.log"))
        .env_remove("CARGO_TARGET_DIR");
    command
}

fn git_output(root: &Path, args: &[&str]) -> Output {
    git_command(root, args).output().unwrap()
}

fn output_text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn git_ok(root: &Path, args: &[&str]) -> String {
    let output = git_output(root, args);
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        output_text(&output)
    );
    output_text(&output)
}

fn stage_and_commit(fixture: &Fixture, path: &str, message: &str) {
    git_ok(&fixture.0, &["add", "--", path]);
    git_ok(&fixture.0, &["commit", "--quiet", "-m", message]);
}

#[test]
fn pre_commit_builds_staged_rust_source_and_preserves_unstaged_source() {
    let fixture = Fixture::new();
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"staged source\"); }\n",
    );
    git_ok(&fixture.0, &["add", "--", "src/main.rs"]);
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"unstaged source\"); }\n",
    );
    git_ok(&fixture.0, &["commit", "--quiet", "-m", "change source"]);

    assert_eq!(
        git_ok(&fixture.0, &["show", "HEAD:bin/blog-linux-amd64"]),
        "fn main() { println!(\"staged source\"); }\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("src/main.rs")).unwrap(),
        "fn main() { println!(\"unstaged source\"); }\n"
    );
    assert_eq!(
        git_ok(
            &fixture.0,
            &["status", "--short", "--", "bin/blog-linux-amd64"]
        ),
        ""
    );
}

#[test]
fn pre_commit_preserves_an_unstaged_binary() {
    let fixture = Fixture::new();
    fixture.put("bin/blog-linux-amd64", "local executable changes\n");
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"staged source\"); }\n",
    );
    git_ok(&fixture.0, &["add", "--", "src/main.rs"]);
    git_ok(&fixture.0, &["commit", "--quiet", "-m", "change source"]);

    assert_eq!(
        git_ok(&fixture.0, &["show", "HEAD:bin/blog-linux-amd64"]),
        "fn main() { println!(\"staged source\"); }\n"
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("bin/blog-linux-amd64")).unwrap(),
        "local executable changes\n"
    );
}

#[test]
fn pre_commit_skips_test_only_changes() {
    let fixture = Fixture::new();
    fixture.put("tests/unit.rs", "#[test]\nfn updated_unit_test() {}\n");
    stage_and_commit(&fixture, "tests/unit.rs", "change tests");
    assert!(!fixture.hook_log().contains("CARGO_TARGET_DIR="));
}

#[test]
fn pre_commit_skips_non_rust_files_in_src() {
    let fixture = Fixture::new();
    fixture.put("src/notes.txt", "not Rust source\n");
    stage_and_commit(&fixture, "src/notes.txt", "add non-Rust file");
    assert!(!fixture.hook_log().contains("CARGO_TARGET_DIR="));
}

#[test]
fn pre_commit_rejects_pathspec_commits() {
    let fixture = Fixture::new();
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"pathspec source\"); }\n",
    );
    let output = git_output(
        &fixture.0,
        &[
            "commit",
            "--quiet",
            "-m",
            "change source",
            "--only",
            "src/main.rs",
        ],
    );
    let text = output_text(&output);
    assert!(
        !output.status.success() && text.contains("without file paths or --only"),
        "pathspec commit was not rejected: {text:?}"
    );
    assert_eq!(
        git_ok(
            &fixture.0,
            &["status", "--short", "--", "bin/blog-linux-amd64"]
        ),
        ""
    );
}

#[test]
fn pre_commit_rejects_an_alternate_staged_index() {
    let fixture = Fixture::new();
    let original_head = git_ok(&fixture.0, &["rev-parse", "HEAD"]);
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"alternate index\"); }\n",
    );
    let index = fixture.0.join(".git/index");
    let alternate_index = fixture.0.join("alternate-index");
    fs::copy(index, &alternate_index).unwrap();

    let mut add = git_command(&fixture.0, &["add", "--", "src/main.rs"]);
    add.env("GIT_INDEX_FILE", &alternate_index);
    let add_output = add.output().unwrap();
    assert!(add_output.status.success(), "{}", output_text(&add_output));

    let mut commit = git_command(&fixture.0, &["commit", "--quiet", "-m", "alternate index"]);
    commit.env("GIT_INDEX_FILE", &alternate_index);
    let output = commit.output().unwrap();
    let text = output_text(&output);
    assert!(
        !output.status.success() && text.contains("without file paths or --only"),
        "alternate-index commit was not rejected: {text:?}"
    );
    assert_eq!(git_ok(&fixture.0, &["rev-parse", "HEAD"]), original_head);
}

#[test]
fn pre_commit_builds_for_rust_sources_cargo_files_and_scripts() {
    for path in [
        "src/main.rs",
        "src/nested/module.rs",
        "Cargo.toml",
        "Cargo.lock",
        "scripts/build-linux.sh",
        "scripts/source-hash.sh",
    ] {
        let fixture = Fixture::new();
        let full_path = fixture.0.join(path);
        let current = fs::read_to_string(&full_path).unwrap();
        fixture.put(path, &format!("{current}\n# staged watch change\n"));
        stage_and_commit(&fixture, path, "change watched input");
        assert!(
            fixture.hook_log().contains("CARGO_TARGET_DIR="),
            "hook did not build for {path}"
        );
    }
}

#[test]
fn pre_commit_uses_the_original_repo_target_by_default() {
    let fixture = Fixture::new();
    fixture.install_build_script_with_fake_cargo();
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"target default\"); }\n",
    );
    git_ok(
        &fixture.0,
        &["add", "--", "src/main.rs", "scripts/build-linux.sh"],
    );
    let mut commit = git_command(
        &fixture.0,
        &["commit", "--quiet", "-m", "check target default"],
    );
    fixture.add_fake_cargo_to_path(&mut commit);
    let output = commit.output().unwrap();
    assert!(output.status.success(), "{}", output_text(&output));

    assert!(
        fixture.hook_log().contains(&format!(
            "CARGO_TARGET_DIR={}\n",
            fs::canonicalize(&fixture.0)
                .unwrap()
                .join("target")
                .display()
        )),
        "hook did not use the original repository target: {}",
        fixture.hook_log()
    );
}

#[test]
fn pre_commit_respects_an_explicit_cargo_target_dir() {
    let fixture = Fixture::new();
    fixture.install_build_script_with_fake_cargo();
    let target = fixture.0.join("custom-target");
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"target override\"); }\n",
    );
    git_ok(
        &fixture.0,
        &["add", "--", "src/main.rs", "scripts/build-linux.sh"],
    );

    let mut commit = git_command(
        &fixture.0,
        &["commit", "--quiet", "-m", "check target override"],
    );
    fixture.add_fake_cargo_to_path(&mut commit);
    commit.env("CARGO_TARGET_DIR", &target);
    let output = commit.output().unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(
        fixture
            .hook_log()
            .contains(&format!("CARGO_TARGET_DIR={}\n", target.display())),
        "hook did not keep the explicit target override: {}",
        fixture.hook_log()
    );
}

#[test]
fn pre_commit_with_all_builds_the_updated_rust_source() {
    let fixture = Fixture::new();
    fixture.put(
        "src/main.rs",
        "fn main() { println!(\"updated source\"); }\n",
    );
    git_ok(
        &fixture.0,
        &["commit", "--quiet", "--all", "-m", "change source"],
    );

    assert_eq!(
        git_ok(&fixture.0, &["show", "HEAD:bin/blog-linux-amd64"]),
        "fn main() { println!(\"updated source\"); }\n"
    );
    assert_eq!(
        git_ok(
            &fixture.0,
            &["status", "--short", "--", "bin/blog-linux-amd64"]
        ),
        ""
    );
}
