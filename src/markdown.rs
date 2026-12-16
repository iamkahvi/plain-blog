use pulldown_cmark::{html, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Render Markdown with the extensions and HTML conventions used by Goldmark.
pub(crate) fn render_markdown(markdown: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let parsed = Parser::new_ext(markdown, options)
        .into_offset_iter()
        .collect::<Vec<_>>();
    let events = add_heading_ids(markdown, parsed);
    let events = linkify(events);
    let events = goldmark_footnotes(events);
    let mut render_marker = "<!--go-blog-markdown-render-".to_owned();
    let mut suffix = 0;
    while markdown.contains(&render_marker) {
        suffix += 1;
        render_marker = format!("<!--go-blog-markdown-render-{suffix}-");
    }
    let events = mark_renderer_events(events, &render_marker);

    let mut rendered = String::new();
    html::push_html(&mut rendered, events.into_iter());
    let rendered = normalize_markdown_images(rendered, &render_marker);
    let rendered = normalize_markdown_task_markers(rendered, &render_marker);
    let rendered = normalize_markdown_breaks(rendered, &render_marker);
    normalize_markdown_tables(rendered, &render_marker)
}

fn add_heading_ids<'a>(
    markdown: &str,
    mut events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut used_ids = HashSet::new();

    for (event, source_range) in &mut events {
        if !matches!(event, Event::Start(Tag::Heading { id: None, .. })) {
            continue;
        }

        let source = heading_source(&markdown[source_range.clone()]);
        let base = heading_slug(source);
        let mut id = base.clone();
        let mut suffix = 1;
        while !used_ids.insert(id.clone()) {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        if let Event::Start(Tag::Heading { id: heading_id, .. }) = event {
            *heading_id = Some(CowStr::from(id));
        }
    }

    events
}

fn heading_source(raw_heading: &str) -> &str {
    let line = raw_heading.lines().next().unwrap_or("");
    let line = line.trim_start();
    let heading_marks = line.bytes().take_while(|byte| *byte == b'#').count();
    if (1..=6).contains(&heading_marks) {
        let rest = &line[heading_marks..];
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            let content = rest.trim_start().trim_end();
            let trailing_marks = content
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'#')
                .count();
            if trailing_marks > 0 {
                let before_marks = &content[..content.len() - trailing_marks];
                if before_marks.ends_with(char::is_whitespace) {
                    return before_marks.trim_end();
                }
            }
            return content;
        }
    }
    line
}

fn normalize_markdown_images(mut html: String, marker: &str) -> String {
    let start_marker = format!("{marker}image-start-->");
    let end_marker = format!("{marker}image-end-->");
    let mut offset = 0;
    while let Some(relative_start) = html[offset..].find(&start_marker) {
        let start = offset + relative_start;
        let content_start = start + start_marker.len();
        let Some(relative_end) = html[content_start..].find(&end_marker) else {
            break;
        };
        let end = content_start + relative_end;
        let normalized = html[content_start..end].replace(" />", ">");
        html.replace_range(start..end + end_marker.len(), &normalized);
        offset = start + normalized.len();
    }
    html
}

fn mark_renderer_events<'a>(events: Vec<Event<'a>>, marker: &str) -> Vec<Event<'a>> {
    let mut marked = Vec::with_capacity(events.len());
    for event in events {
        match event {
            Event::Start(Tag::Table(_)) => {
                marked.push(Event::Html(format!("{marker}start-->").into()));
                marked.push(event);
            }
            Event::End(TagEnd::Table) => {
                marked.push(event);
                marked.push(Event::Html(format!("{marker}end-->").into()));
            }
            Event::Start(Tag::Image { .. }) => {
                marked.push(Event::Html(format!("{marker}image-start-->").into()));
                marked.push(event);
            }
            Event::End(TagEnd::Image) => {
                marked.push(event);
                marked.push(Event::Html(format!("{marker}image-end-->").into()));
            }
            Event::HardBreak => {
                marked.push(Event::Html(format!("{marker}break-start-->").into()));
                marked.push(event);
                marked.push(Event::Html(format!("{marker}break-end-->").into()));
            }
            Event::TaskListMarker(checked) => {
                let state = if checked { "checked" } else { "unchecked" };
                marked.push(Event::Html(format!("{marker}task-{state}-start-->").into()));
                marked.push(event);
                marked.push(Event::Html(format!("{marker}task-{state}-end-->").into()));
            }
            _ => marked.push(event),
        }
    }
    marked
}

