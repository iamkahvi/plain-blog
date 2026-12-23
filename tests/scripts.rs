#![cfg(unix)]

use sha2::{Digest, Sha256};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        loop {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("blog-scripts-{label}-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {}: {error}", path.display()),
            }
        }
    }

    fn put(&self, name: &str, contents: &str) -> PathBuf {
        put(&self.0, name, contents)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(root: &Path, name: &str, contents: &str) -> PathBuf {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, contents).unwrap();
    path
}

fn put_executable(root: &Path, name: &str, contents: &str) {
    let path = put(root, name, contents);
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).unwrap();
}

struct ScriptFixture(TempDir);

impl ScriptFixture {
    fn new() -> Self {
        let root = TempDir::new("fixture");
        for name in ["source-hash.sh", "build-obsidian.sh", "build-linux.sh"] {
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("scripts")
                .join(name);
            let contents = fs::read_to_string(source).unwrap();
            put_executable(root.path(), &format!("scripts/{name}"), &contents);
        }
        root.put("src/main.rs", "fn main() {}\n");
        root.put("src/lib.rs", "pub fn fixture() {}\n");
        root.put("src/nested/module.rs", "pub struct Fixture;\n");
        root.put(
            "Cargo.toml",
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        );
        root.put("Cargo.lock", "version = 3\n");
        Self(root)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn run(&self, name: &str, vars: &[(&str, &str)]) -> Output {
        run_script(self.path(), name, vars)
    }
}

fn run_script(root: &Path, name: &str, vars: &[(&str, &str)]) -> Output {
    let script = root.join("scripts").join(name);
    let mut command = Command::new(script);
    command.current_dir(root).env_clear().env(
        "PATH",
        std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
    );
    for (key, value) in vars {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn expected_source_hash(root: &Path, files: &[&str]) -> String {
    let mut sorted = files.to_vec();
    sorted.sort_unstable();
    let mut pipeline = Vec::new();
    for file in sorted {
        let contents = fs::read(root.join(&file[2..])).unwrap();
        pipeline.extend_from_slice(file.as_bytes());
        pipeline.push(0);
        pipeline.extend_from_slice(format!("{}\n", sha256_hex(&contents)).as_bytes());
    }
    sha256_hex(&pipeline)
}

fn source_hash(fixture: &ScriptFixture) -> String {
    let output = fixture.run("source-hash.sh", &[]);
    assert!(
        output.status.success(),
        "source-hash failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

const SOURCE_FILES: &[&str] = &[
    "./Cargo.lock",
    "./Cargo.toml",
    "./scripts/build-linux.sh",
    "./src/lib.rs",
    "./src/main.rs",
    "./src/nested/module.rs",
];

#[test]
fn source_hash_matches_the_sorted_rust_source_pipeline() {
    let fixture = ScriptFixture::new();
    let initial = source_hash(&fixture);
    assert_eq!(
        initial,
        expected_source_hash(fixture.path(), SOURCE_FILES),
        "source-hash must hash sorted Rust sources, Cargo manifests, and the Linux recipe"
    );

    fixture
        .0
        .put("tests/ignored_test.rs", "#[test] fn ignored() {}\n");
    fixture
        .0
        .put("tests/support.rs", "pub fn test_support() {}\n");
    fixture
        .0
        .put("node_modules/example/ignored.rs", "pub fn ignored() {}\n");
    fixture
        .0
        .put("target/debug/generated.rs", "pub fn ignored() {}\n");
    fixture.0.put("dist/generated.rs", "pub fn ignored() {}\n");
    fixture.0.put("other.rs", "pub fn ignored() {}\n");
    fixture.0.put(".git/ignored.rs", "pub fn ignored() {}\n");
    fixture
        .0
        .put(".cloudflare/ignored.rs", "pub fn ignored() {}\n");
    fixture
        .0
        .put(".wrangler/ignored.rs", "pub fn ignored() {}\n");
    assert_eq!(
        source_hash(&fixture),
        initial,
        "ignored files changed the hash"
    );

    fixture.0.put("src/extra.rs", "pub fn extra() {}\n");
    let added = source_hash(&fixture);
    assert_ne!(
        added, initial,
        "a new Rust source file did not change the hash"
    );
    fs::remove_file(fixture.path().join("src/extra.rs")).unwrap();

    fixture
        .0
        .put("Cargo.lock", "version = 3\n# changed dependency\n");
    let lock_changed = source_hash(&fixture);
    assert_ne!(
        lock_changed, initial,
        "a lockfile change did not change the hash"
    );
    fixture.0.put("Cargo.lock", "version = 3\n");

    fixture.0.put(
        "Cargo.toml",
        "[package]\nname = \"changed\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    let manifest_changed = source_hash(&fixture);
    assert_ne!(
        manifest_changed, initial,
        "a manifest change did not change the hash"
    );
    fixture.0.put(
        "Cargo.toml",
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );

    fixture
        .0
        .put("scripts/build-linux.sh", "#!/bin/sh\n# changed recipe\n");
    let recipe_changed = source_hash(&fixture);
    assert_ne!(
        recipe_changed, initial,
        "a Linux recipe change did not change the hash"
    );
}

fn install_obsidian_mocks(root: &Path) {
    put_executable(
        root,
        "bin/blog-linux-amd64",
        r##"#!/bin/sh
set -eu
case "$1" in
source-hash) printf '%s\n' "$EXPECTED_SOURCE_HASH" ;;
build)
	[ -z "${OBSIDIAN_AUTH_TOKEN+x}${OBSIDIAN_VAULT_PASSWORD+x}" ]
	state=$(cd "$TMPDIR" && pwd -P)
	set -- "$state"/blog-vault.*/vault/"$TEST_FOLDER"
	[ "$BLOG_CONTENT_DIR" = "$1" ]
	[ -f "$BLOG_CONTENT_DIR/blog-source" ]
	[ ! -e "$BLOG_CONTENT_DIR/private-note" ]
	printf '%s\n' 'generator ran'
	;;
*) exit 1 ;;
esac
"##,
    );
    put_executable(
        root,
        "node_modules/.bin/ob",
        r##"#!/bin/sh
set -eu
[ "$OBSIDIAN_AUTH_TOKEN" = 'test-auth-token' ]
[ -z "${OBSIDIAN_VAULT_PASSWORD+x}" ]
[ "$HOME" = "$TMPDIR/build-home" ]
[ "$XDG_CONFIG_HOME" = "$TMPDIR/build-config" ]
state=$(cd "$TMPDIR"/blog-vault.* && pwd -P)
vault="$state/vault"
printf '%s\n' "$1" >> "$TEST_CALLS"
if [ "$1" = "$TEST_FAIL" ]; then
	printf 'Obsidian error: %s failed\n' "$1" >&2
	exit 2
fi
printf 'Obsidian progress: %s\n' "$1"
case "$1" in
sync-setup)
	[ "$2|$3|$4|$5|$6|$7" = "--vault=Test Vault|--path|$vault|--device-name|plain-blog build|--json" ]
	[ "${8-}" = "$TEST_PASSWORD_ARG" ]
	mkdir "$vault"
	;;
sync-config)
	[ "$2|$3|$4|$5|$6" = "--path|$vault|--mode|pull-only|--json" ]
	if [ -n "$TEST_EXCLUDED_FOLDERS" ]; then
		[ "$#" -eq 7 ]
		[ "$7" = "--excluded-folders=$TEST_EXCLUDED_FOLDERS" ]
	else
		[ "$#" -eq 6 ]
	fi
	touch "$state/pull-only"
	;;
sync)
	[ "$*" = "sync --path $vault" ]
	[ -f "$state/pull-only" ]
	touch "$vault/private-note"
	mkdir -p "$vault/$TEST_FOLDER"
	touch "$vault/$TEST_FOLDER/blog-source"
	;;
*) exit 1 ;;
esac
"##,
    );
    put_executable(
        root,
        "tools/timeout",
        r##"#!/bin/sh
set -eu
[ "$1|$2|$3" = '-k|5s|15m' ]
shift 3
"$@"
[ "$TEST_FAIL" != timeout ] || exit 124
"##,
    );
}

