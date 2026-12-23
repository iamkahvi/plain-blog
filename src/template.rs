use crate::content::Page;
use chrono::NaiveDate;
use minijinja::{AutoEscape, Environment, Error, ErrorKind, UndefinedBehavior};
use std::fmt::Write;
use std::fs;
use std::path::Path;

/// A compiled site layout loaded from disk.
pub struct Template {
    environment: Environment<'static>,
    name: String,
}

impl Template {
    /// Read and compile the layout under the site root.
    pub fn load(root: &Path) -> Result<Self, String> {
        let path = root.join("templates/layout.html");
        let source =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let name = path.to_string_lossy().into_owned();
        let mut environment = Environment::new();
        environment.set_auto_escape_callback(|_| AutoEscape::Html);
        environment.set_undefined_behavior(UndefinedBehavior::Strict);
        environment.set_keep_trailing_newline(true);
        environment.add_function("date", |value: String| format_date(&value, "%B %-d, %Y"));
        environment.add_function("short_date", |value: String| format_date(&value, "%m.%d"));
        environment.add_filter("url_fragment", url_fragment);
        environment
            .add_template_owned(name.clone(), source)
            .map_err(|error| format!("{error:#}"))?;
        Ok(Self { environment, name })
    }

    /// Render a page with HTML auto-escaping.
    pub fn render(&self, page: &Page) -> Result<String, String> {
        self.environment
            .get_template(&self.name)
            .and_then(|template| template.render(page))
            .map_err(|error| format!("{error:#}"))
    }
}

fn format_date(value: &str, format: &str) -> Result<String, Error> {
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|error| {
        Error::new(
            ErrorKind::InvalidOperation,
            format!("invalid date {value:?}: {error}"),
        )
    })?;
    Ok(date.format(format).to_string().to_lowercase())
}

