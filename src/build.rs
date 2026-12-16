use crate::content::{self, NavLink, Page};
use glob::{glob_with, MatchOptions};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Build the site with the content directory from `BLOG_CONTENT_DIR`, or `<root>/content`.
pub fn build(root: impl AsRef<Path>) -> Result<HashMap<String, Vec<u8>>, String> {
    let root = root.as_ref();
    build_with_content(root, content::content_dir(root))
}

/// Build the site from the given content directory. Leave the output directory unchanged.
pub fn build_with_content(
    root: impl AsRef<Path>,
    content_dir: impl AsRef<Path>,
) -> Result<HashMap<String, Vec<u8>>, String> {
    let root = root.as_ref();
    let content_dir = content_dir.as_ref();
    let domain = crate::config::site_domain(root)?;
    let layout_path = root.join("templates/layout.html");
    let template = crate::template::Template::parse_file(&layout_path)?;

    let mut files = HashMap::new();
    let mut outputs = HashMap::new();
    let mut pages = HashMap::new();

    for file in glob_paths(&content_dir.join("*/*.md"))? {
        let Some(directory) = file.parent().and_then(Path::file_name) else {
            continue;
        };
        let name = directory.to_string_lossy().into_owned();
        if file
            .file_name()
            .is_none_or(|filename| filename.to_string_lossy() != format!("{name}.md"))
        {
            continue;
        }

        let mut article = content::read_article(&file, "", "page")?;
        if !valid_permalink(&article.permalink) {
            return Err(format!(
                "{}: invalid permalink {}",
                file.display(),
                crate::config::go_quote(&article.permalink)
            ));
        }
        article.url = article.permalink.clone();
        pages.insert(name, article);
    }

    let home = pages
        .get("home")
        .ok_or_else(|| "home/home.md must have permalink /".to_owned())?;
    if home.url != "/" {
        return Err("home/home.md must have permalink /".to_owned());
    }

    let mut nav = Vec::new();
    for name in ["home", "writing", "book-shelf", "projects"] {
        let article = pages
            .get(name)
            .ok_or_else(|| format!("missing navigation page {name}/{name}.md"))?;
        nav.push(NavLink {
            title: if name == "home" {
                "home".to_owned()
            } else {
                article.title.clone()
            },
            url: article.url.clone(),
        });
    }

    let mut sitemap_urls = Vec::new();
    let mut render = |url: &str, mut page: Page| -> Result<(), String> {
        page.site_title = home.title.clone();
        page.writing_url = pages["writing"].url.clone();
        page.nav = nav.clone();
        page.description = crate::seo::article_description(&page.article);
        if page.article.substack.is_empty() {
            page.canonical = crate::seo::canonical_url(&domain, url);
        }

        let rendered = template.render(&page)?;
        let rendered = crate::links::external_links(&rendered)?;
        add_output(url, rendered.into_bytes(), &mut files, &mut outputs)?;
        if !page.canonical.is_empty() {
            sitemap_urls.push(page.canonical);
        }
        Ok(())
    };

    let book_years = content::read_books(content_dir)?;
    let mut articles = Vec::new();
    for directory in ["writing/posts", "writing/newsletter"] {
        let files = glob_paths(&content_dir.join(directory).join("*.md"))?;
        for result in read_articles_parallel(&files, &pages["writing"].url) {
            if let Some(article) = result? {
                articles.push(article);
            }
        }
    }

    articles.sort_by(|left, right| {
        right
            .date
            .cmp(&left.date)
            .then_with(|| left.url.cmp(&right.url))
    });

    for index in 0..articles.len() {
        let article = articles[index].clone();
        let page = Page {
            title: article.title.clone(),
            kind: "article".to_owned(),
            article,
            previous: articles.get(index + 1).cloned(),
            next: index
                .checked_sub(1)
                .map(|previous| articles[previous].clone()),
            ..Page::default()
        };
        render(&page.article.url.clone(), page)?;
    }

    let recent = &articles[..articles.len().min(5)];
    for (name, article) in &pages {
        let (kind, years, page_books) = match name.as_str() {
            "home" => ("home", content::group_by_year(recent), Vec::new()),
            "writing" => ("writing", content::group_by_year(&articles), Vec::new()),
            "book-shelf" => ("books", Vec::new(), book_years.clone()),
            _ => ("page", Vec::new(), Vec::new()),
        };
        let page = Page {
            title: article.title.clone(),
            kind: kind.to_owned(),
            article: article.clone(),
            years,
            book_years: page_books,
            ..Page::default()
        };
        render(&article.url, page)?;
    }

    let sitemap = crate::seo::make_sitemap(&mut sitemap_urls);
    add_output("/sitemap.xml", sitemap, &mut files, &mut outputs)?;

    for file in glob_paths(&content_dir.join("*.md"))? {
        let (article, body) = content::read_content(&file)?;
        if article.render == "raw" {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            add_output(&format!("/{name}"), body, &mut files, &mut outputs)?;
        }
    }

    let public = root.join("public");
    match fs::metadata(&public) {
        Ok(_) => walk_public(&public, &public, &mut files, &mut outputs)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{}: {error}", public.display())),
    }

    if !files.contains_key("/style.css") {
        return Err("missing public/style.css".to_owned());
    }
    Ok(files)
}