fn normalize_markdown_task_markers(mut html: String, marker: &str) -> String {
    for (state, replacement) in [
        (
            "checked",
            "<input checked=\"\" disabled=\"\" type=\"checkbox\"> ",
        ),
        ("unchecked", "<input disabled=\"\" type=\"checkbox\"> "),
    ] {
        let start_marker = format!("{marker}task-{state}-start-->");
        let end_marker = format!("{marker}task-{state}-end-->");
        let mut offset = 0;
        while let Some(relative_start) = html[offset..].find(&start_marker) {
            let start = offset + relative_start;
            let content_start = start + start_marker.len();
            let Some(relative_end) = html[content_start..].find(&end_marker) else {
                break;
            };
            let end = content_start + relative_end;
            html.replace_range(start..end + end_marker.len(), replacement);
            offset = start + replacement.len();
        }
    }
    html
}

fn normalize_markdown_breaks(mut html: String, marker: &str) -> String {
    let start_marker = format!("{marker}break-start-->");
    let end_marker = format!("{marker}break-end-->");
    let mut offset = 0;
    while let Some(relative_start) = html[offset..].find(&start_marker) {
        let start = offset + relative_start;
        let content_start = start + start_marker.len();
        let Some(relative_end) = html[content_start..].find(&end_marker) else {
            break;
        };
        let end = content_start + relative_end;
        let normalized = html[content_start..end].replace("<br />", "<br>");
        html.replace_range(start..end + end_marker.len(), &normalized);
        offset = start + normalized.len();
    }
    html
}

fn normalize_markdown_tables(mut html: String, marker: &str) -> String {
    let start_marker = format!("{marker}start-->");
    let end_marker = format!("{marker}end-->");
    let mut offset = 0;
    while let Some(relative_start) = html[offset..].find(&start_marker) {
        let start = offset + relative_start;
        let table_start = start + start_marker.len();
        let Some(relative_end) = html[table_start..].find(&end_marker) else {
            break;
        };
        let end = table_start + relative_end;
        let formatted = goldmark_table_format(&html[table_start..end]);
        html.replace_range(start..end + end_marker.len(), &formatted);
        offset = start + formatted.len();
        if html[offset..].starts_with('\n') {
            html.remove(offset);
        }
    }
    html
}

fn goldmark_table_format(table: &str) -> String {
    let formatted = table
        .trim_end_matches('\n')
        .replace("<table>", "<table>\n")
        .replace("</table>", "</table>\n")
        .replace("<thead>", "<thead>\n")
        .replace("</thead>", "</thead>\n")
        .replace("<tbody>", "<tbody>\n")
        .replace("</tbody>", "</tbody>\n")
        .replace("<tr>", "<tr>\n")
        .replace("</tr>", "</tr>\n")
        .replace("</th>", "</th>\n")
        .replace("</td>", "</td>\n")
        .replace("<th style=\"text-align: ", "<th style=\"text-align:")
        .replace("<td style=\"text-align: ", "<td style=\"text-align:");
    formatted.replace("\n\n", "\n")
}

fn heading_slug(source: &str) -> String {
    let source = source.trim_matches(|character: char| character.is_ascii_whitespace());
    let mut slug = String::new();
    for byte in source.bytes() {
        if byte.is_ascii_alphanumeric() {
            slug.push((byte as char).to_ascii_lowercase());
        } else if byte.is_ascii_whitespace() || matches!(byte, b'-' | b'_') {
            slug.push('-');
        }
    }
    if slug.is_empty() {
        "heading".to_owned()
    } else {
        slug
    }
}

