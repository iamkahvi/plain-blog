use crate::markdown::render_markdown;
use chrono::NaiveDate;
use glob::{glob_with, MatchOptions};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// Front matter and rendered body for a page, post, newsletter, or book.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Article {
    pub title: String,
    pub description: String,
    pub date: String,
    pub url: String,
    pub substack: String,
    pub author: String,
    pub permalink: String,
    pub render: String,
    pub published: Option<bool>,
    pub body: String,
}

#[derive(Default)]
struct ArticleFields {
    title: Option<Option<String>>,
    description: Option<Option<String>>,
    date: Option<Option<String>>,
    url: Option<Option<String>>,
    substack: Option<Option<String>>,
    author: Option<Option<String>>,
    permalink: Option<Option<String>>,
    render: Option<Option<String>>,
    published: Option<Option<bool>>,
    body: Option<Option<String>>,
}

impl ArticleFields {
    fn overlay(&mut self, later: Self) {
        macro_rules! overlay_field {
            ($field:ident) => {
                if later.$field.is_some() {
                    self.$field = later.$field;
                }
            };
        }
        overlay_field!(title);
        overlay_field!(description);
        overlay_field!(date);
        overlay_field!(url);
        overlay_field!(substack);
        overlay_field!(author);
        overlay_field!(permalink);
        overlay_field!(render);
        overlay_field!(published);
        overlay_field!(body);
    }

    fn into_article(self) -> Article {
        Article {
            title: self.title.flatten().unwrap_or_default(),
            description: self.description.flatten().unwrap_or_default(),
            date: self.date.flatten().unwrap_or_default(),
            url: self.url.flatten().unwrap_or_default(),
            substack: self.substack.flatten().unwrap_or_default(),
            author: self.author.flatten().unwrap_or_default(),
            permalink: self.permalink.flatten().unwrap_or_default(),
            render: self.render.flatten().unwrap_or_default(),
            published: self.published.flatten(),
            body: self.body.flatten().unwrap_or_default(),
        }
    }
}

struct FieldKey(serde_yaml::Value);

impl<'de> Deserialize<'de> for FieldKey {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        serde_yaml::Value::deserialize(deserializer).map(FieldKey)
    }
}

struct LegacyBool(bool);

impl<'de> Deserialize<'de> for LegacyBool {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct LegacyBoolVisitor;

        impl Visitor<'_> for LegacyBoolVisitor {
            type Value = LegacyBool;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a YAML boolean")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(LegacyBool(value))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                match value {
                    "yes" | "Yes" | "YES" | "y" | "Y" | "on" | "On" | "ON" => Ok(LegacyBool(true)),
                    "no" | "No" | "NO" | "n" | "N" | "off" | "Off" | "OFF" => Ok(LegacyBool(false)),
                    _ => Err(de::Error::invalid_value(de::Unexpected::Str(value), &self)),
                }
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                self.visit_str(&value)
            }
        }

        deserializer.deserialize_any(LegacyBoolVisitor)
    }
}

struct MergeFields(ArticleFields);

impl<'de> Deserialize<'de> for MergeFields {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct MergeFieldsVisitor;

        impl<'de> Visitor<'de> for MergeFieldsVisitor {
            type Value = MergeFields;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a YAML mapping or a sequence of mappings")
            }

            fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                read_article_fields(map).map(MergeFields)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut mappings = Vec::new();
                while let Some(mapping) = seq.next_element::<ArticleFields>()? {
                    mappings.push(mapping);
                }
                let mut fields = ArticleFields::default();
                for mapping in mappings.into_iter().rev() {
                    fields.overlay(mapping);
                }
                Ok(MergeFields(fields))
            }
        }

        deserializer.deserialize_any(MergeFieldsVisitor)
    }
}

impl<'de> Deserialize<'de> for ArticleFields {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ArticleFieldsVisitor;

        impl<'de> Visitor<'de> for ArticleFieldsVisitor {
            type Value = ArticleFields;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a YAML mapping")
            }

            fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                read_article_fields(map)
            }
        }

        deserializer.deserialize_any(ArticleFieldsVisitor)
    }
}