/// Remove the old `dist` tree and write every URL to its output path.
pub fn write_site(root: impl AsRef<Path>, files: &HashMap<String, Vec<u8>>) -> Result<(), String> {
    let output = root.as_ref().join("dist");
    match fs::symlink_metadata(&output) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            fs::remove_dir_all(&output)
                .map_err(|error| format!("{}: {error}", output.display()))?;
        }
        Ok(_) => {
            fs::remove_file(&output).map_err(|error| format!("{}: {error}", output.display()))?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{}: {error}", output.display())),
    }

    for (url, data) in files {
        let relative = output_name(url);
        let file = output.join(relative);
        let parent = file
            .parent()
            .ok_or_else(|| format!("{}: invalid output path", file.display()))?;
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        fs::write(&file, data).map_err(|error| format!("{}: {error}", file.display()))?;
    }
    Ok(())
}

fn glob_paths(pattern: &Path) -> Result<Vec<PathBuf>, String> {
    let pattern_text = pattern.to_string_lossy();
    let mut matches = glob_with(
        &pattern_text,
        MatchOptions {
            case_sensitive: true,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        },
    )
    .map_err(|error| error.to_string())?
    .collect::<Result<Vec<_>, _>>()
    .map_err(|error| error.to_string())?;
    matches.sort();
    Ok(matches)
}

fn add_output(
    url: &str,
    data: Vec<u8>,
    files: &mut HashMap<String, Vec<u8>>,
    outputs: &mut HashMap<String, String>,
) -> Result<(), String> {
    let name = output_name(url);
    for (existing, source) in outputs.iter() {
        if name == *existing
            || name.starts_with(&format!("{existing}/"))
            || existing.starts_with(&format!("{name}/"))
        {
            return Err(format!("output conflict: {source} and {url}"));
        }
    }
    if url == "/__reload" || url == "/__reload/" {
        return Err(format!("reserved output path: {url}"));
    }
    outputs.insert(name, url.to_owned());
    files.insert(url.to_owned(), data);
    Ok(())
}

fn output_name(url: &str) -> String {
    let mut name = url.strip_prefix('/').unwrap_or(url).to_owned();
    if url.ends_with('/') {
        name.push_str("index.html");
    }
    name
}

fn read_articles_parallel(
    files: &[PathBuf],
    writing_url: &str,
) -> Vec<Result<Option<content::Article>, String>> {
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(8)
        .min(files.len());
    if workers <= 1 {
        return files
            .iter()
            .map(|file| read_build_article(file, writing_url))
            .collect();
    }

    let chunk_size = files.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let handles = files
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|file| read_build_article(file, writing_url))
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("article worker panicked"))
            .collect()
    })
}

fn read_build_article(file: &Path, writing_url: &str) -> Result<Option<content::Article>, String> {
    let slug = file
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .strip_suffix(".md")
        .unwrap_or_default()
        .to_owned();
    if slug.is_empty() || slug == "." || slug == ".." {
        return Err(format!("{}: invalid filename", file.display()));
    }

    let default_url = format!("{writing_url}{slug}/");
    let mut article = content::read_article(file, &default_url, "article")?;
    if article.published == Some(false) {
        return Ok(None);
    }
    if !article.permalink.is_empty() {
        if article.permalink == "/" || !valid_permalink(&article.permalink) {
            return Err(format!(
                "{}: invalid permalink {}",
                file.display(),
                crate::config::go_quote(&article.permalink)
            ));
        }
        article.url = format!("{writing_url}{}", article.permalink.trim_start_matches('/'));
    }
    Ok(Some(article))
}

fn valid_permalink(route: &str) -> bool {
    if !route.starts_with('/')
        || route.starts_with("//")
        || !route.ends_with('/')
        || route.chars().any(|character| {
            matches!(
                character,
                '\\' | '?' | '#' | '%' | '\0' | '\r' | '\n' | '\t'
            )
        })
    {
        return false;
    }
    if route == "/" {
        return true;
    }
    route
        .strip_prefix('/')
        .and_then(|route| route.strip_suffix('/'))
        .is_some_and(|route| {
            !route.is_empty()
                && route
                    .split('/')
                    .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
        })
}

