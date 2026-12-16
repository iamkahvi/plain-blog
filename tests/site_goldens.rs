use blog::build::build_with_content;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn files_under(root: &Path, directory: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(directory).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            files_under(root, &path, files);
        } else {
            files.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                fs::read(&path).unwrap(),
            );
        }
    }
}

#[test]
fn site_fixture_outputs_match_every_file_byte_for_byte() {
    let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/site-fixture");
    let mut mismatches = Vec::new();
    for name in ["baseline", "markdown", "comments", "metadata-links"] {
        let input = fixture_root.join("inputs").join(name);
        let expected_dir = fixture_root.join("outputs").join(name);
        let built = build_with_content(&input, input.join("content")).unwrap();
        let actual: BTreeMap<_, _> = built
            .into_iter()
            .map(|(url, bytes)| {
                let mut name = url.trim_start_matches('/').to_owned();
                if url.ends_with('/') {
                    name.push_str("index.html");
                }
                (PathBuf::from(name), bytes)
            })
            .collect();
        let mut expected = BTreeMap::new();
        files_under(&expected_dir, &expected_dir, &mut expected);
        for (path, expected_bytes) in &expected {
            let Some(actual_bytes) = actual.get(path) else {
                mismatches.push(format!("{name}: missing output {}", path.display()));
                continue;
            };
            let first_difference = actual_bytes
                .iter()
                .zip(expected_bytes)
                .position(|(a, b)| a != b)
                .unwrap_or(actual_bytes.len().min(expected_bytes.len()));
            if actual_bytes != expected_bytes {
                mismatches.push(format!(
                    "{name}: {} differs at byte {first_difference} (actual {} bytes, expected {} bytes)",
                    path.display(),
                    actual_bytes.len(),
                    expected_bytes.len()
                ));
            }
        }
        for path in actual.keys() {
            if !expected.contains_key(path) {
                mismatches.push(format!("{name}: unexpected output {}", path.display()));
            }
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}
