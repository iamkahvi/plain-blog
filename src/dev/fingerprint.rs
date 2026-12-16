use crate::content;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Return a stable SHA-256 digest for the paths watched by the Go dev server.
pub fn fingerprint(root: &Path) -> Result<String, String> {
    let content_path =
        if std::env::var_os("BLOG_CONTENT_DIR").is_some_and(|value| !value.is_empty()) {
            content::content_dir(root)
        } else {
            go_join(root, &["content"])
        };
    let public_path = go_join(root, &["public"]);
    let layout_path = go_join(root, &["templates", "layout.html"]);
    let config_path = go_join(root, &["site.yaml"]);
    let watched = [
        (&content_path, false),
        (&public_path, true),
        (&layout_path, false),
        (&config_path, false),
    ];
    let mut hasher = Sha256::new();

    for (path, optional) in watched {
        match fs::metadata(path) {
            Ok(_) => {}
            Err(error) if optional && error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(go_error("stat", path, &error)),
        }
        walk(path, &mut hasher)?;
    }

    Ok(format!("{:x}", hasher.finalize()))
}

fn walk(path: &Path, hasher: &mut Sha256) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| go_error("lstat", path, &error))?;
    hash_entry(path, &metadata, hasher);

    if !metadata.file_type().is_dir() {
        return Ok(());
    }

    let entries = fs::read_dir(path).map_err(|error| go_error("open", path, &error))?;
    let mut entries = entries
        .map(|entry| entry.map_err(|error| go_error("readdirent", path, &error)))
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by(|left, right| {
        os_str_bytes(&left.file_name()).cmp(&os_str_bytes(&right.file_name()))
    });

    for entry in entries {
        walk(&clean_path(&path.join(entry.file_name())), hasher)?;
    }
    Ok(())
}

fn hash_entry(path: &Path, metadata: &fs::Metadata, hasher: &mut Sha256) {
    hasher.update(path_bytes(path).as_ref());
    hasher.update([0]);
    hasher.update((metadata.len() as i64).to_string().as_bytes());
    hasher.update([0]);
    hasher.update(modified_unix_nanos(metadata).to_string().as_bytes());
    hasher.update([0]);
    hasher.update(go_mode(metadata).to_string().as_bytes());
    hasher.update(b"\n");
}

fn modified_unix_nanos(metadata: &fs::Metadata) -> i64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata
            .mtime()
            .wrapping_mul(1_000_000_000)
            .wrapping_add(metadata.mtime_nsec())
    }
    #[cfg(not(unix))]
    {
        match metadata.modified() {
            Ok(time) => match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(duration) => duration.as_nanos() as i64,
                Err(error) => -(error.duration().as_nanos() as i64),
            },
            Err(_) => 0,
        }
    }
}

fn go_mode(metadata: &fs::Metadata) -> u32 {
    const MODE_DIR: u32 = 1 << 31;
    const MODE_SYMLINK: u32 = 1 << 27;
    const MODE_DEVICE: u32 = 1 << 26;
    const MODE_NAMED_PIPE: u32 = 1 << 25;
    const MODE_SOCKET: u32 = 1 << 24;
    const MODE_SETUID: u32 = 1 << 23;
    const MODE_SETGID: u32 = 1 << 22;
    const MODE_CHAR_DEVICE: u32 = 1 << 21;
    const MODE_STICKY: u32 = 1 << 20;

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let raw_mode = metadata.mode();
        let mut mode = raw_mode & 0o777;
        if raw_mode & 0o4000 != 0 {
            mode |= MODE_SETUID;
        }
        if raw_mode & 0o2000 != 0 {
            mode |= MODE_SETGID;
        }
        if raw_mode & 0o1000 != 0 {
            mode |= MODE_STICKY;
        }
        match raw_mode & 0o170000 {
            0o040000 => mode |= MODE_DIR,
            0o010000 => mode |= MODE_NAMED_PIPE,
            0o120000 => mode |= MODE_SYMLINK,
            0o140000 => mode |= MODE_SOCKET,
            0o060000 => mode |= MODE_DEVICE,
            0o020000 => mode |= MODE_DEVICE | MODE_CHAR_DEVICE,
            _ => {}
        }
        mode
    }
    #[cfg(not(unix))]
    {
        let mut mode = if metadata.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        if metadata.is_dir() {
            mode |= MODE_DIR;
        } else if metadata.file_type().is_symlink() {
            mode |= MODE_SYMLINK;
        }
        let _ = (
            MODE_DEVICE,
            MODE_NAMED_PIPE,
            MODE_SOCKET,
            MODE_SETUID,
            MODE_SETGID,
            MODE_CHAR_DEVICE,
            MODE_STICKY,
        );
        mode
    }
}

