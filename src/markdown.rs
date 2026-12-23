use linkify::{LinkFinder, LinkKind};
use pulldown_cmark::{
    html, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd, TextMergeWithOffset,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Render Markdown with the extensions and HTML conventions used by the site.
pub(crate) fn render_markdown(markdown: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    // The parser splits text at possible delimiters such as `_`, `~`, and `[`.
    // Merge the parts so that linkify_text sees each bare URL as a whole.
    let parsed = TextMergeWithOffset::new(Parser::new_ext(markdown, options).into_offset_iter())
        .collect::<Vec<_>>();
    let parsed = preserve_soft_breaks_before_html_blocks(markdown, parsed);
    let parsed = add_heading_ids(parsed);
    let parsed = linkify_text(parsed);
    let events = render_footnotes(markdown, parsed);

    let mut rendered = String::new();
    html::push_html(&mut rendered, events.into_iter());
    rendered
}

fn add_heading_ids<'a>(
    mut events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut used_ids = HashSet::new();
    let mut index = 0;

    while index < events.len() {
        let (level, explicit_id) = match &events[index].0 {
            Event::Start(Tag::Heading { level, id, .. }) => (*level, id.clone()),
            _ => {
                index += 1;
                continue;
            }
        };
        if let Some(id) = explicit_id {
            used_ids.insert(id.to_string());
            index += 1;
            continue;
        }

        let Some(end) = events[index + 1..]
            .iter()
            .position(|(event, _)| {
                matches!(event, Event::End(TagEnd::Heading(end_level)) if *end_level == level)
            })
            .map(|offset| index + 1 + offset)
        else {
            index += 1;
            continue;
        };

        let title = events[index + 1..end]
            .iter()
            .filter_map(|(event, _)| match event {
                Event::Text(text) | Event::Code(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect::<String>();
        let base = heading_slug(&title);
        let mut id = base.clone();
        let mut suffix = 1;
        while !used_ids.insert(id.clone()) {
            id = format!("{base}-{suffix}");
            suffix += 1;
        }
        if let Event::Start(Tag::Heading { id: heading_id, .. }) = &mut events[index].0 {
            *heading_id = Some(CowStr::from(id));
        }
        index = end + 1;
    }
    events
}

fn preserve_soft_breaks_before_html_blocks<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut output = Vec::with_capacity(events.len());
    let mut previous_range_end = None;
    let mut item_depth = 0usize;

    for (event, range) in events {
        if matches!(&event, Event::Start(Tag::Item)) {
            item_depth += 1;
        }
        if item_depth > 0 && matches!(&event, Event::Start(Tag::HtmlBlock)) {
            if let Some(previous_end) = previous_range_end {
                if previous_end <= range.start
                    && markdown
                        .get(previous_end..range.start)
                        .is_some_and(is_soft_break_gap)
                {
                    output.push((Event::SoftBreak, previous_end..range.start));
                }
            }
        }
        previous_range_end = Some(range.end);
        if matches!(&event, Event::End(TagEnd::Item)) {
            item_depth = item_depth.saturating_sub(1);
        }
        output.push((event, range));
    }
    output
}

fn is_soft_break_gap(gap: &str) -> bool {
    gap.chars().filter(|character| *character == '\n').count() == 1
        && gap
            .chars()
            .all(|character| matches!(character, '\n' | '\r' | ' ' | '\t'))
}

fn heading_slug(title: &str) -> String {
    let mut slug = String::new();
    for character in title.trim().chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if character.is_ascii_whitespace() || matches!(character, '-' | '_') {
            slug.push('-');
        }
    }
    if slug.is_empty() {
        "heading".to_owned()
    } else {
        slug
    }
}

fn update_inline_html_stack(tag: &str, stack: &mut Vec<String>) {
    let tag = tag.trim();
    if !tag.starts_with('<')
        || tag.starts_with("<!--")
        || tag.starts_with("<!")
        || tag.starts_with("<?")
    {
        return;
    }

    let bytes = tag.as_bytes();
    let closing = bytes.get(1) == Some(&b'/');
    let mut start = if closing { 2 } else { 1 };
    while bytes.get(start).is_some_and(u8::is_ascii_whitespace) {
        start += 1;
    }
    let mut end = start;
    while bytes
        .get(end)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b':'))
    {
        end += 1;
    }
    if start == end {
        return;
    }

    let name = &tag[start..end];
    if closing {
        if let Some(index) = stack
            .iter()
            .rposition(|open| open.eq_ignore_ascii_case(name))
        {
            stack.truncate(index);
        }
        return;
    }

    let void_element = matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    );
    let self_closing = tag
        .strip_suffix('>')
        .is_some_and(|tag| tag.trim_end().ends_with('/'));
    if !void_element && !self_closing {
        stack.push(name.to_owned());
    }
}

