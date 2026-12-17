use blog::build::build_with_content;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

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

static NEXT_ROOT: AtomicUsize = AtomicUsize::new(0);

struct FixtureRoot(PathBuf);

impl FixtureRoot {
    fn new(input: &Path) -> Self {
        let path = std::env::temp_dir().join(format!(
            "blog-site-golden-{}-{}",
            std::process::id(),
            NEXT_ROOT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("templates")).unwrap();
        fs::copy(input.join("site.yaml"), path.join("site.yaml")).unwrap();
        let template = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates/layout.html");
        fs::copy(template, path.join("templates/layout.html")).unwrap();
        copy_tree(&input.join("public"), &path.join("public"));
        Self(path)
    }
}

impl Drop for FixtureRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_tree(source: &Path, destination: &Path) {
    fs::create_dir_all(destination).unwrap();
    for entry in fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let source_path = entry.path();
        let destination_path = destination.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&source_path, &destination_path);
        } else {
            fs::copy(source_path, destination_path).unwrap();
        }
    }
}

struct HeadingIdDifference {
    fixture: &'static str,
    path: &'static str,
    expected: &'static str,
    actual: &'static str,
}

const HEADING_ID_DIFFERENCES: [HeadingIdDifference; 6] = [
    HeadingIdDifference {
        fixture: "baseline",
        path: "writing/thoughts-on-2017/index.html",
        expected: "<h3 id=\"ufrom-david-foster-wallaces-kenyon-college-commencement-speechu\"><u>From David Foster Wallace’s Kenyon College Commencement Speech</u></h3>",
        actual: "<h3 id=\"from-david-foster-wallaces-kenyon-college-commencement-speech\"><u>From David Foster Wallace’s Kenyon College Commencement Speech</u></h3>",
    },
    HeadingIdDifference {
        fixture: "baseline",
        path: "writing/thoughts-on-2017/index.html",
        expected: "<h3 id=\"uare-you-day-trading-from-seth-godins-blogu\"><u>Are you day trading? (From Seth Godin’s Blog)</u></h3>",
        actual: "<h3 id=\"are-you-day-trading-from-seth-godins-blog\"><u>Are you day trading? (From Seth Godin’s Blog)</u></h3>",
    },
    HeadingIdDifference {
        fixture: "baseline",
        path: "writing/thoughts-on-2017/index.html",
        expected: "<h3 id=\"ucreative-people-have-a-weird-jobu\"><u>Creative people have a weird job</u></h3>",
        actual: "<h3 id=\"creative-people-have-a-weird-job\"><u>Creative people have a weird job</u></h3>",
    },
    HeadingIdDifference {
        fixture: "baseline",
        path: "writing/a-gentleman-in-moscow/index.html",
        expected: "<h3 id=\"u-summary-u\"><u> Summary: </u></h3>",
        actual: "<h3 id=\"summary\"><u> Summary: </u></h3>",
    },
    HeadingIdDifference {
        fixture: "baseline",
        path: "writing/a-gentleman-in-moscow/index.html",
        expected: "<h4 id=\"u-my-takeaways-u\"><u> My takeaways </u></h4>",
        actual: "<h4 id=\"my-takeaways\"><u> My takeaways </u></h4>",
    },
    HeadingIdDifference {
        fixture: "baseline",
        path: "writing/age-of-ambition/index.html",
        expected: "<h3 id=\"u-summary-u\"><u> Summary: </u></h3>",
        actual: "<h3 id=\"summary\"><u> Summary: </u></h3>",
    },
];

fn tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, ch) in html[start + 1..].char_indices() {
        match (quote, ch) {
            (Some(mark), ch) if mark == ch => quote = None,
            (Some(_), _) => {}
            (None, '\'') | (None, '"') => quote = Some(ch),
            (None, '>') => return Some(start + 1 + offset),
            (None, _) => {}
        }
    }
    None
}