fn go_join(root: &Path, parts: &[&str]) -> PathBuf {
    let mut joined = root.to_path_buf();
    for part in parts {
        joined.push(part);
    }
    clean_path(&joined)
}

fn clean_path(path: &Path) -> PathBuf {
    let absolute = path.is_absolute();
    let mut cleaned = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => cleaned.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if cleaned.file_name().is_some() {
                    cleaned.pop();
                } else if !absolute {
                    cleaned.push("..");
                }
            }
            Component::Normal(_) => cleaned.push(component.as_os_str()),
        }
    }
    if cleaned.as_os_str().is_empty() {
        cleaned.push(".");
    }
    cleaned
}

fn go_error(operation: &str, path: &Path, error: &io::Error) -> String {
    format!("{operation} {}: {}", path.display(), go_error_text(error))
}

fn go_error_text(error: &io::Error) -> Cow<'_, str> {
    let message = match error.kind() {
        io::ErrorKind::NotFound => "no such file or directory",
        io::ErrorKind::PermissionDenied => "permission denied",
        io::ErrorKind::AlreadyExists => "file exists",
        io::ErrorKind::InvalidInput => "invalid argument",
        io::ErrorKind::WouldBlock => "resource temporarily unavailable",
        io::ErrorKind::Interrupted => "interrupted system call",
        io::ErrorKind::IsADirectory => "is a directory",
        io::ErrorKind::NotADirectory => "not a directory",
        io::ErrorKind::Unsupported => "operation not supported",
        _ => return Cow::Owned(error.to_string()),
    };
    Cow::Borrowed(message)
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(path.as_os_str().as_bytes())
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    Cow::Owned(path.to_string_lossy().as_bytes().to_vec())
}

#[cfg(unix)]
fn os_str_bytes(value: &std::ffi::OsStr) -> Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    Cow::Borrowed(value.as_bytes())
}