fn linkify_text<'a>(events: Vec<(Event<'a>, Range<usize>)>) -> Vec<(Event<'a>, Range<usize>)> {
    let mut finder = LinkFinder::new();
    finder.url_must_have_scheme(false);
    let mut output = Vec::with_capacity(events.len());
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;
    let mut code_block_depth = 0usize;
    let mut inline_html_stack = Vec::new();

    for (event, range) in events {
        if let Event::InlineHtml(tag) = &event {
            update_inline_html_stack(tag, &mut inline_html_stack);
        }
        match &event {
            Event::Start(Tag::CodeBlock(_)) => code_block_depth += 1,
            Event::End(TagEnd::CodeBlock) => code_block_depth = code_block_depth.saturating_sub(1),
            Event::Start(Tag::Link { .. }) => link_depth += 1,
            Event::End(TagEnd::Link) => link_depth = link_depth.saturating_sub(1),
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            _ => {}
        }

        if let Event::Text(text) = &event {
            if link_depth == 0
                && image_depth == 0
                && code_block_depth == 0
                && inline_html_stack.is_empty()
            {
                output.extend(
                    linkify_one_text(text.as_ref(), &finder)
                        .into_iter()
                        .map(|event| (event, range.clone())),
                );
                continue;
            }
        }
        output.push((event, range));
    }
    output
}

fn linkify_one_text<'a>(text: &str, finder: &LinkFinder) -> Vec<Event<'a>> {
    let mut output = Vec::new();
    for span in finder.spans(text) {
        let visible = span.as_str();
        let (link_type, destination) = match span.kind() {
            Some(LinkKind::Url) if visible.contains("://") || visible.starts_with("www.") => (
                LinkType::Autolink,
                if visible.contains("://") {
                    visible.to_owned()
                } else {
                    format!("http://{visible}")
                },
            ),
            Some(LinkKind::Email) => (LinkType::Email, visible.to_owned()),
            _ => {
                output.push(Event::Text(CowStr::from(visible.to_owned())));
                continue;
            }
        };
        output.extend([
            Event::Start(Tag::Link {
                link_type,
                dest_url: CowStr::from(destination),
                title: CowStr::Borrowed(""),
                id: CowStr::Borrowed(""),
            }),
            Event::Text(CowStr::from(visible.to_owned())),
            Event::End(TagEnd::Link),
        ]);
    }
    output
}

fn render_footnotes<'a>(
    markdown: &'a str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<Event<'a>> {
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
        return events
            .into_iter()
            .flat_map(|(event, range)| match event {
                Event::FootnoteReference(_) => unresolved_footnote_reference(markdown, range),
                _ => vec![event],
            })
            .collect();
    }

    let mut definition_by_label = HashMap::new();
    let mut definition_starts = HashMap::new();
    for (index, (start, _, label)) in definitions.iter().enumerate() {
        definition_by_label.entry(label.as_str()).or_insert(index);
        definition_starts.insert(*start, index);
    }

    let mut numbers = vec![None; definitions.len()];
    let mut references = vec![Vec::new(); definitions.len()];
    let mut reference_html = HashMap::new();
    let mut order = Vec::new();
    let mut index = 0;
    while index < events.len() {
        if let Some(definition_index) = definition_starts.get(&index) {
            index = definitions[*definition_index].1 + 1;
            continue;
        }
        record_footnote_reference(
            index,
            &events[index].0,
            &definition_by_label,
            &mut numbers,
            &mut references,
            &mut order,
            &mut reference_html,
        );
        index += 1;
    }

    let mut pending = 0;
    while pending < order.len() {
        let (start, end, _) = definitions[order[pending]];
        for (index, (event, _)) in events.iter().enumerate().take(end).skip(start + 1) {
            record_footnote_reference(
                index,
                event,
                &definition_by_label,
                &mut numbers,
                &mut references,
                &mut order,
                &mut reference_html,
            );
        }
        pending += 1;
    }

    let mut output = Vec::with_capacity(events.len() + order.len() * 4);
    let mut index = 0;
    while index < events.len() {
        if let Some(definition_index) = definition_starts.get(&index) {
            index = definitions[*definition_index].1 + 1;
            continue;
        }
        render_footnote_event(index, markdown, &events, &reference_html, &mut output);
        index += 1;
    }
    if order.is_empty() {
        return output;
    }

    output.push(Event::Html(
        "<div class=\"footnotes\" role=\"doc-endnotes\">\n<hr>\n<ol>\n".into(),
    ));
    for definition_index in order {
        let (start, end, _) = definitions[definition_index];
        let number = numbers[definition_index].unwrap();
        let paragraph_end = final_paragraph_end(&events, start, end);
        output.push(Event::Html(format!("<li id=\"fn:{number}\">\n").into()));
        for (index, _) in events.iter().enumerate().take(end).skip(start + 1) {
            if Some(index) == paragraph_end {
                render_footnote_backlinks(&references[definition_index], &mut output);
            }
            render_footnote_event(index, markdown, &events, &reference_html, &mut output);
        }
        if paragraph_end.is_none() {
            render_footnote_backlinks(&references[definition_index], &mut output);
        }
        output.push(Event::Html("</li>\n".into()));
    }
    output.push(Event::Html("</ol>\n</div>\n".into()));
    output
}