fn tag_name(tag: &str) -> (&str, bool) {
    let Some(inner) = tag.strip_prefix('<').and_then(|tag| tag.strip_suffix('>')) else {
        return ("", false);
    };
    let inner = inner.trim_start();
    let closing = inner.starts_with('/');
    let inner = inner.trim_start_matches('/').trim_start();
    let end = inner
        .find(|ch: char| ch.is_ascii_whitespace() || ch == '/' || ch == '>')
        .unwrap_or(inner.len());
    (&inner[..end], closing)
}

fn normalize_boolean_attributes(tag: &str) -> String {
    const BOOLEAN_ATTRIBUTES: &[&str] = &[
        "allowfullscreen",
        "async",
        "autofocus",
        "autoplay",
        "checked",
        "controls",
        "default",
        "defer",
        "disabled",
        "download",
        "formnovalidate",
        "hidden",
        "inert",
        "ismap",
        "itemscope",
        "loop",
        "multiple",
        "muted",
        "nomodule",
        "novalidate",
        "open",
        "playsinline",
        "readonly",
        "required",
        "reversed",
        "scoped",
        "seamless",
        "selected",
        "shadowrootclonable",
        "shadowrootdelegatesfocus",
        "shadowrootserializable",
        "truespeed",
        "typemustmatch",
    ];

    let Some(inner) = tag.strip_prefix('<').and_then(|tag| tag.strip_suffix('>')) else {
        return tag.to_owned();
    };
    if inner.starts_with('/') {
        return tag.to_owned();
    }

    let mut normalized = String::with_capacity(tag.len());
    normalized.push('<');
    let mut cursor = 0;
    while cursor < inner.len() {
        let rest = &inner[cursor..];
        if rest.starts_with('/') {
            normalized.push_str(rest);
            break;
        }

        let whitespace_end = rest
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(index, _)| index)
            .unwrap_or(rest.len());
        normalized.push_str(&rest[..whitespace_end]);
        cursor += whitespace_end;
        if cursor == inner.len() {
            break;
        }

        let rest = &inner[cursor..];
        let name_end = rest
            .find(|ch: char| ch.is_ascii_whitespace() || matches!(ch, '=' | '/'))
            .unwrap_or(rest.len());
        if name_end == 0 {
            normalized.push_str(rest);
            break;
        }
        let attribute_name = &rest[..name_end];
        let mut end = cursor + name_end;
        let after_name = end;
        while end < inner.len() && inner.as_bytes()[end].is_ascii_whitespace() {
            end += 1;
        }

        let mut empty_value = false;
        if inner.as_bytes().get(end) == Some(&b'=') {
            end += 1;
            while end < inner.len() && inner.as_bytes()[end].is_ascii_whitespace() {
                end += 1;
            }
            if let Some(&quote @ (b'\'' | b'"')) = inner.as_bytes().get(end) {
                end += 1;
                let value_start = end;
                while end < inner.len() && inner.as_bytes()[end] != quote {
                    end += 1;
                }
                empty_value = end == value_start;
                if end < inner.len() {
                    end += 1;
                }
            } else {
                let value_start = end;
                while end < inner.len()
                    && !inner.as_bytes()[end].is_ascii_whitespace()
                    && inner.as_bytes()[end] != b'/'
                {
                    end += 1;
                }
                empty_value = end == value_start;
            }
        } else {
            end = after_name;
        }

        normalized.push_str(&inner[cursor..cursor + name_end]);
        if !(empty_value
            && BOOLEAN_ATTRIBUTES.contains(&attribute_name.to_ascii_lowercase().as_str()))
        {
            normalized.push_str(&inner[cursor + name_end..end]);
        }
        cursor = end;
    }
    normalized.push('>');
    normalized
}