#[cfg(not(unix))]
fn os_str_bytes(value: &std::ffi::OsStr) -> Cow<'_, [u8]> {
    Cow::Owned(value.to_string_lossy().as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TREE: AtomicUsize = AtomicUsize::new(0);

    struct TestTree(PathBuf);

    impl TestTree {
        fn new() -> Self {
            let id = NEXT_TREE.fetch_add(1, Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("go-blog-fingerprint-{}-{id}", std::process::id()));
            fs::create_dir(&path).expect("create test root");
            Self(path)
        }

        fn root(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup_tree() -> Option<TestTree> {
        if env::var_os("BLOG_CONTENT_DIR").is_some_and(|value| !value.is_empty()) {
            return None;
        }
        let tree = TestTree::new();
        fs::create_dir_all(content::content_dir(tree.root())).expect("create content directory");
        fs::create_dir_all(tree.root().join("templates")).expect("create templates directory");
        fs::write(tree.root().join("templates/layout.html"), b"layout").expect("write layout");
        fs::write(tree.root().join("site.yaml"), b"domain: example.test\n")
            .expect("write site config");
        Some(tree)
    }

    fn expected_entry(hasher: &mut Sha256, path: &Path) {
        let metadata = fs::symlink_metadata(path).expect("read expected metadata");
        let line = format!(
            "{}\0{}\0{}\0{}\n",
            path.display(),
            metadata.len() as i64,
            modified_unix_nanos(&metadata),
            go_mode(&metadata)
        );
        hasher.update(line.as_bytes());
    }

    #[test]
    fn hashes_exact_paths_metadata_order_and_sha256() {
        let Some(tree) = setup_tree() else {
            return;
        };
        let content_dir = content::content_dir(tree.root());
        fs::write(content_dir.join("z.md"), b"z").expect("write z file");
        fs::write(content_dir.join("a.md"), b"a").expect("write a file");

        let actual = fingerprint(tree.root()).expect("fingerprint fixture");
        let mut expected = Sha256::new();
        expected_entry(&mut expected, &content_dir);
        expected_entry(&mut expected, &content_dir.join("a.md"));
        expected_entry(&mut expected, &content_dir.join("z.md"));
        expected_entry(&mut expected, &tree.root().join("templates/layout.html"));
        expected_entry(&mut expected, &tree.root().join("site.yaml"));
        assert_eq!(actual, format!("{:x}", expected.finalize()));
        assert_eq!(actual.len(), 64);
        assert!(actual
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    }

    #[test]
    fn detects_file_additions_changes_and_deletions() {
        let Some(tree) = setup_tree() else {
            return;
        };
        let content_dir = content::content_dir(tree.root());
        let before = fingerprint(tree.root()).expect("fingerprint before change");
        let file = content_dir.join("change.md");
        fs::write(&file, b"x").expect("add file");
        let added = fingerprint(tree.root()).expect("fingerprint addition");
        fs::write(&file, b"changed size").expect("edit file");
        let changed = fingerprint(tree.root()).expect("fingerprint edit");
        fs::remove_file(&file).expect("delete file");
        let deleted = fingerprint(tree.root()).expect("fingerprint deletion");

        assert_ne!(before, added);
        assert_ne!(added, changed);
        assert_ne!(changed, deleted);
    }

    #[test]
    fn skips_a_missing_public_path_and_tracks_it_when_present() {
        let Some(tree) = setup_tree() else {
            return;
        };
        let absent = fingerprint(tree.root()).expect("missing public path is optional");
        let public = tree.root().join("public");
        fs::create_dir(&public).expect("create public directory");
        fs::write(public.join("asset.txt"), b"asset").expect("write public asset");
        let present = fingerprint(tree.root()).expect("fingerprint public path");
        assert_ne!(absent, present);
    }

    #[cfg(unix)]
    #[test]
    fn tracks_mode_metadata_and_does_not_follow_symlinks() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let Some(tree) = setup_tree() else {
            return;
        };
        let content_dir = content::content_dir(tree.root());
        let file = content_dir.join("mode.md");
        fs::write(&file, b"same").expect("write metadata test file");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).expect("set first mode");
        let first_mode = fingerprint(tree.root()).expect("fingerprint first mode");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).expect("set second mode");
        let second_mode = fingerprint(tree.root()).expect("fingerprint second mode");
        assert_eq!(
            go_mode(&fs::metadata(&file).expect("read file mode")),
            0o640
        );
        assert_ne!(first_mode, second_mode);

        let target = tree.root().join("outside");
        fs::create_dir(&target).expect("create symlink target");
        fs::write(target.join("hidden.txt"), b"one").expect("write symlink target file");
        let public = tree.root().join("public");
        fs::create_dir(&public).expect("create public directory");
        let link = public.join("link");
        symlink(&target, &link).expect("create directory symlink");
        let link_metadata = fs::symlink_metadata(&link).expect("read symlink metadata");
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            go_mode(&link_metadata),
            (1 << 27) | (link_metadata.mode() & 0o777)
        );
        let through_link = fingerprint(tree.root()).expect("fingerprint symlink");
        fs::write(target.join("hidden.txt"), b"target changed size").expect("edit symlink target");
        let after_target_edit = fingerprint(tree.root()).expect("fingerprint after target edit");
        assert_eq!(through_link, after_target_edit);
    }

    #[test]
    fn reports_errors_for_required_paths() {
        let Some(tree) = setup_tree() else {
            return;
        };
        let content_dir = content::content_dir(tree.root());
        fs::remove_dir_all(&content_dir).expect("remove required content directory");
        let error = fingerprint(tree.root()).expect_err("missing content path must fail");
        assert!(error.contains(&content_dir.display().to_string()));
        assert!(error.contains("no such file or directory"));
    }
}