fn walk_public(
    public: &Path,
    file: &Path,
    files: &mut HashMap<String, Vec<u8>>,
    outputs: &mut HashMap<String, String>,
) -> Result<(), String> {
    let metadata =
        fs::symlink_metadata(file).map_err(|error| format!("{}: {error}", file.display()))?;
    if metadata.is_dir() {
        let mut entries = fs::read_dir(file)
            .map_err(|error| format!("{}: {error}", file.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("{}: {error}", file.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            walk_public(public, &entry.path(), files, outputs)?;
        }
        return Ok(());
    }
    if !metadata.is_file() {
        return Err(format!("{}: not a regular file", file.display()));
    }
    let relative = file
        .strip_prefix(public)
        .map_err(|error| error.to_string())?;
    let name = if relative.as_os_str().is_empty() {
        ".".to_owned()
    } else {
        relative.to_string_lossy().replace('\\', "/")
    };
    let data = fs::read(file).map_err(|error| format!("{}: {error}", file.display()))?;
    add_output(&format!("/{name}"), data, files, outputs)
}

#[cfg(test)]
mod tests {
    use super::{build, build_with_content, write_site};
    use std::collections::HashMap;
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TestRoot(PathBuf);

    impl TestRoot {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("go-blog-build-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test root");
            Self(path)
        }

        fn put(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
            put(&self.0, name, contents);
            self.0.join(name)
        }

        fn build_content(&self) -> PathBuf {
            self.0.join("content")
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn put(root: &Path, name: &str, contents: impl AsRef<[u8]>) {
        let file = root.join(name);
        fs::create_dir_all(file.parent().expect("file parent")).expect("create parent");
        fs::write(file, contents).expect("write file");
    }

    fn fixture() -> TestRoot {
        let root = TestRoot::new();
        let project = Path::new(env!("CARGO_MANIFEST_DIR"));
        let layout = fs::read(project.join("templates/layout.html")).expect("read layout");
        root.put("templates/layout.html", layout);
        root.put("site.yaml", "domain: test.example.org\n");
        root.put("public/style.css", "body {}\n");
        root.put("public/favicon.ico", b"icon");
        root.put("public/theme-mode.js", b"theme");
        root.put("public/font-mode.js", b"font");
        root.put("public/newsletter-links.js", b"newsletter");
        root.put(
            "content/home/home.md",
            "---\ntitle: Test Blog\npermalink: /\n---\nHello **world**.\n",
        );
        root.put(
            "content/writing/writing.md",
            "---\ntitle: writing\npermalink: /writing/\n---\nWriting introduction.\n",
        );
        root.put(
            "content/projects/projects.md",
            "---\ntitle: projects\npermalink: /projects/\n---\n- https://example.com\n",
        );
        root.put(
            "content/pronounce/pronounce.md",
            "---\ntitle: pronounce\npermalink: /pronounce/\n---\n<audio controls></audio>\n",
        );
        root.put(
            "content/book-shelf/book-shelf.md",
            "---\ntitle: book shelf\npermalink: /book-shelf/\n---\nBooks I have read.\n",
        );
        root.put(
            "content/extra/extra.md",
            "---\ntitle: Extra\npermalink: /new-path/\n---\nExtra page.\n",
        );
        root.put("content/resume.md", "---\nrender: raw\n---\n# Resume\n");
        root.put(
            "content/book-shelf/books/older.md",
            "---\ntitle: Older Book\nauthor: First Author\ndate: 2020-01-01\n---\nOlder notes.\n",
        );
        root.put("content/book-shelf/books/newer.md", "---\ntitle: \"A Newer's Book\"\nauthor: Second Author\ndate: 2026-04-25\n---\n**Newer notes.**\n");
        root.put(
            "content/book-shelf/books/middle.md",
            "---\ntitle: Middle Book\nauthor: Third Author\ndate: 2026-02-02\n---\nMiddle notes.\n",
        );
        root.put("content/book-shelf/books/oldest.md", "---\ntitle: Oldest Book\nauthor: Fourth Author\ndate: 2018-12-31\n---\nOldest notes.\n");
        root.put("content/writing/posts/first.md", "---\ntitle: 'First & best'\ndate: 2020-01-01\n---\n[Section](#ui-design)\n\n## UI Design\n");
        root.put(
            "content/writing/posts/draft.md",
            "---\ntitle: Draft\ndate: 2024-01-01\npublished: false\n---\nPrivate\n",
        );
        root.put(
            "content/writing/newsletter/latest.md",
            "---\ntitle: Latest\ndate: 2026-04-16\n---\nNews\n",
        );
        root.put("content/writing/newsletter/february.md", "---\ntitle: February 2026\ndate: 2026-03-13\nsubstack: 'https://example.com/p/february?one=1&two=2'\n---\nNews\n");
        root.put("public/assets/photo.txt", "photo");
        root
    }

    fn build_fixture(root: &TestRoot) -> HashMap<String, Vec<u8>> {
        build_with_content(&root.0, root.build_content()).expect("build fixture")
    }

    fn text(files: &HashMap<String, Vec<u8>>, url: &str) -> String {
        String::from_utf8(files[url].clone()).expect("UTF-8 output")
    }

    fn marked_link(link: &str, new_tab: bool) -> String {
        const ICON: &str = "<svg class=\"external-link-icon\" viewBox=\"0 0 16 16\" aria-hidden=\"true\"><path d=\"M9 3h4v4M13 3 7 9M13 9v4H3V3h4\"/></svg>";
        let description = if new_tab {
            "external link, opens in a new tab"
        } else {
            "external link"
        };
        let link = link.replacen(">", " data-external-link-icon=\"\">", 1);
        link.replacen(
            "</a>",
            &format!("{ICON}<span class=\"visually-hidden\"> ({description})</span></a>"),
            1,
        )
    }

    #[test]
    fn builds_pages_articles_books_and_assets() {
        let root = fixture();
        let files = build_fixture(&root);
        for url in [
            "/",
            "/projects/",
            "/pronounce/",
            "/book-shelf/",
            "/writing/",
            "/new-path/",
            "/resume.md",
            "/writing/first/",
            "/writing/latest/",
            "/writing/february/",
            "/favicon.ico",
            "/style.css",
            "/theme-mode.js",
            "/font-mode.js",
            "/newsletter-links.js",
            "/assets/photo.txt",
            "/sitemap.xml",
        ] {
            assert!(files.contains_key(url), "missing {url}");
        }
        for url in [
            "/about/",
            "/extra/",
            "/writing/draft/",
            "/first/",
            "/newsletter/latest/",
        ] {
            assert!(!files.contains_key(url), "unexpected output at {url}");
        }

        let writing = text(&files, "/writing/");
        assert!(!writing.contains("Draft"));
        assert!(writing.contains("First &amp; best"));
        assert!(writing.find("Latest").unwrap() < writing.find("First &amp; best").unwrap());
        assert_eq!(writing.matches("<h2>2026</h2>").count(), 1);
        assert!(writing.contains("<h2>2020</h2>"));
        assert!(writing.contains("<a href=\"/writing/first/\">First &amp; best</a>"));
        assert!(writing.contains("<a href=\"/writing/latest/\">Latest</a>"));
        assert!(writing.contains("data-newsletter-substack"));
        assert!(writing.contains("class=\"external-link-icon\""));
        assert!(!writing.contains("<small>"));

        let home = text(&files, "/");
        assert!(home.contains("<title>Test Blog</title>"));
        assert!(home.contains("<h1>Test Blog</h1>"));
        assert!(home.contains("<h2>recent writing</h2>"));
        assert!(!home.contains("<h2>2026</h2>"));
        assert!(!home.contains("<h2>2020</h2>"));
        assert_eq!(home.matches("<ul class=\"articles\">").count(), 1);
        assert!(home.contains("Hello <strong>world</strong>"));
        assert!(writing.contains("Writing introduction."));
        assert!(text(&files, "/pronounce/").contains("<audio controls>"));
        assert!(text(&files, "/new-path/").contains("Extra page."));
        assert_eq!(text(&files, "/resume.md"), "# Resume\n");
        assert!(!text(&files, "/new-path/").contains("class=\"article-header\""));
        assert!(text(&files, "/projects/").contains("<h1>projects</h1>"));

        let post = text(&files, "/writing/first/");
        assert!(post.contains("<title>First &amp; best | Test Blog</title>"));
        assert!(post.contains("<h1>First &amp; best</h1>"));
        assert!(post.contains("<a href=\"#ui-design\">Section</a>"));
        assert!(post.contains("<h2 id=\"ui-design\">UI Design</h2>"));
        assert!(post.contains("<a href=\"/\">home</a> · <a href=\"/writing/\">writing</a>"));
        assert!(home.contains("<button id=\"theme-toggle\""));
        assert!(!post.contains("id=\"theme-toggle\""));
        for page in [&home, &writing, &post] {
            assert!(page.contains("<link rel=\"icon\" href=\"/favicon.ico\">"));
            assert!(page.contains("<script src=\"/theme-mode.js\"></script>"));
            assert!(page.contains("<script src=\"/newsletter-links.js\"></script>"));
            assert!(page.contains("<script src=\"/font-mode.js\"></script>"));
            assert!(
                page.find("<script src=\"/font-mode.js\"></script>")
                    .unwrap()
                    < page.find("<link rel=\"stylesheet\"").unwrap()
            );
            assert!(!page.contains("__reload"));
        }
        assert!(text(&files, "/writing/latest/").contains("april 16, 2026"));
        assert!(!text(&files, "/writing/latest/").contains(" · newsletter"));

        let shelf = text(&files, "/book-shelf/");
        assert!(shelf.contains("<h1>book shelf</h1>"));
        assert!(shelf.contains("<h2>2026</h2>"));
        assert!(shelf.contains("id=\"a-newers-book\""));
        assert!(shelf.contains("<strong>Newer notes.</strong>"));
        assert!(shelf.find("A Newer&#39;s Book").unwrap() < shelf.find("Middle Book").unwrap());
        assert!(shelf.find("Middle Book").unwrap() < shelf.find("Older Book").unwrap());
        assert!(shelf.find("Older Book").unwrap() < shelf.find("Oldest Book").unwrap());
        assert!(!shelf.contains("datetime=\"2018-12-31\""));
    }

    #[test]
    fn writes_site_and_removes_stale_output() {
        let root = fixture();
        let files = build_fixture(&root);
        root.put("dist/stale.txt", "old");
        write_site(&root.0, &files).unwrap();
        assert!(!root.0.join("dist/stale.txt").exists());
        let output = fs::read_to_string(root.0.join("dist/writing/latest/index.html")).unwrap();
        assert!(output.contains("News"));
    }

    #[test]
    fn honors_explicit_content_directory_without_reading_dotenv() {
        let root = fixture();
        let external = TestRoot::new();
        for name in [
            "home/home.md",
            "writing/writing.md",
            "projects/projects.md",
            "book-shelf/book-shelf.md",
        ] {
            let from = root.build_content().join(name);
            let to = external.build_content().join(name);
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::copy(from, to).unwrap();
        }
        external.put(
            "content/writing/posts/external.md",
            "---\ntitle: External\ndate: 2024-01-01\n---\nExternal content.\n",
        );
        root.put(".env.local", "not a valid assignment\n");
        let files = build_with_content(&root.0, external.build_content()).unwrap();
        assert!(text(&files, "/writing/external/").contains("External content."));
        assert!(!files.contains_key("/writing/first/"));
    }

    #[test]
    fn build_uses_external_content_directory_from_environment() {
        if let Some(root) = env::var_os("BLOG_TEST_EXTERNAL_ROOT") {
            let root = Path::new(&root);
            let external = Path::new(&env::var_os("BLOG_CONTENT_DIR").unwrap()).to_path_buf();
            let before = crate::dev::fingerprint(root).unwrap();
            let files = build(root).unwrap();
            assert!(text(&files, "/writing/external/").contains("External content."));
            assert!(!files.contains_key("/writing/first/"));
            fs::write(external.join("writing/posts/added.md"), "added content").unwrap();
            let after = crate::dev::fingerprint(root).unwrap();
            assert_ne!(
                before, after,
                "external content changes must affect the fingerprint"
            );
            return;
        }

        let root = fixture();
        let external = TestRoot::new();
        for name in [
            "home/home.md",
            "writing/writing.md",
            "projects/projects.md",
            "book-shelf/book-shelf.md",
        ] {
            let contents = fs::read(root.build_content().join(name)).unwrap();
            external.put(&format!("content/{name}"), contents);
        }
        external.put(
            "content/writing/posts/external.md",
            "---\ntitle: External\ndate: 2024-01-01\n---\nExternal content.\n",
        );

        let status = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "build::tests::build_uses_external_content_directory_from_environment",
            ])
            .env("BLOG_TEST_EXTERNAL_ROOT", &root.0)
            .env("BLOG_CONTENT_DIR", external.build_content())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn rejects_invalid_content_and_output_conflicts() {
        let root = fixture();
        root.put(
            "content/writing/posts/first.md",
            "---\ntitle: First\ndate: invalid\n---\nBody\n",
        );
        assert!(build_with_content(&root.0, root.build_content()).is_err());

        root.put(
            "content/writing/posts/first.md",
            "---\ntitle: First\ndate: 2020-01-01\n---\nBody\n",
        );
        root.put(
            "content/writing/newsletter/first.md",
            "---\ntitle: First\ndate: 2020-01-01\n---\nBody\n",
        );
        assert!(build_with_content(&root.0, root.build_content())
            .unwrap_err()
            .contains("output conflict"));

        let root = fixture();
        root.put("public/writing/index.html", "conflict");
        assert!(build_with_content(&root.0, root.build_content())
            .unwrap_err()
            .contains("output conflict"));
    }

    #[test]
    fn preserves_article_error_order_in_parallel_batches() {
        let root = fixture();
        root.put(
            "content/writing/posts/.md",
            "---\ntitle: Hidden\ndate: 2020-01-01\n---\nBody\n",
        );
        root.put(
            "content/writing/posts/a.md",
            "---\ntitle: A\ndate: invalid\n---\nBody\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(
            error.ends_with("/writing/posts/.md: invalid filename"),
            "{error}"
        );

        let root = fixture();
        root.put(
            "content/writing/posts/a.md",
            "---\ntitle: A\ndate: 2026-01-01\npermalink: /bad\n---\nBody\n",
        );
        root.put(
            "content/writing/posts/b.md",
            "---\ndate: 2026-01-02\n---\nBody\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(
            error.contains("/writing/posts/a.md: invalid permalink"),
            "{error}"
        );
    }

    #[test]
    fn handles_page_and_post_permalinks_and_navigation() {
        let root = fixture();
        root.put(
            "content/writing/writing.md",
            "---\ntitle: Essays\npermalink: /essays/\n---\nIntroduction.\n",
        );
        root.put("content/writing/posts/downloading my newsletter.md", "---\ntitle: Downloading my newsletter\ndate: 2026-04-17\npermalink: /downloading-my-newsletter/\n---\nPost body.\n");
        root.put("content/writing/newsletter/latest.md", "---\ntitle: Latest\ndate: 2026-04-16\npermalink: /issue/latest/\n---\nNewsletter body.\n");
        let files = build_fixture(&root);
        for url in [
            "/essays/",
            "/essays/downloading-my-newsletter/",
            "/essays/issue/latest/",
        ] {
            assert!(files.contains_key(url), "missing {url}");
        }
        for url in [
            "/writing/downloading my newsletter/",
            "/writing/latest/",
            "/downloading-my-newsletter/",
            "/issue/latest/",
        ] {
            assert!(!files.contains_key(url), "unexpected output at {url}");
        }
        let post = text(&files, "/essays/downloading-my-newsletter/");
        let newsletter = text(&files, "/essays/issue/latest/");
        assert!(text(&files, "/").contains("href=\"/essays/issue/latest/\""));
        assert!(text(&files, "/essays/").contains("href=\"/essays/issue/latest/\""));
        assert!(post.contains("href=\"/essays/issue/latest/\" rel=\"prev\""));
        assert!(newsletter.contains("href=\"/essays/downloading-my-newsletter/\" rel=\"next\""));
        assert!(post.contains("href=\"/essays/issue/latest/\" rel=\"prev\""));
        assert!(newsletter.contains("data-newsletter-local hidden"));
        assert!(post.contains("<link rel=\"canonical\" href=\"https://test.example.org/essays/downloading-my-newsletter/\">"));
        assert!(text(&files, "/sitemap.xml")
            .contains("https://test.example.org/essays/downloading-my-newsletter/"));
    }

    #[test]
    fn rejects_invalid_post_and_page_permalinks() {
        for (permalink, expected) in [
            ("/", "invalid permalink"),
            ("//", "invalid permalink"),
            ("relative/", "invalid permalink"),
            ("/no-slash", "invalid permalink"),
            ("/../escape/", "invalid permalink"),
            ("/first/", "output conflict"),
        ] {
            let root = fixture();
            root.put(
                "content/writing/posts/other.md",
                format!(
                "---\ntitle: Other\ndate: 2026-01-01\npermalink: {permalink}\n---\nPost body.\n"
            ),
            );
            let error = build_with_content(&root.0, root.build_content()).unwrap_err();
            assert!(error.contains(expected), "{permalink}: {error}");
        }

        for permalink in [
            "",
            "relative/",
            "/no-slash",
            "/../escape/",
            "/a/../b/",
            "/%2e%2e/",
            "/query/?q=x",
            "/__reload/",
            "/writing/",
        ] {
            let root = fixture();
            root.put(
                "content/extra/extra.md",
                format!("---\ntitle: Extra\npermalink: {permalink}\n---\nBody\n"),
            );
            assert!(
                build_with_content(&root.0, root.build_content()).is_err(),
                "accepted {permalink}"
            );
        }
    }

    #[test]
    fn publishes_raw_content_only_when_requested() {
        let root = fixture();
        root.put(
            "content/resume.md",
            "---\r\nrender: raw\r\n---\r\n\r\n# Resume\r\n",
        );
        root.put("content/private.md", "---\nrender: none\n---\nPrivate\n");
        let files = build_fixture(&root);
        assert_eq!(files["/resume.md"], b"\r\n# Resume\r\n");
        assert!(!files.contains_key("/private.md"));
        root.put("public/resume.md", "duplicate");
        assert!(build_with_content(&root.0, root.build_content())
            .unwrap_err()
            .contains("output conflict"));
    }

    #[test]
    fn copies_mermaid_and_font_assets() {
        let root = fixture();
        root.put(
            "content/writing/posts/diagram.md",
            "---\ntitle: Diagram\ndate: 2020-01-01\n---\n```mermaid\nflowchart LR\n  A --> B\n```\n",
        );
        for asset in [
            "public/mermaid.js",
            "public/vendor/pele/1.13.0/pele.js",
            "public/vendor/pele/1.13.0/LICENSE",
            "public/fonts/GeistSerif-Regular.woff2",
            "public/fonts/OFL.txt",
            "public/fonts/LibreBaskerville-OFL.txt",
            "public/fonts/libre-baskerville-latin-wght-normal.woff2",
            "public/fonts/libre-baskerville-latin-wght-italic.woff2",
            "public/fonts/libre-baskerville-latin-ext-wght-normal.woff2",
            "public/fonts/libre-baskerville-latin-ext-wght-italic.woff2",
        ] {
            root.put(asset, b"asset");
        }
        root.put(
            "public/style.css",
            r#"font: 1rem/1.6 "Geist Serif", "Geist Serif Fallback", Times, "Times New Roman", serif;
font-family: "Geist Serif Fallback"; src: local("Times New Roman"), local("Times"); size-adjust: 110%;
:root[data-font="baskerville"] body { font-family: "Libre Baskerville"; }
:root[data-font="times"] body { font-family: Times; }
url("/fonts/GeistSerif-Regular.woff2") url("/fonts/libre-baskerville-latin-wght-normal.woff2") url("/fonts/libre-baskerville-latin-wght-italic.woff2") url("/fonts/libre-baskerville-latin-ext-wght-normal.woff2") url("/fonts/libre-baskerville-latin-ext-wght-italic.woff2")
"#,
        );

        let files = build_fixture(&root);
        for asset in [
            "/mermaid.js",
            "/vendor/pele/1.13.0/pele.js",
            "/vendor/pele/1.13.0/LICENSE",
            "/fonts/GeistSerif-Regular.woff2",
            "/fonts/OFL.txt",
            "/fonts/LibreBaskerville-OFL.txt",
            "/fonts/libre-baskerville-latin-wght-normal.woff2",
            "/fonts/libre-baskerville-latin-wght-italic.woff2",
            "/fonts/libre-baskerville-latin-ext-wght-normal.woff2",
            "/fonts/libre-baskerville-latin-ext-wght-italic.woff2",
        ] {
            assert!(!files[asset].is_empty(), "missing asset {asset}");
        }
        let diagram = text(&files, "/writing/diagram/");
        assert!(diagram.contains(
            r#"<code class="language-mermaid">flowchart LR
  A --&gt; B
</code>"#
        ));
        assert!(diagram.contains(r#"<script type="module" src="/mermaid.js"></script>"#));
        let css = text(&files, "/style.css");
        for value in [
            r#"font: 1rem/1.6 "Geist Serif", "Geist Serif Fallback", Times, "Times New Roman", serif"#,
            r#"font-family: "Geist Serif Fallback""#,
            r#"src: local("Times New Roman"), local("Times")"#,
            "size-adjust: 110%",
            r#":root[data-font="baskerville"] body { font-family: "Libre Baskerville""#,
            r#":root[data-font="times"] body { font-family: Times"#,
        ] {
            assert!(css.contains(value), "stylesheet lacks {value}");
        }
        for font in [
            "/fonts/GeistSerif-Regular.woff2",
            "/fonts/libre-baskerville-latin-wght-normal.woff2",
            "/fonts/libre-baskerville-latin-wght-italic.woff2",
            "/fonts/libre-baskerville-latin-ext-wght-normal.woff2",
            "/fonts/libre-baskerville-latin-ext-wght-italic.woff2",
        ] {
            assert!(css.contains(&format!("url(\"{font}\")")));
        }
    }

    #[cfg(unix)]
    #[test]
    fn public_walk_reports_the_first_lexical_error() {
        use std::os::unix::fs::symlink;
        let root = fixture();
        symlink("missing", root.0.join("public/z-symlink")).unwrap();
        root.put("public/sitemap.xml", "conflict");
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(
            error.contains("output conflict: /sitemap.xml and /sitemap.xml"),
            "{error}"
        );
    }

    #[test]
    fn requires_a_stylesheet_and_does_not_add_default_error_pages() {
        let root = fixture();
        fs::remove_file(root.0.join("public/style.css")).unwrap();
        assert!(build_with_content(&root.0, root.build_content())
            .unwrap_err()
            .contains("missing public/style.css"));

        let root = fixture();
        let files = build_fixture(&root);
        assert!(!files.contains_key("/404.html"));
        assert!(!files.contains_key("/robots.txt"));
    }

    #[test]
    fn build_seo_metadata_and_sitemap() {
        let root = fixture();
        root.put(
            "content/writing/posts/first.md",
            "---\ntitle: 'First & best'\ndate: 2020-01-01\ndescription: 'A <good> & \"useful\" post'\n---\nBody.\n",
        );
        root.put(
            "content/writing/posts/café & tea.md",
            "---\ntitle: Tea\ndate: 2020-01-01\n---\nTea.\n",
        );
        let files = build_fixture(&root);
        let mut canonical_errors = Vec::new();
        for (path, description, canonical) in [
            ("/", "Hello world.", "https://test.example.org/"),
            (
                "/writing/",
                "Writing introduction.",
                "https://test.example.org/writing/",
            ),
            (
                "/writing/first/",
                "A &lt;good&gt; &amp; &#34;useful&#34; post",
                "https://test.example.org/writing/first/",
            ),
            (
                "/writing/café & tea/",
                "Tea.",
                "https://test.example.org/writing/caf%C3%A9%20&amp;%20tea/",
            ),
        ] {
            let page = text(&files, path);
            assert!(
                page.contains(&format!(
                    "<meta name=\"description\" content=\"{description}\">"
                )),
                "incorrect description for {path}"
            );
            if !page.contains(&format!("<link rel=\"canonical\" href=\"{canonical}\">")) {
                canonical_errors.push(format!("{path}: expected {canonical}"));
            }
        }

        let substack = text(&files, "/writing/february/");
        assert!(!substack.contains("rel=\"canonical\""));
        assert!(substack.contains("<meta name=\"description\""));

        let sitemap = text(&files, "/sitemap.xml");
        assert!(sitemap.contains("xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\""));
        let locations = sitemap
            .lines()
            .filter_map(|line| line.trim().strip_prefix("<loc>"))
            .filter_map(|location| location.strip_suffix("</loc>"))
            .collect::<Vec<_>>();
        assert!(locations.windows(2).all(|pair| pair[0] <= pair[1]));
        for location in [
            "https://test.example.org/",
            "https://test.example.org/writing/first/",
            "https://test.example.org/writing/caf%C3%A9%20&amp;%20tea/",
        ] {
            assert!(sitemap.contains(&format!("<loc>{location}</loc>")));
        }
        for location in [
            "https://test.example.org/writing/february/",
            "https://test.example.org/writing/draft/",
            "https://test.example.org/resume.md",
        ] {
            assert!(!sitemap.contains(location));
        }
        assert!(
            canonical_errors.is_empty(),
            "{}",
            canonical_errors.join("; ")
        );
    }

    #[test]
    fn fingerprint_tracks_layout_and_stylesheet_changes() {
        let root = fixture();
        let mut stamp = crate::dev::fingerprint(&root.0).unwrap();
        for (path, contents) in [
            ("templates/layout.html", "changed layout"),
            ("public/style.css", "changed stylesheet"),
        ] {
            root.put(path, contents);
            let next = crate::dev::fingerprint(&root.0).unwrap();
            assert_ne!(stamp, next, "change to {path} must affect the fingerprint");
            stamp = next;
        }
    }

    #[test]
    fn site_config_changes_apply_to_each_build() {
        let root = fixture();
        let first_stamp = crate::dev::fingerprint(&root.0).unwrap();
        let first = build_fixture(&root);
        assert!(text(&first, "/")
            .contains("<link rel=\"canonical\" href=\"https://test.example.org/\">"));

        root.put("site.yaml", "domain: new-blog.example.org\n");
        let updated_stamp = crate::dev::fingerprint(&root.0).unwrap();
        assert_ne!(
            first_stamp, updated_stamp,
            "site config changes must affect the fingerprint"
        );
        let updated = build_fixture(&root);
        assert!(text(&updated, "/")
            .contains("<link rel=\"canonical\" href=\"https://new-blog.example.org/\">"));
        assert!(text(&updated, "/sitemap.xml").contains("https://new-blog.example.org/"));
        assert!(!text(&updated, "/sitemap.xml").contains("https://test.example.org/"));

        fs::remove_file(root.0.join("site.yaml")).unwrap();
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains("site.yaml"), "{error}");
    }

    #[test]
    fn comments_are_removed_from_rendered_pages_but_not_raw_content() {
        let root = fixture();
        root.put(
            "content/writing/posts/first.md",
            "---\ntitle: First\ndate: 2020-01-01\n---\n%%Secret introduction%%\n\nPublic %%private%% text.\n\n`%%example%%`\n",
        );
        root.put(
            "content/resume.md",
            "---\nrender: raw\n---\n%%raw content%%\n",
        );

        let files = build_fixture(&root);
        let page = text(&files, "/writing/first/");
        assert!(!page.contains("Secret"));
        assert!(!page.contains("private"));
        assert!(page.contains("<meta name=\"description\" content=\"Public text.\">"));
        assert!(page.contains("<code>%%example%%</code>"));
        assert_eq!(files["/resume.md"], b"%%raw content%%\n");

        let post = root.put(
            "content/writing/posts/first.md",
            "---\ntitle: First\ndate: 2020-01-01\n---\n%%private\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains(&post.display().to_string()), "{error}");
        assert!(error.contains("unclosed %% comment"), "{error}");
    }

    #[test]
    fn build_marks_external_links() {
        let root = fixture();
        root.put(
            "content/home/home.md",
            "---\ntitle: Test Blog\npermalink: /\n---\n[External](https://example.com) [Internal](/writing/) [Own](https://www.mysite.test) https://example.org\n\n<a href=\"https://example.net\" rel=\"author\">raw link</a>\n",
        );
        let files = build_fixture(&root);
        let home = text(&files, "/");
        for want in [
            marked_link(
                r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer">External</a>"#,
                true,
            ),
            r#"<a href="/writing/">Internal</a>"#.to_owned(),
            marked_link(
                r#"<a href="https://www.mysite.test" target="_blank" rel="noopener noreferrer">Own</a>"#,
                true,
            ),
            marked_link(
                r#"<a href="https://example.org" target="_blank" rel="noopener noreferrer">https://example.org</a>"#,
                true,
            ),
            marked_link(
                r#"<a href="https://example.net" rel="author noopener noreferrer" target="_blank">raw link</a>"#,
                true,
            ),
        ] {
            assert!(home.contains(&want), "homepage lacks {want}");
        }
    }

    #[test]
    fn post_navigation_tracks_sorted_articles() {
        const MARKER: &str = "<nav class=\"post-nav\" aria-label=\"Post navigation\">";
        let root = fixture();
        root.put(
            "content/writing/writing.md",
            "---\ntitle: Essays\npermalink: /essays/\n---\nIntroduction.\n",
        );
        root.put(
            "content/writing/posts/alpha.md",
            "---\ntitle: Alpha\ndate: 2026-04-16\n---\nBody\n",
        );
        let files = build_fixture(&root);
        let cases: [(&str, Vec<String>); 4] = [
            (
                "/essays/alpha/",
                vec![r#"<a href="/essays/latest/" rel="prev"><span aria-hidden="true">←&nbsp;</span>Latest</a>"#.to_owned()],
            ),
            (
                "/essays/latest/",
                vec![
                    marked_link(
                        r#"<a href="https://example.com/p/february?one=1&amp;two=2" target="_blank" rel="prev noopener noreferrer" data-newsletter-substack=""><span aria-hidden="true">←&nbsp;</span>February 2026</a>"#,
                        true,
                    ),
                    r#"<a href="/essays/february/" rel="prev" data-newsletter-local hidden><span aria-hidden="true">←&nbsp;</span>February 2026</a>"#.to_owned(),
                    r#"<a href="/essays/alpha/" rel="next">Alpha<span aria-hidden="true">&nbsp;→</span></a>"#.to_owned(),
                ],
            ),
            (
                "/essays/february/",
                vec![
                    r#"<a href="/essays/first/" rel="prev"><span aria-hidden="true">←&nbsp;</span>First &amp; best</a>"#.to_owned(),
                    r#"<a href="/essays/latest/" rel="next">Latest<span aria-hidden="true">&nbsp;→</span></a>"#.to_owned(),
                ],
            ),
            (
                "/essays/first/",
                vec![
                    marked_link(
                        r#"<a href="https://example.com/p/february?one=1&amp;two=2" target="_blank" rel="next noopener noreferrer" data-newsletter-substack="">February 2026<span aria-hidden="true">&nbsp;→</span></a>"#,
                        true,
                    ),
                    r#"<a href="/essays/february/" rel="next" data-newsletter-local hidden>February 2026<span aria-hidden="true">&nbsp;→</span></a>"#.to_owned(),
                ],
            ),
        ];
        for (url, links) in cases {
            let page = text(&files, url);
            let (before, rest) = page.split_once(MARKER).expect("post navigation");
            let (navigation, _) = rest.split_once("</nav>").expect("closed post navigation");
            assert!(
                before.contains("</article>"),
                "navigation precedes article at {url}"
            );
            assert_eq!(navigation.matches("<a ").count(), links.len(), "{url}");
            for link in links {
                assert!(navigation.contains(&link), "{url} navigation lacks {link}");
            }
        }
        for url in ["/", "/essays/", "/projects/", "/book-shelf/"] {
            assert!(
                !text(&files, url).contains(MARKER),
                "unexpected navigation at {url}"
            );
        }

        let root = fixture();
        for name in ["latest.md", "february.md"] {
            fs::remove_file(root.build_content().join("writing/newsletter").join(name)).unwrap();
        }
        let files = build_fixture(&root);
        assert!(!text(&files, "/writing/first/").contains(MARKER));
    }

    #[test]
    fn books_render_exact_markup_and_reject_invalid_metadata() {
        let root = fixture();
        let files = build_fixture(&root);
        let shelf = text(&files, "/book-shelf/");
        assert!(shelf.contains(
            r##"<header class="book-header"><h3><a href="#a-newers-book">A Newer&#39;s Book</a></h3> <span>by Second Author · <time datetime="2026-04-25">04.25</time></span></header>"##
        ));
        assert!(shelf.contains("<strong>Newer notes.</strong>"));

        root.put(
            "content/book-shelf/books/bad.md",
            "---\ntitle: Bad\ndate: 2026-01-01\n---\nNotes\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains("missing author"), "{error}");

        root.put(
            "content/book-shelf/books/bad.md",
            "---\ntitle: Bad\nauthor: Author\ndate: invalid\n---\nNotes\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains("invalid date"), "{error}");

        root.put(
            "content/book-shelf/books/bad.md",
            "---\ntitle: 'A Newers Book'\nauthor: Author\ndate: 2026-01-01\n---\nNotes\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains("duplicate book anchor"), "{error}");
    }

    #[test]
    fn unpublished_posts_validate_metadata_before_filtering() {
        let root = fixture();
        root.put(
            "content/writing/posts/private-invalid.md",
            "---\ntitle: Private\ndate: invalid\npublished: false\n---\nPrivate\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains("private-invalid.md"), "{error}");
        assert!(error.contains("invalid date"), "{error}");
    }

    #[test]
    fn rejects_sitemap_conflicts() {
        let root = fixture();
        root.put("public/sitemap.xml", "existing sitemap");
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains("output conflict"), "{error}");
    }

    #[test]
    fn rejects_reserved_page_and_asset_routes() {
        let root = fixture();
        root.put(
            "content/extra/extra.md",
            "---\ntitle: Extra\npermalink: /__reload/\n---\nBody\n",
        );
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(
            error.contains("reserved output path: /__reload/"),
            "{error}"
        );

        let root = fixture();
        root.put("public/__reload", "reserved");
        let error = build_with_content(&root.0, root.build_content()).unwrap_err();
        assert!(error.contains("reserved output path: /__reload"), "{error}");
    }
}