fn read_article_fields<'de, A>(mut map: A) -> Result<ArticleFields, A::Error>
where
    A: MapAccess<'de>,
{
    let mut merged = ArticleFields::default();
    let mut explicit = ArticleFields::default();
    let mut seen_keys = Vec::new();

    while let Some(FieldKey(key)) = map.next_key()? {
        if seen_keys.contains(&key) {
            return Err(de::Error::custom(format!("duplicate mapping key {key:?}")));
        }
        seen_keys.push(key.clone());
        match key.as_str() {
            Some("<<") => merged.overlay(map.next_value::<MergeFields>()?.0),
            Some("title") => explicit.title = Some(map.next_value::<Option<String>>()?),
            Some("description") => explicit.description = Some(map.next_value::<Option<String>>()?),
            Some("date") => explicit.date = Some(map.next_value::<Option<String>>()?),
            Some("url") => explicit.url = Some(map.next_value::<Option<String>>()?),
            Some("substack") => explicit.substack = Some(map.next_value::<Option<String>>()?),
            Some("author") => explicit.author = Some(map.next_value::<Option<String>>()?),
            Some("permalink") => explicit.permalink = Some(map.next_value::<Option<String>>()?),
            Some("render") => explicit.render = Some(map.next_value::<Option<String>>()?),
            Some("published") => {
                explicit.published =
                    Some(map.next_value::<Option<LegacyBool>>()?.map(|value| value.0))
            }
            Some("body") => explicit.body = Some(map.next_value::<Option<String>>()?),
            _ => {
                map.next_value::<crate::config::SkipValue>()?;
            }
        }
    }

    merged.overlay(explicit);
    Ok(merged)
}

impl<'de> Deserialize<'de> for Article {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ArticleVisitor;

        impl<'de> Visitor<'de> for ArticleVisitor {
            type Value = Article;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a YAML mapping or null")
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(Article::default())
            }

            fn visit_none<E>(self) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(Article::default())
            }

            fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                read_article_fields(map).map(ArticleFields::into_article)
            }
        }

        deserializer.deserialize_any(ArticleVisitor)
    }
}

/// A link to an article with a relation such as `prev` or `next`.
#[derive(Debug, Clone, PartialEq)]
pub struct ArticleLink<'a> {
    pub article: &'a Article,
    pub rel: String,
}