fn final_paragraph_end(
    events: &[(Event<'_>, Range<usize>)],
    start: usize,
    end: usize,
) -> Option<usize> {
    let mut depth = 0usize;
    let mut last_child_is_paragraph = false;
    let mut paragraph_end = None;

    for (index, (event, _)) in events.iter().enumerate().take(end).skip(start + 1) {
        if depth == 0 {
            last_child_is_paragraph = matches!(event, Event::Start(Tag::Paragraph));
            paragraph_end = None;
        }

        match event {
            Event::Start(_) => depth += 1,
            Event::End(TagEnd::Paragraph) if depth == 1 => {
                if last_child_is_paragraph {
                    paragraph_end = Some(index);
                }
                depth -= 1;
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }

    if last_child_is_paragraph {
        paragraph_end
    } else {
        None
    }
}

fn render_footnote_backlinks<'a>(reference_ids: &[String], output: &mut Vec<Event<'a>>) {
    for reference_id in reference_ids {
        output.push(Event::Html(
            format!(
                "&#160;<a href=\"#{reference_id}\" class=\"footnote-backref\" role=\"doc-backlink\">&#x21a9;&#xfe0e;</a>"
            )
            .into(),
        ));
    }
}

fn record_footnote_reference(
    index: usize,
    event: &Event<'_>,
    definition_by_label: &HashMap<&str, usize>,
    numbers: &mut [Option<usize>],
    references: &mut [Vec<String>],
    order: &mut Vec<usize>,
    reference_html: &mut HashMap<usize, String>,
) {
    let Event::FootnoteReference(label) = event else {
        return;
    };
    let Some(definition_index) = definition_by_label.get(label.as_ref()).copied() else {
        return;
    };
    let number = match numbers[definition_index] {
        Some(number) => number,
        None => {
            let number = order.len() + 1;
            numbers[definition_index] = Some(number);
            order.push(definition_index);
            number
        }
    };
    let reference_id = if references[definition_index].is_empty() {
        format!("fnref:{number}")
    } else {
        format!("fnref{}:{number}", references[definition_index].len())
    };
    references[definition_index].push(reference_id.clone());
    reference_html.insert(
        index,
        format!(
            "<sup id=\"{reference_id}\"><a href=\"#fn:{number}\" class=\"footnote-ref\" role=\"doc-noteref\">{number}</a></sup>"
        ),
    );
}

fn render_footnote_event<'a>(
    index: usize,
    markdown: &'a str,
    events: &[(Event<'a>, Range<usize>)],
    reference_html: &HashMap<usize, String>,
    output: &mut Vec<Event<'a>>,
) {
    let (event, range) = &events[index];
    if let Some(html) = reference_html.get(&index) {
        output.push(Event::Html(html.clone().into()));
    } else if matches!(event, Event::FootnoteReference(_)) {
        output.extend(unresolved_footnote_reference(markdown, range.clone()));
    } else {
        output.push(event.clone());
    }
}

fn unresolved_footnote_reference<'a>(markdown: &'a str, range: Range<usize>) -> Vec<Event<'a>> {
    let Some(source) = markdown.get(range) else {
        return Vec::new();
    };
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    Parser::new_ext(source, options)
        .filter(|event| {
            !matches!(
                event,
                Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph)
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::render_markdown;

    #[test]
    fn renders_extensions_and_unique_heading_ids() {
        let html = render_markdown(
            "## Repeat & reuse\n\n## Repeat & reuse\n\n~~gone~~\n\n| a | b |\n| - | - |\n| 1 | 2 |\n\n- [x] done\n- [ ] todo\n",
        );
        assert!(html.contains(r#"<h2 id="repeat--reuse">"#));
        assert!(html.contains(r#"<h2 id="repeat--reuse-1">"#));
        assert!(html.contains("<del>gone</del>"));
        assert!(html.contains("<table>"));
        assert!(html.contains("type=\"checkbox\""));
    }

    #[test]
    fn headings_include_inline_text_and_stay_unique() {
        let html = render_markdown(
            "# A **bold** `code` [link](https://site.example)\n\n# A **bold** `code` [link](https://site.example)\n\n# !!!\n",
        );
        assert!(html.contains(r#"<h1 id="a-bold-code-link">"#));
        assert!(html.contains(r#"<h1 id="a-bold-code-link-1">"#));
        assert!(html.contains(r#"<h1 id="heading">!!!</h1>"#));
    }

    #[test]
    fn linkifies_plain_text_only() {
        let html = render_markdown(
            "Visit https://outside.example, www.other.example and me@example.org. `https://code.example` [local](https://site.example) blade.php.\n",
        );
        assert!(html.contains(r#"href="https://outside.example""#));
        assert!(html.contains(r#"href="http://www.other.example""#));
        assert!(html.contains(r#"href="mailto:me@example.org""#));
        assert!(html.contains(r#"<code>https://code.example</code>"#));
        assert!(html.contains(r#"<a href="https://site.example">local</a>"#));
        assert!(html.contains("blade.php."));
        assert!(!html.contains(r#"href="http://blade.php""#));
    }

    #[test]
    fn linkifies_whole_urls_that_contain_markdown_delimiters() {
        for url in [
            "https://en.wikipedia.org/wiki/Foo_(film)",
            "https://site.example/~user/page",
            "https://site.example/a_b_c",
            "https://site.example/?a_b=1&c[]=1",
        ] {
            let html = render_markdown(&format!("See {url} now.\n"));
            let text = url.replace('&', "&amp;");
            assert!(html.contains(&format!(">{text}</a> now.")), "{html}");
            assert_eq!(html.matches("<a ").count(), 1, "{html}");
        }
        assert!(render_markdown("(https://site.example/x_(y))\n")
            .contains(r#"(<a href="https://site.example/x_(y)">https://site.example/x_(y)</a>)"#));
    }

    #[test]
    fn preserves_raw_html() {
        let html = render_markdown(
            "<div><strong>Trusted</strong></div>\n\n<a href=\"https://outside.example\" rel=\"author NOOPENER\">raw</a>\n",
        );
        assert!(html.contains("<div><strong>Trusted</strong></div>"));
        assert!(html.contains(r#"<a href="https://outside.example" rel="author NOOPENER">raw</a>"#));
    }

    #[test]
    fn linkification_skips_inline_html_content() {
        let html = render_markdown(
            "<span>https://inside.example me@inside.example</span>\n\n<div>\nhttps://block.example\n</div>\n\nhttps://outside.example\n",
        );
        assert!(html.contains("<span>https://inside.example me@inside.example</span>"));
        assert!(html.contains("<div>\nhttps://block.example\n</div>"));
        assert!(html.contains("<a href=\"https://outside.example\">https://outside.example</a>"));
        assert!(!html.contains("href=\"https://inside.example\""));
        assert!(!html.contains("href=\"mailto:me@inside.example\""));
        assert!(!html.contains("href=\"https://block.example\""));
    }

    #[test]
    fn raw_html_embed_keeps_the_soft_break_before_it() {
        assert_eq!(
            render_markdown("- Description:\n\t<div>embed</div>\n"),
            "<ul>\n<li>Description:\n  <div>embed</div>\n</li>\n</ul>\n"
        );
    }

    #[test]
    fn heading_slugs_follow_ascii_rules_and_deduplicate() {
        let html = render_markdown("# Café and 東京\n\n# Café and 東京\n");
        assert!(html.contains(r#"<h1 id="caf-and-">"#));
        assert!(html.contains(r#"<h1 id="caf-and--1">"#));
        assert_eq!(super::heading_slug("!!!"), "heading");
    }

    #[test]
    fn raw_video_html_keeps_its_source_whitespace() {
        let source = concat!(
            "Before.\n\n",
            "<div style=\"position:relative;padding-bottom:56.25%;height:0;overflow:hidden;\">\n",
            "  <iframe src=\"https://video.example/embed/id\"></iframe>\n",
            "</div>\n",
        );
        assert_eq!(
            render_markdown(source),
            concat!(
                "<p>Before.</p>\n",
                "<div style=\"position:relative;padding-bottom:56.25%;height:0;overflow:hidden;\">\n",
                "  <iframe src=\"https://video.example/embed/id\"></iframe>\n",
                "</div>\n",
            )
        );
    }

    #[test]
    fn footnotes_follow_reference_order_and_render_at_bottom() {
        let markdown = "Text[^b] and[^a] and again[^b].\n\n[^a]: alpha\n[^b]: beta\n    second\n\n[^unused]: nope\n";
        let html = render_markdown(markdown);
        assert!(html.starts_with(
            "<p>Text<sup id=\"fnref:1\"><a href=\"#fn:1\" class=\"footnote-ref\" role=\"doc-noteref\">1</a></sup> and<sup id=\"fnref:2\"><a href=\"#fn:2\" class=\"footnote-ref\" role=\"doc-noteref\">2</a></sup>"
        ));
        assert!(
            html.find("<li id=\"fn:1\">\n<p>beta").unwrap()
                < html.find("<li id=\"fn:2\">\n<p>alpha").unwrap()
        );
        assert!(html.contains("href=\"#fnref:1\" class=\"footnote-backref\""));
        assert!(html.contains("href=\"#fnref1:1\" class=\"footnote-backref\""));
        assert!(html.contains("href=\"#fnref:2\" class=\"footnote-backref\""));
        assert!(!html.contains("nope"));
        assert_eq!(html.matches("class=\"footnote-backref\"").count(), 3);
    }

    #[test]
    fn repeated_footnote_references_keep_distinct_backlinks() {
        let html = render_markdown("First[^n], then[^n], then again[^n].\n\n[^n]: Note.\n");
        assert!(html.contains("id=\"fnref:1\""));
        assert!(html.contains("id=\"fnref1:1\""));
        assert!(html.contains("id=\"fnref2:1\""));
        assert_eq!(html.matches("class=\"footnote-ref\"").count(), 3);
        assert_eq!(html.matches("class=\"footnote-backref\"").count(), 3);
    }

    #[test]
    fn footnote_content_and_backlinks_stay_inside_the_list_item() {
        let html = render_markdown("Body[^n].\n\n[^n]:\n    ```go\n    code\n    ```\n");
        assert!(
            html.contains("<li id=\"fn:1\">\n<pre><code class=\"language-go\">code\n</code></pre>")
        );
        assert!(html.contains(
            "class=\"footnote-backref\" role=\"doc-backlink\">&#x21a9;&#xfe0e;</a></li>"
        ));
    }

    #[test]
    fn footnote_backlinks_stay_inside_the_final_paragraph() {
        let html = render_markdown("Body[^n].\n\n[^n]: First paragraph.\n\n    Final paragraph.\n");
        assert!(html.contains(
            "Final paragraph.&#160;<a href=\"#fnref:1\" class=\"footnote-backref\" role=\"doc-backlink\">&#x21a9;&#xfe0e;</a></p>"
        ));
    }

    #[test]
    fn footnote_backlinks_follow_a_final_list() {
        let html = render_markdown("Body[^n].\n\n[^n]:\n    - item\n");
        assert!(html.contains(
            "</ul>\n&#160;<a href=\"#fnref:1\" class=\"footnote-backref\" role=\"doc-backlink\">&#x21a9;&#xfe0e;</a></li>"
        ));
    }

    #[test]
    fn unresolved_footnotes_remain_literal() {
        assert_eq!(render_markdown("[^missing]\n"), "<p>[^missing]</p>\n");
        let html = render_markdown("Body[^n].\n\n[^n]: Note[^missing].\n");
        assert!(html
            .contains("<p>Note[^missing].&#160;<a href=\"#fnref:1\" class=\"footnote-backref\""));
        assert_eq!(html.matches("class=\"footnote-ref\"").count(), 1);
    }
}