fn linkify<'a>(events: Vec<(Event<'a>, Range<usize>)>) -> Vec<(Event<'a>, Range<usize>)> {
    let mut linked = Vec::with_capacity(events.len());
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;

    for (event, range) in events {
        match event {
            Event::Start(Tag::Link { .. }) => {
                link_depth += 1;
                linked.push((event, range));
            }
            Event::End(TagEnd::Link) => {
                link_depth = link_depth.saturating_sub(1);
                linked.push((event, range));
            }
            Event::Start(Tag::Image { .. }) => {
                image_depth += 1;
                linked.push((event, range));
            }
            Event::End(TagEnd::Image) => {
                image_depth = image_depth.saturating_sub(1);
                linked.push((event, range));
            }
            Event::Text(text) if link_depth == 0 && image_depth == 0 => {
                let pieces = linkify_text(text.as_ref());
                linked.extend(pieces.into_iter().map(|event| (event, range.clone())));
            }
            _ => linked.push((event, range)),
        }
    }

    linked
}

fn linkify_text<'a>(text: &str) -> Vec<Event<'a>> {
    let mut events = Vec::new();
    let mut cursor = 0;

    while let Some((start, end, destination, link_type)) = find_link(text, cursor) {
        if start > cursor {
            events.push(Event::Text(CowStr::from(text[cursor..start].to_owned())));
        }
        let display = &text[start..end];
        events.push(Event::Start(Tag::Link {
            link_type,
            dest_url: CowStr::from(destination),
            title: CowStr::from(""),
            id: CowStr::from(""),
        }));
        events.push(Event::Text(CowStr::from(display.to_owned())));
        events.push(Event::End(TagEnd::Link));
        cursor = end;
    }

    if cursor < text.len() {
        events.push(Event::Text(CowStr::from(text[cursor..].to_owned())));
    }
    if events.is_empty() {
        events.push(Event::Text(CowStr::from(text.to_owned())));
    }
    events
}

fn find_link(text: &str, from: usize) -> Option<(usize, usize, String, LinkType)> {
    let bytes = text.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        if !text.is_char_boundary(index) {
            index += 1;
            continue;
        }
        let previous = text[..index].chars().next_back();
        let boundary = previous.is_none_or(|character| {
            character.is_whitespace() || matches!(character, '*' | '_' | '~' | '(')
        });
        if boundary {
            let prefix = if bytes[index..].starts_with(b"https://") {
                Some((8, false))
            } else if bytes[index..].starts_with(b"http://")
                || bytes[index..].starts_with(b"ftp://")
            {
                Some((7, false))
            } else if bytes[index..].starts_with(b"www.") {
                Some((0, true))
            } else {
                None
            };
            if let Some((prefix_len, is_www)) = prefix {
                let end = url_end(text, index);
                let host = &text[index + prefix_len..end];
                let host = host.split(['/', '?', '#', ':']).next().unwrap_or("");
                let has_domain = host.rsplit_once('.').is_some_and(|(name, tld)| {
                    !name.is_empty() && tld.bytes().next().is_some_and(|c| c.is_ascii_lowercase())
                });
                if has_domain {
                    let display = &text[index..end];
                    let destination = if is_www {
                        format!("http://{display}")
                    } else {
                        display.to_owned()
                    };
                    return Some((index, end, destination, LinkType::Autolink));
                }
            }
            if let Some(end) = email_end(text, index) {
                return Some((index, end, text[index..end].to_owned(), LinkType::Email));
            }
        }
        index += 1;
    }
    None
}

fn email_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = start;
    while at < bytes.len() && is_email_local_byte(bytes[at]) {
        at += 1;
    }
    if at == start || bytes.get(at) != Some(&b'@') {
        return None;
    }
    let domain_start = at + 1;
    let mut end = domain_start;
    let mut has_dot = false;
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'.' | b'-'))
    {
        has_dot |= bytes[end] == b'.';
        end += 1;
    }
    while end > domain_start && bytes[end - 1] == b'.' {
        end -= 1;
    }
    if !has_dot || end <= domain_start || bytes.get(end - 1) == Some(&b'-') {
        return None;
    }
    if bytes
        .get(end)
        .is_some_and(|byte| matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(end)
}

fn is_email_local_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'.' | b'!'
                | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'/'
                | b'='
                | b'?'
                | b'^'
                | b'_'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
                | b'~'
                | b'-'
        )
}

