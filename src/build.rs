use crate::content::{self, NavLink, Page};
use glob::{glob_with, MatchOptions};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Build the site with `BLOG_CONTENT_DIR`, or `<root>/content` when unset.
pub fn build(root: impl AsRef<Path>) -> Result<HashMap<String, Vec<u8>>, String> {
    let root = root.as_ref();
    build_with_content(root, content::content_dir(root))
}

/// Build the site from `content_dir` without changing the output directory.
pub fn build_with_content(
    root: impl AsRef<Path>,
    content_dir: impl AsRef<Path>,
) -> Result<HashMap<String, Vec<u8>>, String> {
    let root = root.as_ref();
    let content_dir = content_dir.as_ref();
    let domain = crate::config::site_domain(root)?;
    let template = crate::template::Template::parse_file(root.join("templates/layout.html"))?;
    let mut pages = BTreeMap::new();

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
    let nav = ["home", "writing", "book-shelf", "projects"]
        .into_iter()
        .map(|name| {
            let article = pages
                .get(name)
                .ok_or_else(|| format!("missing navigation page {name}/{name}.md"))?;
            Ok(NavLink {
                title: if name == "home" {
                    "home".to_owned()
                } else {
                    article.title.clone()
                },
                url: article.url.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let site_title = home.title.clone();
    let writing_url = pages["writing"].url.clone();
    let book_years = content::read_books(content_dir)?;
    let mut articles = Vec::new();

    for directory in ["writing/posts", "writing/newsletter"] {
        let files = glob_paths(&content_dir.join(directory).join("*.md"))?;
        articles.extend(
            read_articles_parallel(&files, &writing_url)
                .into_iter()
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .flatten(),
        );
    }
    articles.sort_by(|left, right| {
        right
            .date
            .cmp(&left.date)
            .then_with(|| left.url.cmp(&right.url))
    });

    let renderer = PageRenderer {
        template: &template,
        domain: &domain,
        site_title: &site_title,
        writing_url: &writing_url,
        nav: &nav,
    };
    let mut output = Outputs::default();
    let mut sitemap_urls = Vec::new();
    for rendered in render_articles_parallel(&articles, &renderer) {
        add_rendered_page(&mut output, &mut sitemap_urls, rendered?)?;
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
        add_rendered_page(&mut output, &mut sitemap_urls, renderer.render(page)?)?;
    }

    output.add("/sitemap.xml", crate::seo::make_sitemap(&mut sitemap_urls))?;
    for file in glob_paths(&content_dir.join("*.md"))? {
        let (article, body) = content::read_content(&file)?;
        if article.render == "raw" {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            output.add(&format!("/{name}"), body)?;
        }
    }
    copy_public(root, &mut output)?;

    if !output.files.contains_key("/style.css") {
        return Err("missing public/style.css".to_owned());
    }
    Ok(output.files)
}

/// Remove the old `dist` tree and write each URL to its output path.
pub fn write_site(root: impl AsRef<Path>, files: &HashMap<String, Vec<u8>>) -> Result<(), String> {
    for url in files.keys() {
        if !valid_output_url(url) {
            return Err(format!("invalid output path: {url}"));
        }
        if is_reserved_output_url(url) {
            return Err(format!("reserved output path: {url}"));
        }
    }

    let output = root.as_ref().join("dist");
    match fs::symlink_metadata(&output) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            fs::remove_dir_all(&output)
                .map_err(|error| format!("{}: {error}", output.display()))?;
        }
        Ok(_) => {
            fs::remove_file(&output).map_err(|error| format!("{}: {error}", output.display()))?
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{}: {error}", output.display())),
    }

    for (url, data) in files {
        let file = output.join(output_name(url));
        let parent = file
            .parent()
            .ok_or_else(|| format!("{}: invalid output path", file.display()))?;
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
        fs::write(&file, data).map_err(|error| format!("{}: {error}", file.display()))?;
    }
    Ok(())
}

#[derive(Default)]
struct Outputs {
    files: HashMap<String, Vec<u8>>,
    names: BTreeMap<String, String>,
}

impl Outputs {
    fn add(&mut self, url: &str, data: Vec<u8>) -> Result<(), String> {
        if !valid_output_url(url) {
            return Err(format!("invalid output path: {url}"));
        }
        if is_reserved_output_url(url) {
            return Err(format!("reserved output path: {url}"));
        }

        let name = output_name(url);
        if let Some(source) = self.names.get(&name) {
            return Err(format!("output conflict: {source} and {url}"));
        }

        let mut ancestor = name.as_str();
        while let Some((parent, _)) = ancestor.rsplit_once('/') {
            if let Some(source) = self.names.get(parent) {
                return Err(format!("output conflict: {source} and {url}"));
            }
            ancestor = parent;
        }
        let child_prefix = format!("{name}/");
        if let Some((existing, source)) = self.names.range(child_prefix.clone()..).next() {
            if existing.starts_with(&child_prefix) {
                return Err(format!("output conflict: {source} and {url}"));
            }
        }
        self.names.insert(name, url.to_owned());
        self.files.insert(url.to_owned(), data);
        Ok(())
    }
}

struct PageRenderer<'a> {
    template: &'a crate::template::Template,
    domain: &'a str,
    site_title: &'a str,
    writing_url: &'a str,
    nav: &'a [NavLink],
}

struct RenderedPage {
    url: String,
    data: Vec<u8>,
    canonical: Option<String>,
}

impl PageRenderer<'_> {
    fn render(&self, mut page: Page) -> Result<RenderedPage, String> {
        page.site_title = self.site_title.to_owned();
        page.writing_url = self.writing_url.to_owned();
        page.nav = self.nav.to_vec();
        page.description = crate::seo::article_description(&page.article);
        if page.article.substack.is_empty() {
            page.canonical = crate::seo::canonical_url(self.domain, &page.article.url);
        }

        let url = page.article.url.clone();
        let html = self.template.render(&page)?;
        let data = crate::links::external_links(&html)?.into_bytes();
        let canonical = (!page.canonical.is_empty()).then_some(page.canonical);
        Ok(RenderedPage {
            url,
            data,
            canonical,
        })
    }
}

fn render_articles_parallel(
    articles: &[content::Article],
    renderer: &PageRenderer<'_>,
) -> Vec<Result<RenderedPage, String>> {
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(8)
        .min(articles.len());
    if workers <= 1 {
        return (0..articles.len())
            .map(|index| renderer.render(article_page(articles, index)))
            .collect();
    }

    let chunk_size = articles.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let workers = articles
            .chunks(chunk_size)
            .enumerate()
            .map(|(chunk_index, chunk)| {
                let start = chunk_index * chunk_size;
                scope.spawn(move || {
                    (start..start + chunk.len())
                        .map(|index| renderer.render(article_page(articles, index)))
                        .collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("page worker panicked"))
            .collect()
    })
}

fn article_page(articles: &[content::Article], index: usize) -> Page {
    let article = &articles[index];
    Page {
        title: article.title.clone(),
        kind: "article".to_owned(),
        article: article.clone(),
        previous: articles.get(index + 1).cloned(),
        next: index
            .checked_sub(1)
            .and_then(|index| articles.get(index).cloned()),
        ..Page::default()
    }
}

fn add_rendered_page(
    output: &mut Outputs,
    sitemap_urls: &mut Vec<String>,
    page: RenderedPage,
) -> Result<(), String> {
    output.add(&page.url, page.data)?;
    if let Some(canonical) = page.canonical {
        sitemap_urls.push(canonical);
    }
    Ok(())
}

fn glob_paths(pattern: &Path) -> Result<Vec<PathBuf>, String> {
    let pattern = pattern.to_string_lossy();
    let mut paths = glob_with(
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
    paths.sort();
    Ok(paths)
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
        let workers = files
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
        workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("article worker panicked"))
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

    let mut article = content::read_article(file, format!("{writing_url}{slug}/"), "article")?;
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
    route.ends_with('/') && valid_output_url(route)
}

fn valid_output_url(url: &str) -> bool {
    if !url.starts_with('/')
        || url.starts_with("//")
        || url.chars().any(|character| {
            character.is_control() || matches!(character, '\\' | '?' | '#' | '%' | ':')
        })
    {
        return false;
    }

    let path = &url[1..];
    if path.is_empty() {
        return true;
    }
    let mut segments = path.split('/').peekable();
    while let Some(segment) = segments.next() {
        if segment.is_empty() {
            if segments.peek().is_none() && url.ends_with('/') {
                continue;
            }
            return false;
        }
        if segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

fn is_reserved_output_url(url: &str) -> bool {
    url == "/__reload" || url == "/__reload/"
}

fn output_name(url: &str) -> String {
    let mut name = url.strip_prefix('/').unwrap_or(url).to_owned();
    if url.ends_with('/') {
        name.push_str("index.html");
    }
    name
}

fn copy_public(root: &Path, output: &mut Outputs) -> Result<(), String> {
    let public = root.join("public");
    let metadata = match fs::symlink_metadata(&public) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", public.display())),
    };
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(format!("{}: not a directory", public.display()));
    }

    for entry in WalkDir::new(&public)
        .follow_links(false)
        .sort_by_file_name()
    {
        let entry = entry.map_err(|error| error.to_string())?;
        if entry.path() == public || entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            return Err(format!("{}: not a regular file", entry.path().display()));
        }
        let relative = entry
            .path()
            .strip_prefix(&public)
            .map_err(|error| error.to_string())?;
        let name = relative.to_string_lossy().replace('\\', "/");
        let data = fs::read(entry.path())
            .map_err(|error| format!("{}: {error}", entry.path().display()))?;
        output.add(&format!("/{name}"), data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{build_with_content, valid_permalink, write_site};
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TestRoot(PathBuf);

    impl TestRoot {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("go-blog-build-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn put(&self, name: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture() -> TestRoot {
        let root = TestRoot::new();
        let layout = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates/layout.html");
        root.put("templates/layout.html", fs::read(layout).unwrap());
        root.put("site.yaml", "domain: test.example.org\n");
        root.put("public/style.css", "body {}\n");
        for (name, title, route) in [
            ("home", "Test Blog", "/"),
            ("writing", "writing", "/writing/"),
            ("book-shelf", "book shelf", "/book-shelf/"),
            ("projects", "projects", "/projects/"),
        ] {
            root.put(
                &format!("content/{name}/{name}.md"),
                format!("---\ntitle: {title}\npermalink: {route}\n---\nPage body.\n"),
            );
        }
        root
    }

    fn build(root: &TestRoot) -> HashMap<String, Vec<u8>> {
        build_with_content(&root.0, root.0.join("content")).unwrap()
    }

    #[test]
    fn builds_pages_articles_raw_content_and_public_assets() {
        let root = fixture();
        root.put(
            "content/writing/posts/first.md",
            "---\ntitle: First\ndate: 2024-01-01\n---\nArticle body.\n",
        );
        root.put("content/resume.md", "---\nrender: raw\n---\n# Resume\n");
        root.put("public/assets/file.txt", "asset");

        let files = build(&root);
        assert!(files.contains_key("/"));
        assert!(files.contains_key("/writing/first/"));
        assert_eq!(files["/resume.md"], b"# Resume\n");
        assert_eq!(files["/assets/file.txt"], b"asset");
        assert!(files.contains_key("/sitemap.xml"));
    }

    #[test]
    fn rejects_unsafe_permalink_routes() {
        for route in [
            "//host/",
            "/../escape/",
            "/nested/../escape/",
            "/%2e%2e/",
            "/back\\slash/",
            "/query/?value=1/",
            "/C:/escape/",
        ] {
            assert!(!valid_permalink(route), "accepted unsafe route {route}");
        }
    }

    #[test]
    fn rejects_route_conflicts_and_reserved_paths() {
        let root = fixture();
        root.put(
            "content/writing/posts/first.md",
            "---\ntitle: First\ndate: 2024-01-01\n---\nBody\n",
        );
        root.put(
            "content/writing/posts/second.md",
            "---\ntitle: Second\ndate: 2024-01-01\npermalink: /first/\n---\nBody\n",
        );
        assert!(build_with_content(&root.0, root.0.join("content"))
            .unwrap_err()
            .contains("output conflict"));

        let root = fixture();
        root.put("public/__reload", "reserved");
        assert!(build_with_content(&root.0, root.0.join("content"))
            .unwrap_err()
            .contains("reserved output path"));
    }

    #[test]
    fn reports_article_errors_in_path_order() {
        let root = fixture();
        root.put(
            "content/writing/posts/.md",
            "---\ntitle: Hidden\ndate: 2024-01-01\n---\nBody\n",
        );
        root.put(
            "content/writing/posts/a.md",
            "---\ntitle: A\ndate: invalid\n---\nBody\n",
        );
        let error = build_with_content(&root.0, root.0.join("content")).unwrap_err();
        assert!(
            error.ends_with("/writing/posts/.md: invalid filename"),
            "{error}"
        );
    }

    #[test]
    fn write_site_replaces_old_output() {
        let root = fixture();
        let files = build(&root);
        root.put("dist/stale.txt", "old");
        write_site(&root.0, &files).unwrap();
        assert!(!root.0.join("dist/stale.txt").exists());
        assert!(root.0.join("dist/index.html").exists());
    }

    #[test]
    fn write_site_rejects_unsafe_paths_before_removing_old_output() {
        let root = fixture();
        root.put("dist/keep.txt", "old");
        let files = HashMap::from([("/../escape".to_owned(), b"unsafe".to_vec())]);

        let error = write_site(&root.0, &files).unwrap_err();
        assert!(error.contains("invalid output path: /../escape"));
        assert_eq!(fs::read(root.0.join("dist/keep.txt")).unwrap(), b"old");
        assert!(!root.0.join("escape").exists());
    }
}