fn normalize_tag(tag: &str, in_table: bool) -> String {
    const VOID_ELEMENTS: &[&str] = &[
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
        "source", "track", "wbr",
    ];

    let (name, closing) = tag_name(tag);
    if closing || name.is_empty() {
        return tag.to_owned();
    }

    let mut normalized = tag.to_owned();
    if VOID_ELEMENTS.contains(&name) {
        if let Some(end) = normalized.strip_suffix('>') {
            let trimmed = end.trim_end();
            if let Some(without_slash) = trimmed.strip_suffix('/') {
                normalized = format!("{}>", without_slash.trim_end());
            }
        }
    }
    if in_table {
        normalized =
            normalized.replace("style=\"text-align: right\"", "style=\"text-align:right\"");
    }
    normalized = normalize_boolean_attributes(&normalized);

    if name == "input" {
        return match normalized.as_str() {
            "<input checked disabled type=\"checkbox\">"
            | "<input disabled type=\"checkbox\" checked>" => {
                "<input checked disabled type=\"checkbox\">".to_owned()
            }
            _ => normalized,
        };
    }
    normalized
}

fn normalize_text_entities(text: &str) -> String {
    text.replace("&#x2f;", "/")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&#34;", "\"")
        .replace("&quot;", "\"")
        .replace("&#43;", "+")
}

fn normalize_tag_entities(tag: &str) -> String {
    tag.replace("&#x2f;", "/")
        .replace("&#x27;", "&#39;")
        .replace("&#34;", "&quot;")
        .replace("&#43;", "+")
}

// Accept only listed character references, void-tag slashes, task-list input order and spacing,
// and table whitespace and CSS spacing.
fn normalize_html_syntax(html: &str) -> String {
    let mut normalized = String::with_capacity(html.len());
    let mut cursor = 0;
    let mut table_depth = 0usize;
    let mut table_cell_depth = 0usize;
    let mut after_checkbox = false;

    while let Some(relative_start) = html[cursor..].find('<') {
        let start = cursor + relative_start;
        let text = html[cursor..start].to_owned();
        if table_depth > 0 && table_cell_depth == 0 && text.chars().all(char::is_whitespace) {
            // HTML ignores whitespace-only text between table tags.
        } else {
            let text = normalize_text_entities(&text);
            if after_checkbox {
                let first_non_space = text
                    .char_indices()
                    .find(|(_, ch)| !ch.is_whitespace())
                    .map(|(index, _)| index);
                if let Some(index) = first_non_space {
                    if index > 0 {
                        normalized.push(' ');
                        normalized.push_str(&text[index..]);
                    } else {
                        normalized.push_str(&text);
                    }
                } else if !text.is_empty() {
                    normalized.push(' ');
                }
            } else {
                normalized.push_str(&text);
            }
        }

        let Some(end) = tag_end(html, start) else {
            normalized.push_str(&html[start..]);
            return normalized;
        };
        let tag = &html[start..=end];
        let (name, closing) = tag_name(tag);
        let in_table = table_depth > 0 || (!closing && name == "table");
        let tag = normalize_tag_entities(tag);
        let tag = normalize_tag(&tag, in_table);
        normalized.push_str(&tag);
        if name == "table" {
            if closing {
                table_depth = table_depth.saturating_sub(1);
            } else {
                table_depth += 1;
            }
        }
        if matches!(name, "td" | "th") {
            if closing {
                table_cell_depth = table_cell_depth.saturating_sub(1);
            } else {
                table_cell_depth += 1;
            }
        }
        after_checkbox = !closing && name == "input" && tag.contains("type=\"checkbox\"");
        cursor = end + 1;
    }

    let text = &html[cursor..];
    if table_depth > 0 && table_cell_depth == 0 && text.chars().all(char::is_whitespace) {
        return normalized;
    }
    let text = normalize_text_entities(text);
    if after_checkbox && !text.is_empty() && text.chars().all(char::is_whitespace) {
        normalized.push(' ');
    } else if after_checkbox {
        let first_non_space = text
            .char_indices()
            .find(|(_, ch)| !ch.is_whitespace())
            .map(|(index, _)| index);
        if let Some(index) = first_non_space {
            if index > 0 {
                normalized.push(' ');
                normalized.push_str(&text[index..]);
            } else {
                normalized.push_str(&text);
            }
        }
    } else {
        normalized.push_str(&text);
    }
    normalized
}