fn run_obsidian_case(
    fixture: &ScriptFixture,
    tmp: &TempDir,
    path: &str,
    password: &str,
    excluded_folders: &str,
    fail_step: &str,
    expected_hash: &str,
) -> Output {
    let calls = tmp.path().join("calls");
    fs::write(&calls, "").unwrap();
    let folder = if path == "nested/blog folder" {
        path
    } else {
        "blog-content"
    };
    let password_arg = if password.is_empty() {
        String::new()
    } else {
        format!("--password={password}")
    };
    let path_env = format!(
        "{}:{}",
        fixture.path().join("tools").display(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned())
    );
    let home = tmp.path().join("build-home");
    let config_home = tmp.path().join("build-config");
    let vars = [
        ("TMPDIR", tmp.path().to_str().unwrap()),
        ("HOME", home.to_str().unwrap()),
        ("XDG_CONFIG_HOME", config_home.to_str().unwrap()),
        ("PATH", path_env.as_str()),
        ("BLOG_CONTENT_DIR", "/not/the/content/source"),
        ("OBSIDIAN_AUTH_TOKEN", "test-auth-token"),
        ("OBSIDIAN_VAULT", "Test Vault"),
        ("OBSIDIAN_CONTENT_DIR", path),
        ("OBSIDIAN_EXCLUDED_FOLDERS", excluded_folders),
        ("OBSIDIAN_VAULT_PASSWORD", password),
        ("TEST_EXCLUDED_FOLDERS", excluded_folders),
        ("TEST_FOLDER", folder),
        ("TEST_PASSWORD_ARG", password_arg.as_str()),
        ("TEST_CALLS", calls.to_str().unwrap()),
        ("TEST_FAIL", fail_step),
        ("EXPECTED_SOURCE_HASH", expected_hash),
    ];
    fixture.run("build-obsidian.sh", &vars)
}

