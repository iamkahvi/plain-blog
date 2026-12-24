use crate::markdown::render_markdown;
use chrono::NaiveDate;
use glob::{glob_with, MatchOptions};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// Front matter and rendered body for a page, post, newsletter, or book.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Article {
    #[serde(deserialize_with = "null_as_empty")]
    pub title: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub description: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub date: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub url: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub substack: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub author: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub permalink: String,
    #[serde(deserialize_with = "null_as_empty")]
    pub render: String,
    pub published: Option<bool>,
    #[serde(deserialize_with = "null_as_empty")]
    pub body: String,
}

/// Obsidian writes an empty property as null, so read null as an empty string.
fn null_as_empty<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct YearGroup {
    pub year: String,
    pub articles: Vec<Article>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Book {
    #[serde(flatten)]
    pub article: Article,
    pub id: String,
}

impl Deref for Book {
    type Target = Article;

    fn deref(&self) -> &Self::Target {
        &self.article
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BookYear {
    pub year: String,
    pub books: Vec<Book>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct NavLink {
    pub title: String,
    pub url: String,
}

/// The page type, which the layout reads as a lowercase string.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PageKind {
    Home,
    Writing,
    Books,
    Article,
    #[default]
    Page,
}

/// The metadata rules for a content file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    /// A page with an optional date.
    Page,
    /// A post, newsletter, or book, which must have a valid date.
    Dated,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Page {
    pub title: String,
    pub kind: PageKind,
    pub site_title: String,
    pub writing_url: String,
    pub description: String,
    pub canonical: String,
    pub nav: Vec<NavLink>,
    pub article: Article,
    pub previous: Option<Article>,
    pub next: Option<Article>,
    pub years: Vec<YearGroup>,
    pub book_years: Vec<BookYear>,
}

/// Return the configured content directory, or `<root>/content` by default.
pub fn content_dir(root: impl AsRef<Path>) -> PathBuf {
    match env::var_os("BLOG_CONTENT_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => root.as_ref().join("content"),
    }
}

/// Read YAML front matter and return the exact bytes after its closing delimiter.
pub fn read_content(file: impl AsRef<Path>) -> Result<(Article, Vec<u8>), String> {
    let file = file.as_ref();
    let data = fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    let first_newline = data
        .iter()
        .position(|byte| *byte == b'\n')
        .ok_or_else(|| missing_front_matter(file))?;
    if trim_line_cr(&data[..first_newline]) != b"---" {
        return Err(missing_front_matter(file));
    }

    let mut line_start = first_newline + 1;
    while line_start < data.len() {
        let Some(relative_end) = data[line_start..].iter().position(|byte| *byte == b'\n') else {
            break;
        };
        let line_end = line_start + relative_end;
        if trim_line_cr(&data[line_start..line_end]) == b"---" {
            let yaml =
                std::str::from_utf8(&data[first_newline + 1..line_start]).map_err(|error| {
                    format!("{}: front matter is not UTF-8: {error}", file.display())
                })?;
            let article = serde_saphyr::from_str::<Option<Article>>(yaml)
                .map_err(|error| {
                    format!(
                        "{}: invalid front matter YAML: {}",
                        file.display(),
                        error.without_snippet()
                    )
                })?
                .unwrap_or_default();
            return Ok((article, data[line_end + 1..].to_vec()));
        }
        line_start = line_end + 1;
    }
    Err(missing_front_matter(file))
}

fn trim_line_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

fn missing_front_matter(file: &Path) -> String {
    format!("{}: missing YAML front matter", file.display())
}

/// Read an article, check its required metadata, strip comments, and render Markdown.
pub fn read_article(
    file: impl AsRef<Path>,
    url: impl AsRef<str>,
    kind: ContentKind,
) -> Result<Article, String> {
    let file = file.as_ref();
    let (mut article, body) = read_content(file)?;
    if article.title.is_empty() {
        return Err(format!("{}: missing title", file.display()));
    }
    if kind == ContentKind::Dated && !valid_date(&article.date) {
        return Err(format!(
            "{}: invalid date {:?}",
            file.display(),
            article.date
        ));
    }

    let body =
        std::str::from_utf8(&body).map_err(|error| format!("{}: {error}", file.display()))?;
    let body = crate::comments::strip_comments(body)
        .map_err(|error| format!("{}: {error}", file.display()))?;
    article.body = render_markdown(&body);
    article.url = url.as_ref().to_owned();
    Ok(article)
}

fn valid_date(date: &str) -> bool {
    date.len() == 10
        && date.as_bytes().get(4) == Some(&b'-')
        && date.as_bytes().get(7) == Some(&b'-')
        && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
}

/// Group articles by the year prefix of their dates, while preserving input order.
pub fn group_by_year(articles: &[Article]) -> Vec<YearGroup> {
    let mut years: Vec<YearGroup> = Vec::new();
    for article in articles {
        let year = article.date.get(..4).unwrap_or("").to_owned();
        if years.last().is_none_or(|group| group.year != year) {
            years.push(YearGroup {
                year,
                articles: Vec::new(),
            });
        }
        years.last_mut().unwrap().articles.push(article.clone());
    }
    years
}

/// Build the stable book-shelf anchor used by the original site.
pub fn book_id(title: &str) -> String {
    let mut id = String::new();
    let mut in_whitespace = false;
    for character in title.chars() {
        if matches!(character, '!' | '\'' | '’' | '.' | '(' | ')' | '*' | ':') {
            continue;
        }
        if is_book_whitespace(character) {
            if !in_whitespace {
                id.push('-');
                in_whitespace = true;
            }
            continue;
        }
        in_whitespace = false;
        if character == '\u{0130}' {
            id.push('i');
        } else {
            id.extend(character.to_lowercase());
        }
    }
    id
}

fn is_book_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{000C}')
        || matches!(
            character as u32,
            0x00A0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000
        )
}

/// Load, validate, sort, and group all Markdown books under the content directory.
pub fn read_books(content: impl AsRef<Path>) -> Result<Vec<BookYear>, String> {
    let pattern = content.as_ref().join("book-shelf/books/*.md");
    let pattern = pattern.to_string_lossy();
    let mut files = glob_with(
        &pattern,
        MatchOptions {
            case_sensitive: true,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        },
    )
    .map_err(|error| error.to_string())?
    .collect::<Result<Vec<_>, _>>()
    .map_err(|error| error.to_string())?;
    files.sort();

    let mut books = Vec::new();
    let mut ids: HashMap<String, PathBuf> = HashMap::new();
    for file in files {
        let article = read_article(&file, "", ContentKind::Dated)?;
        if article.author.trim().is_empty() {
            return Err(format!("{}: missing author", file.display()));
        }
        let id = book_id(&article.title);
        if id.is_empty() {
            return Err(format!("{}: empty book anchor", file.display()));
        }
        if let Some(previous) = ids.get(&id) {
            return Err(format!(
                "{} and {}: duplicate book anchor {id:?}",
                previous.display(),
                file.display()
            ));
        }
        ids.insert(id.clone(), file);
        books.push(Book { article, id });
    }
    books.sort_by(|left, right| {
        right
            .date
            .cmp(&left.date)
            .then_with(|| left.title.cmp(&right.title))
    });

    let mut years: Vec<BookYear> = Vec::new();
    for book in books {
        let year = book.date.get(..4).unwrap_or("").to_owned();
        if years.last().is_none_or(|group| group.year != year) {
            years.push(BookYear {
                year,
                books: Vec::new(),
            });
        }
        years.last_mut().unwrap().books.push(book);
    }
    Ok(years)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("blog-content-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn put(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reads_front_matter_and_preserves_body_bytes() {
        let dir = TestDir::new();
        let file = dir.put("page.md", "---\r\ntitle: \"00123\"\r\ndescription: yes\r\npublished: false\r\n---\r\n\r\nBody\r\n");
        let (article, body) = read_content(file).unwrap();
        assert_eq!(article.title, "00123");
        assert_eq!(article.description, "yes");
        assert_eq!(article.published, Some(false));
        assert_eq!(body, b"\r\nBody\r\n");
    }

    #[test]
    fn ignores_unknown_fields_and_rejects_invalid_types() {
        let dir = TestDir::new();
        let file = dir.put(
            "unknown.md",
            "---\n123: [nested, values]\nunknown: [nested, values]\ntitle: Valid\n---\nBody\n",
        );
        assert_eq!(read_content(file).unwrap().0.title, "Valid");

        let invalid = dir.put("invalid.md", "---\ntitle: [not, a, string]\n---\nBody\n");
        let error = read_content(invalid).unwrap_err();
        assert!(error.contains("invalid front matter YAML"));
        assert!(error.contains("invalid.md"));
    }

    #[test]
    fn applies_yaml_merge_keys() {
        let dir = TestDir::new();
        let file = dir.put("merged.md", "---\ntemplate: &template {title: inherited, author: Ada}\n<<: *template\ntitle: explicit\n---\nBody\n");
        let article = read_content(file).unwrap().0;
        assert_eq!(article.title, "explicit");
        assert_eq!(article.author, "Ada");
    }

    #[test]
    fn reads_empty_properties_and_yaml_1_1_booleans() {
        let dir = TestDir::new();
        let file = dir.put(
            "empty.md",
            "---\ntitle: 2017\ndescription:\nsubstack: ~\npublished:\n---\nBody\n",
        );
        let article = read_content(file).unwrap().0;
        assert_eq!(article.title, "2017");
        assert_eq!(article.description, "");
        assert_eq!(article.substack, "");
        assert_eq!(article.published, None);

        for (value, expected) in [
            ("yes", true),
            ("no", false),
            ("true", true),
            ("false", false),
        ] {
            let file = dir.put("bool.md", &format!("---\npublished: {value}\n---\n"));
            assert_eq!(read_content(file).unwrap().0.published, Some(expected));
        }
    }

    #[test]
    fn reads_articles_and_validates_metadata() {
        let dir = TestDir::new();
        let file = dir.put(
            "post.md",
            "---\ntitle: Post\ndate: 2024-01-02\n---\nVisible %%private%% and `%%literal%%`.\n",
        );
        let article = read_article(&file, "/post/", ContentKind::Dated).unwrap();
        assert_eq!(article.url, "/post/");
        assert!(article
            .body
            .contains("Visible  and <code>%%literal%%</code>"));

        let bad_date = dir.put(
            "bad-date.md",
            "---\ntitle: Bad\ndate: 2024-02-30\n---\nBody\n",
        );
        assert!(read_article(bad_date, "", ContentKind::Dated)
            .unwrap_err()
            .contains("invalid date"));
    }

    #[test]
    fn keeps_article_order_when_grouping_and_sorts_books() {
        let articles = [
            Article {
                date: "2024-01-01".into(),
                ..Article::default()
            },
            Article {
                date: "2023-01-01".into(),
                ..Article::default()
            },
            Article {
                date: "2024-02-01".into(),
                ..Article::default()
            },
        ];
        assert_eq!(
            group_by_year(&articles)
                .iter()
                .map(|group| group.year.as_str())
                .collect::<Vec<_>>(),
            ["2024", "2023", "2024"]
        );
        assert_eq!(book_id("Cat's Cradle"), "cats-cradle");
        assert_eq!(book_id("İ"), "i");
    }
}