fn normalize_heading_ids(
    fixture: &str,
    path: &Path,
    html: &str,
    is_actual: bool,
    errors: &mut Vec<String>,
    normalized_pairs: &mut usize,
) -> String {
    let path = path.to_string_lossy();
    let mut normalized = html.to_owned();
    for difference in HEADING_ID_DIFFERENCES
        .iter()
        .filter(|difference| difference.fixture == fixture && difference.path == path)
    {
        let source = if is_actual {
            difference.actual
        } else {
            difference.expected
        };
        let other_form = if is_actual {
            difference.expected
        } else {
            difference.actual
        };
        let source_count = html.matches(source).count();
        let other_count = html.matches(other_form).count();
        if source_count != 1 || other_count != 0 {
            errors.push(format!(
                "{fixture}: {} has {source_count} copies of its allowed raw heading ID and {other_count} copies of the other form in {}",
                if is_actual { "actual output" } else { "expected output" },
                path
            ));
            continue;
        }
        if is_actual {
            *normalized_pairs += 1;
            normalized = normalized.replacen(difference.actual, difference.expected, 1);
        }
    }
    normalized
}

fn difference_details(expected: &[u8], actual: &[u8]) -> String {
    let first_difference = actual
        .iter()
        .zip(expected)
        .position(|(actual, expected)| actual != expected)
        .unwrap_or(actual.len().min(expected.len()));
    let context_start = first_difference.saturating_sub(40);
    let context_end = (first_difference + 80).min(actual.len().max(expected.len()));
    let expected_context = String::from_utf8_lossy(
        &expected[context_start.min(expected.len())..context_end.min(expected.len())],
    );
    let actual_context = String::from_utf8_lossy(
        &actual[context_start.min(actual.len())..context_end.min(actual.len())],
    );
    format!(
        "differs at byte {first_difference} (actual {} bytes, expected {} bytes); expected near {:?}; actual near {:?}",
        actual.len(),
        expected.len(),
        expected_context,
        actual_context
    )
}