#[test]
fn build_obsidian_preserves_sync_and_content_path_cases() {
    let fixture = ScriptFixture::new();
    let hash = source_hash(&fixture);
    install_obsidian_mocks(fixture.path());

    for (name, path, password, excluded, fail_step, want_calls, want_output) in [
        (
            "default",
            "",
            "",
            "",
            "",
            "sync-setup\nsync-config\nsync\n",
            "generator ran",
        ),
        (
            "custom path and password",
            "nested/blog folder",
            "test-vault-password",
            "",
            "",
            "sync-setup\nsync-config\nsync\n",
            "generator ran",
        ),
        (
            "excluded folders",
            "",
            "",
            "Private Notes,Archive/Old Posts",
            "",
            "sync-setup\nsync-config\nsync\n",
            "generator ran",
        ),
        (
            "setup fails",
            "",
            "",
            "",
            "sync-setup",
            "sync-setup\n",
            "Obsidian error: sync-setup failed",
        ),
        (
            "pull-only config fails",
            "",
            "",
            "",
            "sync-config",
            "sync-setup\nsync-config\n",
            "Obsidian error: sync-config failed",
        ),
        (
            "sync fails",
            "",
            "",
            "",
            "sync",
            "sync-setup\nsync-config\nsync\n",
            "Obsidian error: sync failed",
        ),
        (
            "sync times out",
            "",
            "",
            "",
            "timeout",
            "sync-setup\nsync-config\nsync\n",
            "The download limit is 15 minutes",
        ),
        (
            "folder missing",
            "missing",
            "",
            "",
            "",
            "sync-setup\nsync-config\nsync\n",
            "Blog content folder not found",
        ),
        (
            "path traversal",
            "notes/../blog-content",
            "",
            "",
            "",
            "",
            "relative folder within the vault",
        ),
        (
            "absolute path",
            "/blog-content",
            "",
            "",
            "",
            "",
            "relative folder within the vault",
        ),
        (
            "vault root",
            ".",
            "",
            "",
            "",
            "",
            "relative folder within the vault",
        ),
    ] {
        let tmp = TempDir::new("obsidian");
        let output = run_obsidian_case(&fixture, &tmp, path, password, excluded, fail_step, &hash);
        let stdout_stderr = String::from_utf8_lossy(&output.stdout).to_string()
            + &String::from_utf8_lossy(&output.stderr);
        let success = want_output == "generator ran";
        assert_eq!(
            output.status.success(),
            success,
            "{name}: {}",
            stdout_stderr
        );
        assert!(
            stdout_stderr.contains(want_output),
            "{name}: {stdout_stderr}"
        );
        if !success {
            assert!(
                !stdout_stderr.contains("generator ran"),
                "{name}: {stdout_stderr}"
            );
        }
        for step in want_calls.lines() {
            if step != fail_step {
                assert!(
                    stdout_stderr.contains(&format!("Obsidian progress: {step}\n")),
                    "{name}: missing output for {step}: {stdout_stderr}"
                );
            }
        }
        assert!(
            !stdout_stderr.contains("test-auth-token"),
            "{name}: credential leak"
        );
        assert!(
            !stdout_stderr.contains("test-vault-password"),
            "{name}: credential leak"
        );
        assert_eq!(
            fs::read_to_string(tmp.path().join("calls")).unwrap(),
            want_calls,
            "{name}: unexpected sync calls"
        );
        let entries = fs::read_dir(tmp.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(
            entries,
            ["calls"],
            "{name}: temporary vault was not removed"
        );
    }
}

#[test]
fn build_obsidian_rejects_a_stale_rust_generator() {
    let fixture = ScriptFixture::new();
    put_executable(
        fixture.path(),
        "bin/blog-linux-amd64",
        "#!/bin/sh\nprintf 'stale hash\\n'\n",
    );
    let output = fixture.run("build-obsidian.sh", &[]);
    let text = String::from_utf8_lossy(&output.stdout).to_string()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "stale generator was accepted: {text}"
    );
    assert!(
        text.contains("does not match the Rust source"),
        "expected Rust source wording: {text}"
    );
}