impl Article {
    pub fn link(&self, rel: impl Into<String>) -> ArticleLink<'_> {
        ArticleLink {
            article: self,
            rel: rel.into(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct YearGroup {
    pub year: String,
    pub articles: Vec<Article>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Book {
    pub article: Article,
    pub id: String,
}

impl Deref for Book {
    type Target = Article;

    fn deref(&self) -> &Self::Target {
        &self.article
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BookYear {
    pub year: String,
    pub books: Vec<Book>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NavLink {
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub title: String,
    pub kind: String,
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
    let data = fs::read(file).map_err(|err| format!("{}: {err}", file.display()))?;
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
            let front_matter = &data[first_newline + 1..line_start];
            let article = parse_front_matter(front_matter)
                .map_err(|err| format!("{}: {}", file.display(), format_yaml_error(&err)))?;
            return Ok((article, data[line_end + 1..].to_vec()));
        }
        line_start = line_end + 1;
    }

    Err(missing_front_matter(file))
}

fn format_yaml_error(error: &serde_yaml::Error) -> String {
    let message = error.to_string();
    let location = error.location();
    let line = location.as_ref().map(|location| location.line());
    let reason = match location.as_ref() {
        Some(location) => {
            let suffix = format!(" at line {} column {}", location.line(), location.column());
            message.strip_suffix(&suffix).unwrap_or(&message)
        }
        None => &message,
    };
    let reason = reason
        .rsplit_once(": invalid type: ")
        .map(|(_, reason)| format!("invalid type: {reason}"))
        .or_else(|| {
            reason
                .rsplit_once(": invalid value: ")
                .map(|(_, reason)| format!("invalid value: {reason}"))
        })
        .unwrap_or_else(|| reason.to_owned());

    if let Some((source, target)) = serde_type_error(&reason) {
        return match line {
            Some(line) => format!(
                "yaml: unmarshal errors:\n  line {line}: cannot unmarshal {source} into {target}"
            ),
            None => format!("yaml: unmarshal errors: cannot unmarshal {source} into {target}"),
        };
    }

    match line {
        Some(line) => format!("yaml: line {line}: {reason}"),
        None => format!("yaml: {reason}"),
    }
}

fn serde_type_error(message: &str) -> Option<(String, &'static str)> {
    let (source, expected) = message
        .strip_prefix("invalid type: ")
        .or_else(|| message.strip_prefix("invalid value: "))?
        .split_once(", expected ")?;
    let target = match expected {
        "a string" => "string",
        "a YAML boolean" => "bool",
        _ => return None,
    };
    let source = match source {
        "sequence" => "!!seq".to_owned(),
        "map" => "!!map".to_owned(),
        value if value.starts_with("string ") => {
            format!(
                "!!str `{}`",
                value.trim_start_matches("string ").trim_matches('"')
            )
        }
        value if value.starts_with("integer ") => {
            format!(
                "!!int `{}`",
                value.trim_start_matches("integer ").trim_matches('`')
            )
        }
        value if value.starts_with("floating point ") => format!(
            "!!float `{}`",
            value
                .trim_start_matches("floating point ")
                .trim_matches('`')
        ),
        value if value.starts_with("boolean ") => format!(
            "!!bool `{}`",
            value.trim_start_matches("boolean ").trim_matches('`')
        ),
        "unit value" => "!!null".to_owned(),
        _ => return None,
    };
    Some((source, target))
}

fn parse_front_matter(input: &[u8]) -> Result<Article, serde_yaml::Error> {
    let mut documents = serde_yaml::Deserializer::from_slice(input);
    match documents.next() {
        Some(document) => match Article::deserialize(document) {
            Ok(article) => Ok(article),
            Err(_) => parse_front_matter_legacy(input),
        },
        None => Ok(Article::default()),
    }
}

fn parse_front_matter_legacy(input: &[u8]) -> Result<Article, serde_yaml::Error> {
    let mut validation = serde_yaml::Deserializer::from_slice(input);
    if let Some(document) = validation.next() {
        crate::config::SkipValue::deserialize(document)?;
    }
    let mut documents = serde_yaml::Deserializer::from_slice(input);
    match documents.next() {
        Some(document) => Article::deserialize(document),
        None => Ok(Article::default()),
    }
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
    kind: &str,
) -> Result<Article, String> {
    let file = file.as_ref();
    let (mut article, body) = read_content(file)?;
    if article.title.is_empty() {
        return Err(format!("{}: missing title", file.display()));
    }
    if kind != "page" && !valid_date(&article.date) {
        return Err(format!(
            "{}: invalid date {}",
            file.display(),
            crate::config::go_quote(&article.date)
        ));
    }

    let body = std::str::from_utf8(&body).map_err(|err| format!("{}: {err}", file.display()))?;
    let body = crate::comments::strip_comments(body)
        .map_err(|err| format!("{}: {err}", file.display()))?;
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
        let year = String::from_utf8_lossy(&article.date.as_bytes()[..4]).into_owned();
        if years.last().is_none_or(|group| group.year != year) {
            years.push(YearGroup {
                year,
                articles: Vec::new(),
            });
        }
        if let Some(last) = years.last_mut() {
            last.articles.push(article.clone());
        }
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
        // Go uses the simple Unicode lowercase mapping, not the full mapping.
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
    .map_err(|err| err.to_string())?
    .collect::<Result<Vec<_>, _>>()
    .map_err(|err| err.to_string())?;
    files.sort();

    let mut books = Vec::new();
    let mut ids: HashMap<String, PathBuf> = HashMap::new();
    for file in files {
        let article = read_article(&file, "", "book")?;
        if article.author.trim().is_empty() {
            return Err(format!("{}: missing author", file.display()));
        }
        let id = book_id(&article.title);
        if id.is_empty() {
            return Err(format!("{}: empty book anchor", file.display()));
        }
        if let Some(previous) = ids.get(&id) {
            return Err(format!(
                "{} and {}: duplicate book anchor {}",
                previous.display(),
                file.display(),
                crate::config::go_quote(&id)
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
        if let Some(last) = years.last_mut() {
            last.books.push(book);
        }
    }
    Ok(years)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("go-blog-content-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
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

    #[derive(Default)]
    struct OriginalArticleFields {
        title: Option<Option<String>>,
        description: Option<Option<String>>,
        date: Option<Option<String>>,
        url: Option<Option<String>>,
        substack: Option<Option<String>>,
        author: Option<Option<String>>,
        permalink: Option<Option<String>>,
        render: Option<Option<String>>,
        published: Option<Option<bool>>,
        body: Option<Option<String>>,
    }

    impl OriginalArticleFields {
        fn overlay(&mut self, later: Self) {
            macro_rules! overlay_field {
                ($field:ident) => {
                    if later.$field.is_some() {
                        self.$field = later.$field;
                    }
                };
            }
            overlay_field!(title);
            overlay_field!(description);
            overlay_field!(date);
            overlay_field!(url);
            overlay_field!(substack);
            overlay_field!(author);
            overlay_field!(permalink);
            overlay_field!(render);
            overlay_field!(published);
            overlay_field!(body);
        }

        fn into_article(self) -> Article {
            Article {
                title: self.title.flatten().unwrap_or_default(),
                description: self.description.flatten().unwrap_or_default(),
                date: self.date.flatten().unwrap_or_default(),
                url: self.url.flatten().unwrap_or_default(),
                substack: self.substack.flatten().unwrap_or_default(),
                author: self.author.flatten().unwrap_or_default(),
                permalink: self.permalink.flatten().unwrap_or_default(),
                render: self.render.flatten().unwrap_or_default(),
                published: self.published.flatten(),
                body: self.body.flatten().unwrap_or_default(),
            }
        }
    }

    struct OriginalMergeFields(OriginalArticleFields);

    impl<'de> Deserialize<'de> for OriginalMergeFields {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct OriginalMergeFieldsVisitor;

            impl<'de> Visitor<'de> for OriginalMergeFieldsVisitor {
                type Value = OriginalMergeFields;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a YAML mapping or a sequence of mappings")
                }

                fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
                where
                    A: MapAccess<'de>,
                {
                    read_original_article_fields(map).map(OriginalMergeFields)
                }

                fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
                where
                    A: SeqAccess<'de>,
                {
                    let mut mappings = Vec::new();
                    while let Some(mapping) = seq.next_element::<OriginalArticleFields>()? {
                        mappings.push(mapping);
                    }
                    let mut fields = OriginalArticleFields::default();
                    for mapping in mappings.into_iter().rev() {
                        fields.overlay(mapping);
                    }
                    Ok(OriginalMergeFields(fields))
                }
            }

            deserializer.deserialize_any(OriginalMergeFieldsVisitor)
        }
    }

    impl<'de> Deserialize<'de> for OriginalArticleFields {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct OriginalArticleFieldsVisitor;

            impl<'de> Visitor<'de> for OriginalArticleFieldsVisitor {
                type Value = OriginalArticleFields;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a YAML mapping")
                }

                fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
                where
                    A: MapAccess<'de>,
                {
                    read_original_article_fields(map)
                }
            }

            deserializer.deserialize_any(OriginalArticleFieldsVisitor)
        }
    }

    fn read_original_article_fields<'de, A>(mut map: A) -> Result<OriginalArticleFields, A::Error>
    where
        A: MapAccess<'de>,
    {
        use serde::de::IgnoredAny;

        let mut merged = OriginalArticleFields::default();
        let mut explicit = OriginalArticleFields::default();
        let mut seen_keys = Vec::new();

        while let Some(FieldKey(key)) = map.next_key()? {
            if seen_keys.contains(&key) {
                return Err(de::Error::custom(format!("duplicate mapping key {key:?}")));
            }
            seen_keys.push(key.clone());
            match key.as_str() {
                Some("<<") => merged.overlay(map.next_value::<OriginalMergeFields>()?.0),
                Some("title") => explicit.title = Some(map.next_value::<Option<String>>()?),
                Some("description") => {
                    explicit.description = Some(map.next_value::<Option<String>>()?)
                }
                Some("date") => explicit.date = Some(map.next_value::<Option<String>>()?),
                Some("url") => explicit.url = Some(map.next_value::<Option<String>>()?),
                Some("substack") => explicit.substack = Some(map.next_value::<Option<String>>()?),
                Some("author") => explicit.author = Some(map.next_value::<Option<String>>()?),
                Some("permalink") => explicit.permalink = Some(map.next_value::<Option<String>>()?),
                Some("render") => explicit.render = Some(map.next_value::<Option<String>>()?),
                Some("published") => {
                    explicit.published =
                        Some(map.next_value::<Option<LegacyBool>>()?.map(|value| value.0))
                }
                Some("body") => explicit.body = Some(map.next_value::<Option<String>>()?),
                _ => {
                    let _: IgnoredAny = map.next_value()?;
                }
            }
        }

        merged.overlay(explicit);
        Ok(merged)
    }

    struct OriginalArticle(Article);

    impl<'de> Deserialize<'de> for OriginalArticle {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct OriginalArticleVisitor;

            impl<'de> Visitor<'de> for OriginalArticleVisitor {
                type Value = OriginalArticle;

                fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    formatter.write_str("a YAML mapping or null")
                }

                fn visit_unit<E>(self) -> Result<Self::Value, E>
                where
                    E: de::Error,
                {
                    Ok(OriginalArticle(Article::default()))
                }

                fn visit_none<E>(self) -> Result<Self::Value, E>
                where
                    E: de::Error,
                {
                    Ok(OriginalArticle(Article::default()))
                }

                fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
                where
                    A: MapAccess<'de>,
                {
                    read_original_article_fields(map)
                        .map(|fields| OriginalArticle(fields.into_article()))
                }
            }

            deserializer.deserialize_any(OriginalArticleVisitor)
        }
    }

    fn parse_front_matter_at_head(input: &[u8]) -> Result<Article, serde_yaml::Error> {
        let mut validation = serde_yaml::Deserializer::from_slice(input);
        if let Some(document) = validation.next() {
            crate::config::SkipValue::deserialize(document)?;
        }
        let mut documents = serde_yaml::Deserializer::from_slice(input);
        match documents.next() {
            Some(document) => OriginalArticle::deserialize(document).map(|article| article.0),
            None => Ok(Article::default()),
        }
    }

    #[test]
    fn reads_front_matter_and_preserves_body_bytes() {
        let dir = TestDir::new();
        let file = dir.put(
            "page.md",
            "---\r\ntitle: Test\r\npermalink: /test/\r\n---\r\n\r\nBody\r\n",
        );
        let (article, body) = read_content(file).unwrap();
        assert_eq!(article.title, "Test");
        assert_eq!(article.permalink, "/test/");
        assert_eq!(article.published, None);
        assert_eq!(body, b"\r\nBody\r\n");

        let file = dir.put(
            "draft.md",
            "---\ntitle: Draft\ndate: 2024-01-01\npublished: false\n---\nBody\n",
        );
        assert_eq!(read_content(file).unwrap().0.published, Some(false));

        let file = dir.put("empty-frontmatter.md", "---\n---\nBody\n");
        assert_eq!(read_content(file).unwrap().0, Article::default());

        let file = dir.put("invalid-yaml.md", "---\ntitle: [\n---\nBody\n");
        let error = read_content(file).unwrap_err();
        assert!(error.contains("invalid-yaml.md"));
        assert!(error.contains(": yaml: "), "{error}");

        let file = dir.put("invalid-type.md", "---\npublished: 1\n---\nBody\n");
        let error = read_content(file).unwrap_err();
        assert!(
            error.contains(
                "yaml: unmarshal errors:\n  line 1: cannot unmarshal !!int `1` into bool"
            ),
            "{error}"
        );
    }

    #[test]
    fn yaml_scalars_keep_go_strings_and_legacy_booleans() {
        let dir = TestDir::new();
        let file = dir.put(
            "scalars.md",
            "---\ntitle: 00123\ndate: 2024-01-01\ndescription: yes\nurl: 0x2a\nbody: 1.20\npublished: yes\nunknown: [ignored]\n---\nBody\n",
        );
        let article = read_content(file).unwrap().0;
        assert_eq!(article.title, "00123");
        assert_eq!(article.description, "yes");
        assert_eq!(article.url, "0x2a");
        assert_eq!(article.body, "1.20");
        assert_eq!(article.published, Some(true));

        for (value, expected) in [
            ("yes", true),
            ("Yes", true),
            ("YES", true),
            ("y", true),
            ("Y", true),
            ("on", true),
            ("On", true),
            ("ON", true),
            ("no", false),
            ("No", false),
            ("NO", false),
            ("n", false),
            ("N", false),
            ("off", false),
            ("Off", false),
            ("OFF", false),
        ] {
            for yaml in [
                format!("published: {value}\n"),
                format!("published: \"{value}\"\n"),
            ] {
                assert_eq!(
                    parse_front_matter(yaml.as_bytes()).unwrap().published,
                    Some(expected),
                    "accepted value {yaml:?}"
                );
            }
        }
        for value in ["YeS", "yEs", "nO", "oN", "oFf", "\"true\""] {
            let yaml = format!("published: {value}\n");
            assert!(
                parse_front_matter(yaml.as_bytes()).is_err(),
                "accepted {yaml:?}"
            );
        }

        for (value, expected) in [("!!str yes", true), ("true", true), ("false", false)] {
            let yaml = format!("published: {value}\n");
            assert_eq!(
                parse_front_matter(yaml.as_bytes()).unwrap().published,
                Some(expected)
            );
        }

        let nulls =
            parse_front_matter(b"title: null\ndate: ~\nbody: NULL\npublished: null\n").unwrap();
        assert_eq!(nulls.title, "");
        assert_eq!(nulls.date, "");
        assert_eq!(nulls.body, "");
        assert_eq!(nulls.published, None);
        assert_eq!(parse_front_matter(b"null").unwrap(), Article::default());
    }

    #[test]
    fn front_matter_fast_path_matches_original_head_parser() {
        let typed_error_with_invalid_tail = b"title: [not, a, string]\nunknown: [unterminated\n";
        let cases = [
            (
                "custom tag in unknown nested value",
                b"title: Valid\nunknown: {nested: !custom [one, two]}\n".as_slice(),
            ),
            (
                "standard tag in unknown nested value",
                b"title: Valid\nunknown: !!binary SGVsbG8=\n".as_slice(),
            ),
            (
                "custom scalar tag in unknown value",
                b"title: Valid\nunknown: !custom scalar\n".as_slice(),
            ),
            (
                "custom empty tag in unknown value",
                b"title: Valid\nunknown: !custom\n".as_slice(),
            ),
            (
                "global tag in unknown mapping",
                b"title: Valid\nunknown: !<tag:example.com,2024:custom> {item: value}\n".as_slice(),
            ),
            (
                "alias in unknown nested value",
                b"title: Valid\nunknown: &nested {items: [one]}\ncopy: *nested\n".as_slice(),
            ),
            (
                "alias in unknown sequence",
                b"title: Valid\nunknown: &items [one, two]\ncopy: [*items, *items]\n".as_slice(),
            ),
            (
                "aliased article scalar",
                b"title: &name 00123\ndescription: *name\n".as_slice(),
            ),
            (
                "merge aliases and explicit override",
                b"defaults: &defaults {title: 00123, date: 2024-01-01}\n<<: *defaults\ntitle: explicit\n".as_slice(),
            ),
            (
                "merge sequence",
                b"first: &first {title: first, author: one}\nsecond: &second {date: 2024-01-01, author: two}\n<<: [*first, *second]\n".as_slice(),
            ),
            (
                "merge with explicit null override",
                b"defaults: &defaults {title: inherited, description: inherited}\n<<: *defaults\ntitle: null\n".as_slice(),
            ),
            (
                "duplicate key inside merged mapping",
                b"defaults: &defaults {title: first, title: second}\n<<: *defaults\n".as_slice(),
            ),
            (
                "malformed nested sequence",
                b"title: Valid\nunknown: [one, {two: [three]\n".as_slice(),
            ),
            (
                "malformed nested tagged value",
                b"title: Valid\nunknown: !custom {items: [one, two}\n".as_slice(),
            ),
            (
                "unresolved alias in unknown value",
                b"title: Valid\nunknown: *missing\n".as_slice(),
            ),
            (
                "duplicate article key",
                b"title: first\ntitle: second\n".as_slice(),
            ),
            (
                "duplicate unknown key",
                b"title: Valid\nunknown: one\nunknown: two\n".as_slice(),
            ),
            (
                "duplicate nested key in ignored value",
                b"title: Valid\nunknown: {key: first, key: second}\n".as_slice(),
            ),
            (
                "typed error precedes malformed nested value",
                typed_error_with_invalid_tail.as_slice(),
            ),
            (
                "malformed nested value precedes typed error",
                b"unknown: [unterminated\ntitle: [not, a, string]\n".as_slice(),
            ),
            (
                "invalid tag syntax",
                b"title: Valid\nunknown: !<tag:yaml.org,2002:seq [one]\n".as_slice(),
            ),
            (
                "first document only",
                b"title: first\n---\ntitle: second\n".as_slice(),
            ),
            (
                "malformed second document remains unparsed",
                b"title: first\n---\nunknown: [unterminated\n".as_slice(),
            ),
        ];

        for (name, yaml) in cases {
            let fast = parse_front_matter(yaml).map_err(|error| error.to_string());
            let original = parse_front_matter_at_head(yaml).map_err(|error| error.to_string());
            assert_eq!(fast, original, "case: {name}: {yaml:?}");
        }

        let error = parse_front_matter(typed_error_with_invalid_tail)
            .unwrap_err()
            .to_string();
        assert!(
            !error.contains("invalid type"),
            "typed error took precedence over syntax error: {error}"
        );
    }

    #[test]
    fn yaml_aliases_merges_and_streams_follow_go() {
        let merged = parse_front_matter(
            b"defaults: &defaults\n  title: 00123\n  date: 2024-01-01\n  description: yes\n  published: no\n<<: *defaults\ntitle: true\npublished: yes\n",
        )
        .unwrap();
        assert_eq!(merged.title, "true");
        assert_eq!(merged.date, "2024-01-01");
        assert_eq!(merged.description, "yes");
        assert_eq!(merged.published, Some(true));

        let aliased = parse_front_matter(
            b"date: 2024-01-01\ntitle: &original 00123\ndescription: *original\n",
        )
        .unwrap();
        assert_eq!(aliased.title, "00123");
        assert_eq!(aliased.description, "00123");

        let first_document = parse_front_matter(b"title: first\n---\ntitle: second\n").unwrap();
        assert_eq!(first_document.title, "first");
    }

    #[test]
    fn validates_string_fields_and_body_but_ignores_unknown_values() {
        let dir = TestDir::new();
        for yaml in [
            "title: [not, a, scalar]\n",
            "body: {not: a scalar}\n",
            "published: 1\n",
        ] {
            let file = dir.put("invalid-type.md", &format!("---\n{yaml}---\nBody\n"));
            assert!(read_content(file).is_err(), "accepted {yaml:?}");
        }

        let file = dir.put("sequence-title.md", "---\ntitle: [one, two]\n---\nBody\n");
        let error = read_content(file).unwrap_err();
        assert!(
            error.contains("yaml: unmarshal errors:\n  line 1: cannot unmarshal !!seq into string"),
            "{error}"
        );

        let file = dir.put("mixed-case-bool.md", "---\npublished: YeS\n---\nBody\n");
        let error = read_content(file).unwrap_err();
        assert!(
            error.contains(
                "yaml: unmarshal errors:\n  line 1: cannot unmarshal !!str `YeS` into bool"
            ),
            "{error}"
        );

        let file = dir.put(
            "unknown-fields.md",
            "---\n123: [nested, values]\nunknown: [nested, values]\ntitle: Valid\n---\nBody\n",
        );
        assert_eq!(read_content(file).unwrap().0.title, "Valid");
    }

    #[test]
    fn rejects_missing_or_unclosed_front_matter() {
        let dir = TestDir::new();
        for contents in [
            "",
            "title: no delimiter\n",
            "---\ntitle: no close\n",
            "---",
            "---\ntitle: no final newline\n---",
        ] {
            let file = dir.put("bad.md", contents);
            assert!(read_content(file)
                .unwrap_err()
                .contains("missing YAML front matter"));
        }
    }

    #[test]
    fn article_checks_title_date_and_renders_markdown() {
        let dir = TestDir::new();
        let file = dir.put(
            "article.md",
            "---\ntitle: Markdown\ndate: 2024-01-01\n---\n## Heading [LINK](https://example.com/UPPER) &amp; `CODE`\n\n**bold**\n",
        );
        let article = read_article(&file, "/article/", "post").unwrap();
        assert_eq!(article.url, "/article/");
        assert!(article
            .body
            .contains("<h2 id=\"heading-linkhttpsexamplecomupper-amp-code\">"));
        assert!(article.body.contains("<strong>bold</strong>"));

        let features = dir.put(
            "features.md",
            "---\ntitle: Features\ndate: 2024-01-01\n---\n[link](https://example.com) and ![photo](/photo.jpg).\n\n- First\n  - Nested\n\n> A quote\n\n| A | B |\n| --- | --- |\n| one | two |\n\n```go\nif a < b {}\n```\n\nA footnote.[^1]\n\n[^1]: Footnote text with *emphasis*.\n\n<div><iframe src=\"https://example.com\"></iframe></div>\n",
        );
        let rendered = read_article(features, "", "post").unwrap();
        assert!(rendered.body.contains("<table>"));
        assert!(rendered.body.contains("<td>two</td>"));
        assert!(rendered
            .body
            .contains("<a href=\"https://example.com\">link</a>"));
        assert!(rendered.body.contains("src=\"/photo.jpg\""));
        assert!(rendered.body.contains("alt=\"photo\""));
        assert!(rendered.body.contains("<li>First"));
        assert!(rendered.body.contains("<li>Nested</li>"));
        assert!(rendered.body.contains("<blockquote>"));
        assert!(rendered.body.contains("class=\"language-go\""));
        assert!(rendered.body.contains("if a &lt; b {}"));
        assert!(rendered.body.contains("class=\"footnote-ref\""));
        assert!(rendered
            .body
            .contains("Footnote text with <em>emphasis</em>"));
        assert!(rendered
            .body
            .contains("<iframe src=\"https://example.com\"></iframe>"));

        let with_comments = dir.put(
            "comments.md",
            "---\ntitle: Comments\ndate: 2024-01-01\n---\nVisible %%private%%. `%%literal%%`\n",
        );
        let rendered = read_article(&with_comments, "", "post").unwrap();
        assert!(!rendered.body.contains("private"));
        assert!(rendered.body.contains("<code>%%literal%%</code>"));
        let unclosed = dir.put(
            "unclosed.md",
            "---\ntitle: Unclosed\ndate: 2024-01-01\n---\n%%private\n",
        );
        assert!(read_article(unclosed, "", "post")
            .unwrap_err()
            .contains("unclosed %% comment at body line 1"));

        let no_title = dir.put("no-title.md", "---\ndate: 2024-01-01\n---\nBody\n");
        assert!(read_article(no_title, "", "post")
            .unwrap_err()
            .contains("missing title"));
        let no_date = dir.put("no-date.md", "---\ntitle: Page\n---\nBody\n");
        assert!(read_article(&no_date, "", "post")
            .unwrap_err()
            .contains("invalid date"));
        assert!(read_article(no_date, "", "page").is_ok());
    }

    #[test]
    fn heading_ids_follow_goldmark_source_slug_rules() {
        let rendered = render_markdown(
            "## Repeated Heading\n\n## Repeated Heading\n\n## foo\n\n## foo\n\n## foo-1\n\n## a_b\n\n## 日本語\n",
        );
        assert!(rendered.contains("id=\"repeated-heading\""));
        assert!(rendered.contains("id=\"repeated-heading-1\""));
        assert!(rendered.contains("id=\"foo-1-1\""));
        assert!(rendered.contains("id=\"a-b\""));
        assert!(rendered.contains("id=\"heading\""));
    }

    #[test]
    fn book_ids_keep_original_punctuation_rules() {
        assert_eq!(
            book_id("The Autobiography of Malcolm X "),
            "the-autobiography-of-malcolm-x-"
        );
        assert_eq!(book_id("Daisy Jones & The Six"), "daisy-jones-&-the-six");
        assert_eq!(book_id("Cat's Cradle"), "cats-cradle");
        assert_eq!(book_id("İ"), "i");
        assert_eq!(book_id("!*():."), "");
    }

    #[test]
    fn groups_years_in_input_order() {
        let articles = [
            Article {
                date: "2024-01-01".into(),
                ..Article::default()
            },
            Article {
                date: "2024-12-31".into(),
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
        let groups = group_by_year(&articles);
        assert_eq!(
            groups
                .iter()
                .map(|group| group.year.as_str())
                .collect::<Vec<_>>(),
            ["2024", "2023", "2024"]
        );
        assert_eq!(groups[0].articles.len(), 2);
        assert_eq!(groups[2].articles.len(), 1);
    }

    #[test]
    #[should_panic]
    fn group_by_year_panics_on_dates_shorter_than_four_bytes() {
        group_by_year(&[Article {
            date: "202".to_owned(),
            ..Article::default()
        }]);
    }

    #[test]
    fn reads_hidden_books_but_not_nested_books() {
        let dir = TestDir::new();
        dir.put(
            "book-shelf/books/.hidden.md",
            "---\ntitle: Hidden\nauthor: A\ndate: 2024-01-01\n---\nHidden\n",
        );
        dir.put(
            "book-shelf/books/nested/book.md",
            "---\ntitle: Nested\nauthor: A\ndate: 2024-01-01\n---\nNested\n",
        );

        let grouped = read_books(&dir.0).unwrap();
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].books.len(), 1);
        assert_eq!(grouped[0].books[0].title, "Hidden");
    }

    #[test]
    fn reads_books_sorted_by_date_then_title_and_checks_ids() {
        let dir = TestDir::new();
        let books = dir.0.join("book-shelf/books");
        fs::create_dir_all(&books).unwrap();
        dir.put(
            "book-shelf/books/older.md",
            "---\ntitle: Older\nauthor: A\ndate: 2020-01-01\n---\nOld\n",
        );
        dir.put(
            "book-shelf/books/b.md",
            "---\ntitle: Beta\nauthor: B\ndate: 2024-01-01\n---\nBeta\n",
        );
        dir.put(
            "book-shelf/books/a.md",
            "---\ntitle: Alpha\nauthor: A\ndate: 2024-01-01\n---\nAlpha\n",
        );
        let grouped = read_books(&dir.0).unwrap();
        assert_eq!(grouped[0].year, "2024");
        assert_eq!(grouped[0].books[0].title, "Alpha");
        assert_eq!(grouped[0].books[1].title, "Beta");
        assert_eq!(grouped[1].year, "2020");

        dir.put(
            "book-shelf/books/bad.md",
            "---\ntitle: Missing author\ndate: 2024-02-01\n---\nNotes\n",
        );
        assert!(read_books(&dir.0).unwrap_err().contains("missing author"));
        fs::remove_file(dir.0.join("book-shelf/books/bad.md")).unwrap();
        dir.put(
            "book-shelf/books/bad.md",
            "---\ntitle: Invalid date\nauthor: A\ndate: 2024-02-30\n---\nNotes\n",
        );
        assert!(read_books(&dir.0).unwrap_err().contains("invalid date"));
        fs::remove_file(dir.0.join("book-shelf/books/bad.md")).unwrap();
        dir.put(
            "book-shelf/books/bad.md",
            "---\ntitle: \"!*():.\"\nauthor: A\ndate: 2024-02-01\n---\nNotes\n",
        );
        assert!(read_books(&dir.0)
            .unwrap_err()
            .contains("empty book anchor"));
        fs::remove_file(dir.0.join("book-shelf/books/bad.md")).unwrap();
        dir.put(
            "book-shelf/books/duplicate.md",
            "---\ntitle: Alpha\nauthor: A\ndate: 2024-02-01\n---\nNotes\n",
        );
        assert!(read_books(&dir.0)
            .unwrap_err()
            .contains("duplicate book anchor"));
    }
}