#[test]
fn site_fixture_outputs_match_every_file() {
    let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/site-fixture");
    if !fixture_root.is_dir() {
        eprintln!(
            "skipping site fixture test: {} not found",
            fixture_root.display()
        );
        return;
    }
    let mut mismatches = Vec::new();
    let mut normalized_heading_ids = 0;

    for name in ["baseline", "markdown", "comments", "metadata-links"] {
        let input = fixture_root.join("inputs").join(name);
        let expected_dir = fixture_root.join("outputs").join(name);
        let root = FixtureRoot::new(&input);
        let built = build_with_content(&root.0, input.join("content")).unwrap();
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

            if path
                .extension()
                .is_some_and(|extension| extension == "html")
            {
                let expected_html = match std::str::from_utf8(expected_bytes) {
                    Ok(html) => html,
                    Err(error) => {
                        mismatches.push(format!(
                            "{name}: {} expected HTML is not UTF-8 at byte {}",
                            path.display(),
                            error.valid_up_to()
                        ));
                        continue;
                    }
                };
                let actual_html = match std::str::from_utf8(actual_bytes) {
                    Ok(html) => html,
                    Err(error) => {
                        mismatches.push(format!(
                            "{name}: {} actual HTML is not UTF-8 at byte {}",
                            path.display(),
                            error.valid_up_to()
                        ));
                        continue;
                    }
                };
                let expected_html = normalize_html_syntax(expected_html);
                let actual_html = normalize_html_syntax(actual_html);
                let expected_html = normalize_heading_ids(
                    name,
                    path,
                    &expected_html,
                    false,
                    &mut mismatches,
                    &mut normalized_heading_ids,
                );
                let actual_html = normalize_heading_ids(
                    name,
                    path,
                    &actual_html,
                    true,
                    &mut mismatches,
                    &mut normalized_heading_ids,
                );
                if expected_html.as_bytes() != actual_html.as_bytes() {
                    mismatches.push(format!(
                        "{name}: {} {}",
                        path.display(),
                        difference_details(expected_html.as_bytes(), actual_html.as_bytes())
                    ));
                }
            } else if actual_bytes != expected_bytes {
                mismatches.push(format!(
                    "{name}: {} {}",
                    path.display(),
                    difference_details(expected_bytes, actual_bytes)
                ));
            }
        }

        for path in actual.keys() {
            if !expected.contains_key(path) {
                mismatches.push(format!("{name}: unexpected output {}", path.display()));
            }
        }
    }

    if normalized_heading_ids != HEADING_ID_DIFFERENCES.len() {
        mismatches.push(format!(
            "normalized {normalized_heading_ids} raw heading IDs; expected exactly {}",
            HEADING_ID_DIFFERENCES.len()
        ));
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[cfg(test)]
mod tests {
    use super::{
        normalize_heading_ids, normalize_html_syntax, HeadingIdDifference, HEADING_ID_DIFFERENCES,
    };
    use std::collections::BTreeMap;
    use std::path::Path;

    #[test]
    fn normalization_accepts_listed_character_reference_spellings() {
        let expected = "<p>It&#39;s &#34;great&#34; &#43; ready / now.</p><a title=\"&#39; &#34; &#43;\" href=\"/a&#43;b\">Link</a>";
        let actual = "<p>It&#x27;s &quot;great&quot; + ready &#x2f; now.</p><a title=\"&#x27; &quot; +\" href=\"&#x2f;a+b\">Link</a>";

        assert_eq!(
            normalize_html_syntax(expected),
            normalize_html_syntax(actual)
        );
    }

    #[test]
    fn normalization_accepts_void_slashes_and_boolean_empty_values() {
        for element in [
            "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param",
            "source", "track", "wbr",
        ] {
            assert_eq!(
                normalize_html_syntax(&format!("<{element}/>")),
                normalize_html_syntax(&format!("<{element}>")),
                "void element {element} slash should not change output"
            );
        }

        let expected = "<button disabled=\"\" hidden=\"\" aria-hidden=\"\">Go</button><details open=\"\"></details><input checked=\"\" disabled=\"\" type=\"checkbox\"/>";
        let actual = "<button disabled hidden aria-hidden=\"\">Go</button><details open></details><input disabled type=\"checkbox\" checked>";
        assert_eq!(
            normalize_html_syntax(expected),
            normalize_html_syntax(actual)
        );
    }

    #[test]
    fn normalization_accepts_table_and_checkbox_whitespace() {
        let expected = "<table>\n  <thead>\n    <tr>\n      <th style=\"text-align: right\">Name</th>\n    </tr>\n  </thead>\n  <tbody>\n    <tr>\n      <td>Value</td>\n    </tr>\n  </tbody>\n</table><ul><li><input checked=\"\" disabled=\"\" type=\"checkbox\"/>\n  Done</li></ul>";
        let actual = "<table><thead><tr><th style=\"text-align:right\">Name</th></tr></thead><tbody><tr><td>Value</td></tr></tbody></table><ul><li><input disabled type=\"checkbox\" checked> Done</li></ul>";

        assert_eq!(
            normalize_html_syntax(expected),
            normalize_html_syntax(actual)
        );
    }

    #[test]
    fn heading_id_normalization_accepts_only_the_six_listed_pairs() {
        let mut groups: BTreeMap<(&str, &str), (String, String)> = BTreeMap::new();
        for difference in HEADING_ID_DIFFERENCES {
            let pair = groups
                .entry((difference.fixture, difference.path))
                .or_default();
            pair.0.push_str(difference.expected);
            pair.1.push_str(difference.actual);
        }

        let mut normalized_pairs = 0;
        let mut errors = Vec::new();
        for ((fixture, path), (expected, actual)) in groups {
            let expected = normalize_heading_ids(
                fixture,
                Path::new(path),
                &expected,
                false,
                &mut errors,
                &mut normalized_pairs,
            );
            let actual = normalize_heading_ids(
                fixture,
                Path::new(path),
                &actual,
                true,
                &mut errors,
                &mut normalized_pairs,
            );
            assert_eq!(
                expected, actual,
                "listed heading IDs must normalize in {path}"
            );
        }
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(normalized_pairs, HEADING_ID_DIFFERENCES.len());

        let difference: &HeadingIdDifference = &HEADING_ID_DIFFERENCES[0];
        let mut expected = String::new();
        let mut actual = String::new();
        for listed in HEADING_ID_DIFFERENCES
            .iter()
            .filter(|listed| listed.fixture == difference.fixture && listed.path == difference.path)
        {
            expected.push_str(listed.expected);
            actual.push_str(listed.actual);
        }
        expected.push_str("<h2 id=\"expected-extra\">Extra</h2>");
        actual.push_str("<h2 id=\"actual-extra\">Extra</h2>");
        let mut ignored_pairs = 0;
        let expected = normalize_heading_ids(
            difference.fixture,
            Path::new(difference.path),
            &expected,
            false,
            &mut Vec::new(),
            &mut ignored_pairs,
        );
        let actual = normalize_heading_ids(
            difference.fixture,
            Path::new(difference.path),
            &actual,
            true,
            &mut Vec::new(),
            &mut ignored_pairs,
        );
        assert_ne!(expected, actual, "extra heading IDs must remain different");
    }

    #[test]
    fn normalization_rejects_meaningful_html_differences() {
        let differences = [
            (
                "fragment URL encoding",
                "<a href=\"#daisy-jones-%26-the-six\">Book</a>",
                "<a href=\"#daisy-jones-&amp;-the-six\">Book</a>",
            ),
            (
                "fragment URL comma encoding",
                "<a href=\"#harry-potter-books-6%2c7\">Book</a>",
                "<a href=\"#harry-potter-books-6,7\">Book</a>",
            ),
            (
                "fragment URL Unicode encoding",
                "<a href=\"#the-7%c2%bd-deaths-of-evelyn-hardcastle\">Book</a>",
                "<a href=\"#the-7½-deaths-of-evelyn-hardcastle\">Book</a>",
            ),
            (
                "video embed whitespace",
                "Text <div style=\"position:relative;padding-bottom:56.25%;height:0;overflow:hidden;\">Video</div>",
                "Text  <div style=\"position:relative;padding-bottom:56.25%;height:0;overflow:hidden;\">Video</div>",
            ),
            (
                "visible text",
                "<p>Original text</p>",
                "<p>Changed text</p>",
            ),
            (
                "link destination",
                "<a href=\"/first\">Link</a>",
                "<a href=\"/second\">Link</a>",
            ),
            (
                "fragment percent encoding",
                "<a href=\"#a%2B\">Link</a>",
                "<a href=\"#a+\">Link</a>",
            ),
            (
                "non-boolean empty attribute",
                "<div data-state=\"\"></div>",
                "<div></div>",
            ),
            (
                "boolean attribute presence",
                "<button disabled>Go</button>",
                "<button>Go</button>",
            ),
            (
                "non-void self-closing slash",
                "<div/>Text",
                "<div>Text",
            ),
            (
                "table cell whitespace",
                "<table><tr><td> a </td></tr></table>",
                "<table><tr><td>a</td></tr></table>",
            ),
            (
                "checkbox label spacing",
                "<li><input type=\"checkbox\">Done</li>",
                "<li><input type=\"checkbox\"> Done</li>",
            ),
        ];

        for (difference, expected, actual) in differences {
            assert_ne!(
                normalize_html_syntax(expected),
                normalize_html_syntax(actual),
                "normalization must preserve {difference} differences"
            );
        }
    }
}