fn install_build_mocks(fixture: &ScriptFixture) {
    put_executable(
        fixture.path(),
        "tools/cargo",
        r##"#!/bin/sh
set -eu
printf '%s\n' "$*" > "$MOCK_CARGO_ARGS"
printf '%s\n' "$CARGO_TARGET_DIR" > "$MOCK_CARGO_TARGET_DIR"
printf '%s\n' "$BLOG_SOURCE_HASH" > "$MOCK_SOURCE_HASH"
printf '%s\n' "$RUSTFLAGS" > "$MOCK_RUSTFLAGS"
case "$MOCK_CARGO_MODE" in
missing) exit 0 ;;
failed) exit 19 ;;
esac
target=${CARGO_BUILD_TARGET:-}
target_dir=${CARGO_TARGET_DIR:-$PWD/target}
while [ "$#" -gt 0 ]; do
	case "$1" in
		--target) shift; target=$1 ;;
		--target=*) target=${1#--target=} ;;
		--target-dir) shift; target_dir=$1 ;;
		--target-dir=*) target_dir=${1#--target-dir=} ;;
	esac
	shift
done
out="$target_dir"
[ -z "$target" ] || out="$out/$target"
out="$out/release/blog"
mkdir -p "$(dirname "$out")"
printf '%s\n' 'mock-linux-binary' > "$out"
chmod 755 "$out"
"##,
    );
    let mock_libdir = fixture.path().join("mock-musl-lib");
    put(fixture.path(), "mock-musl-lib/libstd-mock.rlib", "");
    put_executable(
        fixture.path(),
        "tools/rustc",
        &format!(
            "#!/bin/sh\n[ \"$*\" = '--print target-libdir --target x86_64-unknown-linux-musl' ] || exit 1\nif [ \"$MOCK_CARGO_MODE\" = no-target ]; then\n\tprintf '%s\\n' '{}'\nelse\n\tprintf '%s\\n' '{}'\nfi\n",
            fixture.path().join("missing-musl-lib").display(),
            mock_libdir.display(),
        ),
    );
}