fn url_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() {
        let byte = bytes[end];
        if byte.is_ascii_whitespace() || matches!(byte, b'<' | b'>' | b'"' | b'\'') {
            break;
        }
        end += 1;
    }

    while end > start
        && matches!(
            bytes[end - 1],
            b'.' | b',' | b'!' | b'?' | b';' | b':' | b'*' | b'_' | b'~'
        )
    {
        end -= 1;
    }
    while end > start {
        let closing = bytes[end - 1];
        let opening = match closing {
            b')' => b'(',
            b']' => b'[',
            b'}' => b'{',
            _ => break,
        };
        let url = &bytes[start..end];
        let opens = url.iter().filter(|&&byte| byte == opening).count();
        let closes = url.iter().filter(|&&byte| byte == closing).count();
        if closes <= opens {
            break;
        }
        end -= 1;
    }
    end
}

fn goldmark_footnotes<'a>(events: Vec<(Event<'a>, Range<usize>)>) -> Vec<Event<'a>> {
    let mut definitions = Vec::<(usize, usize, String)>::new();
    let mut open_definitions = Vec::new();
    for (index, (event, _)) in events.iter().enumerate() {
        match event {
            Event::Start(Tag::FootnoteDefinition(label)) => {
                open_definitions.push((index, label.to_string()));
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                if let Some((start, label)) = open_definitions.pop() {
                    definitions.push((start, index, label));
                }
            }
            _ => {}
        }
    }
    if definitions.is_empty() {
        return events.into_iter().map(|(event, _)| event).collect();
    }
    definitions.sort_by_key(|(start, _, _)| *start);

    let mut definition_by_label = HashMap::new();
    let mut owners = vec![None; events.len()];
    for (start, end, label) in &definitions {
        definition_by_label.insert(label.clone(), (*start, *end));
        for owner in owners.iter_mut().take(*end).skip(*start + 1) {
            *owner = Some(label.clone());
        }
    }

    let mut reachable = HashSet::new();
    let mut pending = events
        .iter()
        .enumerate()
        .filter_map(|(index, (event, _))| {
            (owners[index].is_none())
                .then_some(event)
                .and_then(|event| match event {
                    Event::FootnoteReference(label) => Some(label.to_string()),
                    _ => None,
                })
        })
        .collect::<Vec<_>>();
    let mut pending_index = 0;
    while pending_index < pending.len() {
        let label = pending[pending_index].clone();
        pending_index += 1;
        let Some((start, end)) = definition_by_label.get(&label).copied() else {
            continue;
        };
        if !reachable.insert(label) {
            continue;
        }
        for (event, _) in &events[start + 1..end] {
            if let Event::FootnoteReference(target) = event {
                pending.push(target.to_string());
            }
        }
    }

    let used_definitions = definitions
        .iter()
        .filter(|(_, _, label)| reachable.contains(label))
        .cloned()
        .collect::<Vec<_>>();
    let mut numbers = HashMap::<String, usize>::new();
    let mut references = HashMap::<String, Vec<String>>::new();
    let mut reference_html = HashMap::<usize, String>::new();
    for (index, (event, _)) in events.iter().enumerate() {
        if owners[index]
            .as_ref()
            .is_some_and(|owner| !reachable.contains(owner))
        {
            continue;
        }
        let Event::FootnoteReference(label) = event else {
            continue;
        };
        let label = label.to_string();
        if !reachable.contains(&label) {
            continue;
        }
        let next_number = numbers.len() + 1;
        let number = *numbers.entry(label.clone()).or_insert(next_number);
        let refs = references.entry(label).or_default();
        let reference_id = if refs.is_empty() {
            format!("fnref:{number}")
        } else {
            format!("fnref{}:{number}", refs.len())
        };
        refs.push(reference_id.clone());
        reference_html.insert(
            index,
            format!(
                "<sup id=\"{reference_id}\"><a href=\"#fn:{number}\" class=\"footnote-ref\" role=\"doc-noteref\">{number}</a></sup>"
            ),
        );
    }

    let mut backlinks = HashMap::<usize, String>::new();
    for (start, end, label) in &used_definitions {
        if let Some((paragraph_offset, _)) = events[*start + 1..*end]
            .iter()
            .enumerate()
            .rev()
            .find(|(_, (event, _))| matches!(event, Event::End(TagEnd::Paragraph)))
        {
            let paragraph_index = *start + 1 + paragraph_offset;
            let html = references
                .get(label)
                .into_iter()
                .flatten()
                .map(|reference_id| {
                    format!(
                        "&#160;<a href=\"#{reference_id}\" class=\"footnote-backref\" role=\"doc-backlink\">&#x21a9;&#xfe0e;</a>"
                    )
                })
                .collect::<String>();
            if !html.is_empty() {
                backlinks.insert(paragraph_index, html);
            }
        }
    }

    let mut footer_definitions = used_definitions.clone();
    footer_definitions
        .sort_by_key(|(_, _, label)| numbers.get(label).copied().unwrap_or(usize::MAX));

    let mut output = Vec::with_capacity(events.len() + used_definitions.len() * 4);
    let mut definition_index = 0;
    let mut index = 0;
    while index < events.len() {
        if let Some((start, end, _)) = definitions.get(definition_index) {
            if index == *start {
                index = *end + 1;
                definition_index += 1;
                continue;
            }
        }
        let (event, _) = &events[index];
        if let Some(html) = reference_html.get(&index) {
            output.push(Event::Html(html.clone().into()));
        } else {
            output.push(event.clone());
        }
        index += 1;
    }

    if used_definitions.is_empty() {
        return output;
    }
    output.push(Event::Html(
        "<div class=\"footnotes\" role=\"doc-endnotes\">\n<hr>\n<ol>\n".into(),
    ));
    for (start, end, label) in footer_definitions {
        let number = numbers[&label];
        output.push(Event::Html(format!("<li id=\"fn:{number}\">\n").into()));
        for index in start + 1..end {
            let (event, _) = &events[index];
            if owners[index]
                .as_ref()
                .is_some_and(|owner| !reachable.contains(owner))
            {
                continue;
            }
            if let Some(html) = backlinks.get(&index) {
                output.push(Event::Html(html.clone().into()));
            }
            if let Some(html) = reference_html.get(&index) {
                output.push(Event::Html(html.clone().into()));
            } else {
                output.push(event.clone());
            }
        }
        output.push(Event::Html("</li>\n".into()));
    }
    output.push(Event::Html("</ol>\n</div>\n".into()));
    output
}