fn url_fragment(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(byte as char);
        } else {
            write!(output, "%{byte:02x}").unwrap();
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{Article, Book, BookYear, NavLink, PageKind, YearGroup};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Temp(PathBuf);
    impl Temp {
        fn new(source: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "blog-template-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(path.join("templates")).unwrap();
            fs::write(path.join("templates/layout.html"), source).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn layout() -> Template {
        Template::load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn page(kind: PageKind) -> Page {
        Page {
            title: "A <title>".into(),
            kind,
            site_title: "Site".into(),
            description: "A & \"B\"".into(),
            canonical: "https://example.test/?a=1&b=2".into(),
            writing_url: "/writing/".into(),
            article: Article {
                title: "A <title>".into(),
                body: "<p>raw & html</p>".into(),
                ..Article::default()
            },
            nav: vec![NavLink {
                title: "Home & more".into(),
                url: "/?a=1&b=2".into(),
            }],
            ..Page::default()
        }
    }

    #[test]
    fn escapes_text_and_attributes_but_not_article_body() {
        let html = layout().render(&page(PageKind::Home)).unwrap();
        assert!(html.contains("<title>Site</title>"));
        assert!(html.contains("<h1>A &lt;title&gt;</h1>"));
        assert!(html.contains("content=\"A &amp; &quot;B&quot;\""));
        assert!(html.contains("href=\"&#x2f;?a=1&amp;b=2\">Home &amp; more</a>"));
        assert!(html.contains("<p>raw & html</p>"));
        assert!(html.contains("id=\"theme-toggle\""));
    }

    #[test]
    fn home_and_writing_lists_include_newsletter_links() {
        let mut page = page(PageKind::Home);
        page.years = vec![YearGroup {
            year: "2024".into(),
            articles: vec![Article {
                title: "New & old".into(),
                date: "2024-02-03".into(),
                url: "/local/".into(),
                substack: "https://example.test/?a=1&b=2".into(),
                ..Article::default()
            }],
        }];
        let home = layout().render(&page).unwrap();
        assert!(home.contains("<h2>recent writing</h2>"));
        assert!(!home.contains("<h2>2024</h2>"));
        assert!(home.contains("data-newsletter-substack>New &amp; old</a>"));
        assert!(home
            .contains("href=\"&#x2f;local&#x2f;\" data-newsletter-local hidden>New &amp; old</a>"));
        assert!(home.contains("<time datetime=\"2024-02-03\">02.03</time>"));
        page.kind = PageKind::Writing;
        let writing = layout().render(&page).unwrap();
        assert!(writing.contains("<h2>2024</h2><ul class=\"articles\">"));
        assert!(!writing.contains("id=\"theme-toggle\""));
    }

    #[test]
    fn books_render_years_safe_bodies_dates_and_fragment_encoding() {
        let mut page = page(PageKind::Books);
        page.book_years = vec![BookYear {
            year: "2020".into(),
            books: vec![
                Book {
                    id: "a&\"½".into(),
                    article: Article {
                        title: "Book <one>".into(),
                        author: "A & B".into(),
                        date: "2020-02-03".into(),
                        body: "<p>Book notes</p>".into(),
                        ..Article::default()
                    },
                },
                Book {
                    id: "old".into(),
                    article: Article {
                        title: "Old".into(),
                        date: "2018-12-31".into(),
                        ..Article::default()
                    },
                },
            ],
        }];
        let html = layout().render(&page).unwrap();
        assert!(html.contains("<section class=\"book-year\">"));
        assert!(html.contains("<h2>2020</h2>"));
        assert!(html.contains("id=\"a&amp;&quot;½\""));
        assert!(html.contains("href=\"#a%26%22%c2%bd\">Book &lt;one&gt;</a>"));
        assert!(html.contains("by A &amp; B · <time datetime=\"2020-02-03\">02.03</time>"));
        assert!(!html.contains("datetime=\"2018-12-31\""));
        assert!(html.contains("<p>Book notes</p>"));
    }

    #[test]
    fn article_renders_date_and_navigation() {
        let mut page = page(PageKind::Article);
        page.article.date = "2024-02-03".into();
        page.previous = Some(Article {
            title: "Older & safer".into(),
            url: "/old/".into(),
            substack: "https://example.test/old".into(),
            ..Article::default()
        });
        page.next = Some(Article {
            title: "Newer".into(),
            url: "/new/".into(),
            ..Article::default()
        });
        let html = layout().render(&page).unwrap();
        assert!(html.contains("<title>A &lt;title&gt; | Site</title>"));
        assert!(html.contains("<time datetime=\"2024-02-03\">february 3, 2024</time>"));
        assert!(html.contains("<nav class=\"post-nav\" aria-label=\"Post navigation\">"));
        assert!(html.contains("rel=\"prev noopener noreferrer\" data-newsletter-substack>"));
        assert!(html.contains("rel=\"prev\" data-newsletter-local hidden>"));
        assert!(html.contains("<span aria-hidden=\"true\">←&nbsp;</span>Older &amp; safer"));
        assert!(html.contains("Newer<span aria-hidden=\"true\">&nbsp;→</span>"));
    }

    #[test]
    fn reports_load_compile_and_render_errors() {
        let temp = Temp::new("{% if kind %}");
        let error = Template::load(&temp.0).err().unwrap();
        assert!(error.contains("layout.html"), "{error}");
        let temp = Temp::new("{{ date(article.date) }}");
        let error = Template::load(&temp.0)
            .unwrap()
            .render(&page(PageKind::Article))
            .unwrap_err();
        assert!(error.contains("invalid date"), "{error}");
        assert!(error.contains("layout.html"), "{error}");
        let temp = Temp::new("{{ missing }}");
        assert!(Template::load(&temp.0)
            .unwrap()
            .render(&page(PageKind::Article))
            .unwrap_err()
            .contains("undefined"));
        fs::remove_file(temp.0.join("templates/layout.html")).unwrap();
        assert!(Template::load(&temp.0)
            .err()
            .unwrap()
            .contains("layout.html"));
    }
}
