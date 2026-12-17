use serde::Deserialize;
use std::fs;
use std::path::Path;

/// Read and validate the site domain from `site.yaml` under `root`.
pub fn site_domain(root: impl AsRef<Path>) -> Result<String, String> {
    let file = root.as_ref().join("site.yaml");
    let source = fs::read_to_string(&file)
        .map_err(|error| format!("read site config {}: {error}", file.display()))?;
    let config: SiteConfig = serde_yaml::from_str::<Option<SiteConfig>>(&source)
        .map_err(|error| format!("parse site config {}: {error}", file.display()))?
        .unwrap_or_default();
    let domain = config.domain;

    if domain.is_empty() || domain.len() > 253 || !valid_domain(&domain) {
        return Err(format!("{}: invalid domain {domain:?}", file.display()));
    }
    Ok(domain)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SiteConfig {
    domain: String,
}

fn valid_domain(domain: &str) -> bool {
    domain.split('.').all(valid_label)
}

fn valid_label(label: &str) -> bool {
    // Go's case-insensitive ASCII character class also accepts these case folds.
    let alphanumeric =
        |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '\u{017f}' | '\u{212a}');
    let mut chars = label.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let last = label.chars().next_back().unwrap();
    label.chars().count() <= 63
        && alphanumeric(first)
        && alphanumeric(last)
        && chars.all(|ch| alphanumeric(ch) || ch == '-')
}

/// Keep this helper for callers that include values in error messages.
pub(crate) fn go_quote(value: &str) -> String {
    format!("{value:?}")
}

#[cfg(test)]
mod tests {
    use super::site_domain;
    use std::fs;

    #[test]
    fn reads_and_validates_domain() {
        let root = std::env::temp_dir().join(format!("site-domain-test-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("site.yaml"), "domain: blog.example.org\n").unwrap();
        assert_eq!(site_domain(&root).unwrap(), "blog.example.org");
        fs::write(root.join("site.yaml"), "domain: K.ſ\n").unwrap();
        assert_eq!(site_domain(&root).unwrap(), "K.ſ");

        for yaml in [
            "{}",
            "domain: ''",
            "domain: example..org",
            "domain: -bad.org",
            "domain: café.example",
            "domain: [not, a, scalar]",
        ] {
            fs::write(root.join("site.yaml"), yaml).unwrap();
            assert!(site_domain(&root).is_err(), "accepted {yaml:?}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reports_parse_errors_without_rewriting_them() {
        let root = std::env::temp_dir().join(format!("site-domain-parse-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("site.yaml"), "domain: [broken\n").unwrap();
        let error = site_domain(&root).unwrap_err();
        assert!(error.contains("parse site config"));
        assert!(error.contains("site.yaml"));
        fs::remove_dir_all(root).unwrap();
    }
}