fn run_build_linux(fixture: &ScriptFixture, tmp: &TempDir, mode: &str) -> Output {
    let path = format!(
        "{}:{}",
        fixture.path().join("tools").display(),
        std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_owned())
    );
    let target_dir = tmp.path().join("custom-target");
    let args_path = tmp.path().join("cargo-args");
    fixture.run(
        "build-linux.sh",
        &[
            ("PATH", path.as_str()),
            ("CARGO_TARGET_DIR", target_dir.to_str().unwrap()),
            ("MOCK_CARGO_ARGS", args_path.to_str().unwrap()),
            (
                "MOCK_CARGO_TARGET_DIR",
                tmp.path().join("cargo-target-dir").to_str().unwrap(),
            ),
            (
                "MOCK_SOURCE_HASH",
                tmp.path().join("source-hash").to_str().unwrap(),
            ),
            ("MOCK_CARGO_MODE", mode),
            (
                "MOCK_RUSTFLAGS",
                tmp.path().join("rustflags").to_str().unwrap(),
            ),
        ],
    )
}

#[test]
fn build_linux_respects_cargo_target_dir_and_replaces_atomically() {
    let fixture = ScriptFixture::new();
    install_build_mocks(&fixture);
    let tmp = TempDir::new("linux-build");
    let installed = put(fixture.path(), "bin/blog-linux-amd64", "old executable\n");

    let output = run_build_linux(&fixture, &tmp, "success");
    assert!(
        output.status.success(),
        "build-linux failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(&installed).unwrap(),
        "mock-linux-binary\n"
    );
    let args = fs::read_to_string(tmp.path().join("cargo-args")).unwrap();
    assert_eq!(
        args,
        "build --release --locked --target x86_64-unknown-linux-musl\n"
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("rustflags")).unwrap(),
        "-C linker=rust-lld -C linker-flavor=ld.lld -C link-self-contained=yes -C strip=symbols\n"
    );
    let target_dir = tmp.path().join("custom-target");
    assert_eq!(
        fs::read_to_string(tmp.path().join("cargo-target-dir")).unwrap(),
        format!("{}\n", target_dir.display()),
        "the script did not respect CARGO_TARGET_DIR"
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("source-hash")).unwrap(),
        format!("{}\n", source_hash(&fixture)),
        "the script did not pass its source hash to Cargo"
    );
    let bin_entries = fs::read_dir(fixture.path().join("bin"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(bin_entries, ["blog-linux-amd64"]);
    assert!(target_dir
        .join("x86_64-unknown-linux-musl/release/blog")
        .exists());
    assert!(!fixture.path().join("target").exists());
}

#[test]
fn build_linux_reports_a_missing_rust_target() {
    let fixture = ScriptFixture::new();
    install_build_mocks(&fixture);
    let tmp = TempDir::new("linux-no-rust-target");
    let installed = put(fixture.path(), "bin/blog-linux-amd64", "old executable\n");
    let output = run_build_linux(&fixture, &tmp, "no-target");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr)
        .contains("rustup target add x86_64-unknown-linux-musl"));
    assert!(!tmp.path().join("cargo-args").exists());
    assert_eq!(fs::read_to_string(installed).unwrap(), "old executable\n");
}

#[test]
fn build_linux_fails_when_cargo_does_not_create_the_target() {
    let fixture = ScriptFixture::new();
    install_build_mocks(&fixture);
    let tmp = TempDir::new("linux-missing-target");
    let installed = put(fixture.path(), "bin/blog-linux-amd64", "old executable\n");

    let output = run_build_linux(&fixture, &tmp, "missing");
    assert!(!output.status.success(), "missing target was accepted");
    assert_eq!(fs::read_to_string(installed).unwrap(), "old executable\n");
    let entries = fs::read_dir(fixture.path().join("bin"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        ["blog-linux-amd64"],
        "failed build left temporary files"
    );
}