#[cfg(test)]
mod tests {
    use super::render_markdown;

    #[test]
    fn matches_the_original_go_markdown_case() {
        let markdown = "## Heading [LINK](https://example.com/UPPER) &amp; `CODE`\n\n<h3>RAW <em>HEADING</em> <code>CODE</code></h3>\n\n**bold**, *italic*, [link](https://example.com), and ![photo](/photo.jpg).\n\n- First\n  - Nested\n\n> A quote\n\n| Name | Value |\n| --- | --- |\n| one | two |\n\n```go\nif a < b {}\n```\n\nA footnote.[^1]\n\n[^1]: Footnote text with *emphasis*.\n\n<div><iframe src=\"https://example.com\"></iframe></div>\n";
        let rendered = render_markdown(markdown);
        assert!(
            rendered.find("<div><iframe").unwrap() < rendered.find("class=\"footnotes\"").unwrap()
        );
        for expected in [
            r#"<h2 id="heading-linkhttpsexamplecomupper-amp-code">Heading <a href="https://example.com/UPPER">LINK</a> &amp; <code>CODE</code></h2>"#,
            "<h3>RAW <em>HEADING</em> <code>CODE</code></h3>",
            "<strong>bold</strong>",
            "<em>italic</em>",
            r#"<a href="https://example.com">link</a>"#,
            r#"<img src="/photo.jpg" alt="photo">"#,
            "<li>First\n<ul>\n<li>Nested</li>",
            "<blockquote>",
            "<table>",
            "<td>two</td>",
            r#"<code class="language-go">if a &lt; b {}"#,
            r##"<sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup>"##,
            r#"<li id="fn:1">"#,
            "Footnote text with <em>emphasis</em>",
            r##"href="#fnref:1" class="footnote-backref" role="doc-backlink""##,
            r#"<iframe src="https://example.com"></iframe>"#,
        ] {
            assert!(
                rendered.contains(expected),
                "missing {expected:?}:\n{rendered}"
            );
        }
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
    fn linkifies_urls_and_leaves_existing_links_and_code_alone() {
        let rendered = render_markdown(
            "Visit https://example.com/path. Also www.example.org and [https://already.example](https://target.example). `https://code.example`\n",
        );
        assert!(rendered
            .contains(r#"<a href="https://example.com/path">https://example.com/path</a>."#));
        assert!(rendered.contains(r#"<a href="http://www.example.org">www.example.org</a>"#));
        assert!(
            rendered.contains(r#"<a href="https://target.example">https://already.example</a>"#)
        );
        assert!(rendered.contains("<code>https://code.example</code>"));
        let rendered =
            render_markdown("![https://image.example](image.jpg)\n\n<img src=\"raw.png\" />\n");
        assert!(rendered.contains(r#"<img src="image.jpg" alt="https://image.example">"#));
        assert!(rendered.contains(r#"<img src="raw.png" />"#));

        let rendered = render_markdown("Contact me@example.com or visit ftp://example.net.\n");
        assert!(rendered.contains(r#"<a href="mailto:me@example.com">me@example.com</a>"#));
        assert!(rendered.contains(r#"<a href="ftp://example.net">ftp://example.net</a>."#));
    }

    #[test]
    fn linkify_requires_a_lowercase_scheme_and_domain() {
        assert_eq!(
            render_markdown("HTTPS://EXAMPLE.COM\n"),
            "<p>HTTPS://EXAMPLE.COM</p>\n"
        );
        assert_eq!(
            render_markdown("http://localhost\n"),
            "<p>http://localhost</p>\n"
        );
    }

    #[test]
    fn aligned_tables_use_goldmark_styles() {
        assert_eq!(render_markdown("| a | b |\n| :--- | ---: |\n| 1 | 2 |\n"),
            "<table>\n<thead>\n<tr>\n<th style=\"text-align:left\">a</th>\n<th style=\"text-align:right\">b</th>\n</tr>\n</thead>\n<tbody>\n<tr>\n<td style=\"text-align:left\">1</td>\n<td style=\"text-align:right\">2</td>\n</tr>\n</tbody>\n</table>\n");
    }

    #[test]
    fn task_lists_use_goldmark_html() {
        let rendered = render_markdown("- [x] done\n- [ ] todo\n");
        assert!(
            rendered.contains("<li><input checked=\"\" disabled=\"\" type=\"checkbox\"> done</li>")
        );
        assert!(rendered.contains("<li><input disabled=\"\" type=\"checkbox\"> todo</li>"));
    }

    #[test]
    fn hard_breaks_use_goldmark_html() {
        assert_eq!(render_markdown("One  \ntwo\n"), "<p>One<br>\ntwo</p>\n");
    }

    #[test]
    fn footnotes_follow_reference_order() {
        let rendered = render_markdown("First[^two] then[^one].\n\n[^one]: One.\n\n[^two]: Two.\n");
        assert!(
            rendered.find("<li id=\"fn:1\">\n<p>Two.").unwrap()
                < rendered.find("<li id=\"fn:2\">\n<p>One.").unwrap()
        );
    }

    #[test]
    fn unused_footnote_definitions_are_omitted() {
        let rendered =
            render_markdown("Body[^root].\n\n[^root]: Root note.\n\n[^unused]: Unused note.\n");
        assert!(rendered.contains("Root note."));
        assert!(!rendered.contains("Unused note."));
        assert_eq!(rendered.matches("class=\"footnotes\"").count(), 1);

        let unreferenced = render_markdown("Body.\n\n[^unused]: Unused note.\n");
        assert!(!unreferenced.contains("footnotes"));
    }

    #[test]
    fn footnote_references_get_unique_backlinks() {
        let rendered = render_markdown("First[^n] and again[^n].\n\n[^n]: Note.\n");
        assert!(rendered.contains("id=\"fnref:1\""));
        assert!(rendered.contains("id=\"fnref1:1\""));
        assert!(rendered.contains("href=\"#fnref:1\" class=\"footnote-backref\""));
        assert!(rendered.contains("href=\"#fnref1:1\" class=\"footnote-backref\""));
    }
}
