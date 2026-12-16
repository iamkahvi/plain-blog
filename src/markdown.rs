use pulldown_cmark::{html, CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use unicode_general_category::{get_general_category, GeneralCategory};

/// Render Markdown with the extensions and HTML conventions used by Goldmark.
pub(crate) fn render_markdown(markdown: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    // Keep original offsets for source-based passes after table input normalization.
    let (parser_markdown, source_offsets) = goldmark_table_parser_source(markdown);
    let (parser_markdown, source_offsets, form_feed_marker) =
        goldmark_form_feed_entity_source(markdown, parser_markdown, source_offsets);
    let (parser_markdown, source_offsets, bare_cr_marker, leading_cr_marker) =
        goldmark_preserve_bare_carriage_returns(markdown, parser_markdown, source_offsets);
    let (parser_markdown, source_offsets, quoted_html_tab_marker) = goldmark_quoted_html_tab_source(
        markdown,
        parser_markdown,
        source_offsets,
        form_feed_marker,
    );
    let parsed = Parser::new_ext(&parser_markdown, options)
        .into_offset_iter()
        .map(|(event, range)| (event, map_source_range(range, &source_offsets)))
        .collect::<Vec<_>>();
    let parsed = goldmark_restore_form_feed_entity_events(parsed, form_feed_marker);
    let parsed = goldmark_remove_quoted_html_tab_markers(parsed, quoted_html_tab_marker);
    let parsed =
        goldmark_raw_html_line_endings(markdown, bare_cr_marker, leading_cr_marker, parsed);
    let parsed = goldmark_fenced_code_info(bare_cr_marker, leading_cr_marker, parsed);
    let parsed = goldmark_code_block_crlf(markdown, parsed);
    let parsed = goldmark_trim_leading_bare_cr_markers(markdown, leading_cr_marker, parsed);
    let parsed = goldmark_trim_trailing_bare_cr_markers(markdown, bare_cr_marker, parsed);
    let parsed = goldmark_code_span_opening_newlines(markdown, parsed);
    let parsed = goldmark_heading_task_markers(markdown, parsed);
    let parsed = goldmark_out_of_range_hex_entities(markdown, parsed);
    let linkify_index =
        if has_linkify_candidates(markdown) || events_have_linkify_candidates(&parsed) {
            LinkifySourceIndex::new(markdown)
        } else {
            LinkifySourceIndex::empty()
        };
    let parsed = goldmark_single_tilde_strikethrough(markdown, parsed, &linkify_index);
    let events = add_heading_ids(markdown, parsed);
    let events = linkify(events, markdown, bare_cr_marker, &linkify_index);
    let events = goldmark_heading_trailing_spaces(markdown, events);
    let events = goldmark_hard_break_spaces(markdown, events);
    let events = goldmark_footnotes(markdown, events);
    let mut image_break_marker = "goblogmarkdownimagebreak".to_owned();
    while markdown.contains(&image_break_marker) {
        image_break_marker.push('x');
    }
    let events = goldmark_renderer_events(events, &image_break_marker);
    let events = goldmark_list_html_block_breaks(events);
    let mut render_marker = "<!--go-blog-markdown-render-".to_owned();
    let mut suffix = 0;
    while markdown.contains(&render_marker) {
        suffix += 1;
        render_marker = format!("<!--go-blog-markdown-render-{suffix}-");
    }
    let events = mark_renderer_events(events, &render_marker);
    let mut attribute_marker = "goblogmarkdownattribute".to_owned();
    while markdown.contains(&attribute_marker) {
        attribute_marker.push('x');
    }
    let url_marker = format!("{attribute_marker}url");
    let title_marker = format!("{attribute_marker}title");
    let events = mark_markdown_attribute_events(events, &url_marker, &title_marker);

    let mut rendered = String::new();
    html::push_html(&mut rendered, events.into_iter());
    let rendered = rendered.replace([leading_cr_marker, bare_cr_marker], "\r");
    let rendered = rendered.replace(form_feed_marker, "\u{000c}");
    let rendered = normalize_markdown_attribute_values(rendered, &url_marker, &title_marker);
    let rendered = normalize_markdown_images(rendered, &render_marker, &image_break_marker);
    let rendered = normalize_markdown_task_markers(rendered, &render_marker);
    let rendered = normalize_markdown_breaks(rendered, &render_marker);
    let rendered = normalize_markdown_rules(rendered, &render_marker);
    normalize_markdown_tables(rendered, &render_marker)
}

enum SourceOffsets {
    Identity,
    Mapped(Vec<usize>),
}

impl SourceOffsets {
    fn get(&self, index: usize) -> usize {
        match self {
            Self::Identity => index,
            Self::Mapped(offsets) => offsets[index],
        }
    }

    fn extend_range(&self, output: &mut Vec<usize>, range: Range<usize>) {
        match self {
            Self::Identity => output.extend(range),
            Self::Mapped(offsets) => output.extend_from_slice(&offsets[range]),
        }
    }
}

fn goldmark_form_feed_entity_source(
    markdown: &str,
    parser_markdown: String,
    source_offsets: SourceOffsets,
) -> (String, SourceOffsets, char) {
    let marker = (0xe000..=0xf8ff)
        .chain(0xf0000..=0xffffd)
        .filter_map(char::from_u32)
        .find(|candidate| !markdown.contains(*candidate))
        .expect("a private-use marker must be available");
    if !parser_markdown.contains("&#12;") {
        return (parser_markdown, source_offsets, marker);
    }

    let mut normalized = String::with_capacity(parser_markdown.len());
    let mut normalized_offsets = vec![source_offsets.get(0)];
    let mut index = 0;

    while index < parser_markdown.len() {
        if parser_markdown[index..].starts_with("&#12;") {
            let entity_end = index + "&#12;".len();
            let source_start = source_offsets.get(index);
            let source_end = source_offsets.get(entity_end);
            if markdown.get(source_start..source_end) == Some("&#12;") {
                normalized.push(marker);
                normalized_offsets.extend(
                    std::iter::repeat_n(source_start, marker.len_utf8().saturating_sub(1))
                        .chain(std::iter::once(source_end)),
                );
                index = entity_end;
                continue;
            }
        }

        let character = parser_markdown[index..]
            .chars()
            .next()
            .expect("index must point to a character");
        let end = index + character.len_utf8();
        normalized.push(character);
        source_offsets.extend_range(&mut normalized_offsets, index + 1..end + 1);
        index = end;
    }

    (
        normalized,
        SourceOffsets::Mapped(normalized_offsets),
        marker,
    )
}

fn goldmark_restore_form_feed_entity_events<'a>(
    events: Vec<(Event<'a>, Range<usize>)>,
    marker: char,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut restored = Vec::with_capacity(events.len());
    let mut code_block_depth = 0usize;
    let mut image_depth = 0usize;

    for (event, range) in events {
        let event = match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                code_block_depth += 1;
                Event::Start(Tag::CodeBlock(kind))
            }
            Event::End(TagEnd::CodeBlock) => {
                code_block_depth = code_block_depth.saturating_sub(1);
                Event::End(TagEnd::CodeBlock)
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => Event::Start(Tag::Link {
                link_type,
                dest_url: restore_form_feed_entity_value(dest_url, marker),
                title: restore_form_feed_entity_value(title, marker),
                id,
            }),
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                image_depth += 1;
                Event::Start(Tag::Image {
                    link_type,
                    dest_url: restore_form_feed_entity_value(dest_url, marker),
                    title: restore_form_feed_entity_value(title, marker),
                    id,
                })
            }
            Event::End(TagEnd::Image) => {
                image_depth = image_depth.saturating_sub(1);
                Event::End(TagEnd::Image)
            }
            Event::Text(text) if text.contains(marker) && code_block_depth > 0 => {
                Event::Text(CowStr::from(text.replace(marker, "&#12;")))
            }
            Event::Text(text) if text.contains(marker) && image_depth > 0 => Event::Text(text),
            Event::Text(text) if text.contains(marker) => {
                let mut remaining = text.as_ref();
                while let Some(marker_start) = remaining.find(marker) {
                    if marker_start > 0 {
                        restored.push((
                            Event::Text(CowStr::from(remaining[..marker_start].to_owned())),
                            range.clone(),
                        ));
                    }
                    restored.push((Event::Html(CowStr::from("\u{000c}")), range.clone()));
                    remaining = &remaining[marker_start + marker.len_utf8()..];
                }
                if !remaining.is_empty() {
                    restored.push((Event::Text(CowStr::from(remaining.to_owned())), range));
                }
                continue;
            }
            Event::Code(text) if text.contains(marker) => {
                Event::Code(CowStr::from(text.replace(marker, "&#12;")))
            }
            Event::Html(html) if html.contains(marker) => {
                Event::Html(CowStr::from(html.replace(marker, "&#12;")))
            }
            Event::InlineHtml(html) if html.contains(marker) => {
                Event::InlineHtml(CowStr::from(html.replace(marker, "&#12;")))
            }
            event => event,
        };
        restored.push((event, range));
    }

    restored
}

fn restore_form_feed_entity_value<'a>(value: CowStr<'a>, marker: char) -> CowStr<'a> {
    if value.contains(marker) {
        CowStr::from(value.replace(marker, "\u{000c}"))
    } else {
        value
    }
}

fn goldmark_quoted_html_tab_source(
    markdown: &str,
    parser_markdown: String,
    source_offsets: SourceOffsets,
    reserved_marker: char,
) -> (String, SourceOffsets, char) {
    let marker = (0xe000..=0xf8ff)
        .chain(0xf0000..=0xffffd)
        .filter_map(char::from_u32)
        .find(|candidate| {
            *candidate != reserved_marker
                && !markdown.contains(*candidate)
                && !parser_markdown.contains(*candidate)
        })
        .expect("a private-use marker must be available");
    if !markdown.as_bytes().contains(&b'\t') {
        return (parser_markdown, source_offsets, marker);
    }

    let mut quoted_html_tabs = HashSet::new();
    let mut source_start = 0;
    for line_with_ending in markdown.split_inclusive('\n') {
        let line = line_with_ending.trim_end_matches(['\r', '\n']);
        let (quote_end, content) = goldmark_blockquote_content(line);
        if quote_end > 0
            && content.starts_with('\t')
            && goldmark_raw_html_block_terminator(&content[1..]).is_some()
        {
            let position = source_start + quote_end;
            if !goldmark_bare_cr_is_inside_literal_block(markdown, position) {
                quoted_html_tabs.insert(position);
            }
        }
        source_start += line_with_ending.len();
    }

    let parser_positions = parser_markdown
        .char_indices()
        .filter_map(|(position, character)| {
            (character == '\t' && quoted_html_tabs.contains(&source_offsets.get(position)))
                .then_some(position)
        })
        .collect::<HashSet<_>>();
    if parser_positions.is_empty() {
        return (parser_markdown, source_offsets, marker);
    }

    let mut normalized = String::with_capacity(parser_markdown.len());
    let mut normalized_offsets = vec![source_offsets.get(0)];
    for (start, character) in parser_markdown.char_indices() {
        let end = start + character.len_utf8();
        if parser_positions.contains(&start) {
            let source_start = source_offsets.get(start);
            let source_end = source_offsets.get(end);
            normalized.push(marker);
            normalized_offsets.extend(
                std::iter::repeat_n(source_start, marker.len_utf8().saturating_sub(1))
                    .chain(std::iter::once(source_end)),
            );
        } else {
            normalized.push(character);
            source_offsets.extend_range(&mut normalized_offsets, start + 1..end + 1);
        }
    }

    (
        normalized,
        SourceOffsets::Mapped(normalized_offsets),
        marker,
    )
}

fn goldmark_remove_quoted_html_tab_markers<'a>(
    events: Vec<(Event<'a>, Range<usize>)>,
    marker: char,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut normalized = Vec::with_capacity(events.len());
    for (event, range) in events {
        if let Event::Text(text) = event {
            if text.contains(marker) {
                let text = text.replace(marker, "");
                if !text.is_empty() {
                    normalized.push((Event::Text(CowStr::from(text)), range));
                }
                continue;
            }
            normalized.push((Event::Text(text), range));
        } else {
            normalized.push((event, range));
        }
    }
    normalized
}

fn goldmark_preserve_bare_carriage_returns(
    markdown: &str,
    parser_markdown: String,
    source_offsets: SourceOffsets,
) -> (String, SourceOffsets, char, char) {
    let candidates = [
        '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}',
        '\u{2007}', '\u{2008}', '\u{2009}', '\u{200a}', '\u{202f}', '\u{205f}', '\u{3000}',
    ];
    let mut available = candidates
        .into_iter()
        .filter(|marker| !markdown.contains(*marker));
    let marker = available.next().unwrap_or('\u{f0000}');
    let leading_marker = available.next().unwrap_or('\u{f0001}');
    let has_bare_cr = markdown
        .match_indices('\r')
        .any(|(position, _)| markdown.as_bytes().get(position + 1) != Some(&b'\n'));
    if !has_bare_cr {
        return (parser_markdown, source_offsets, marker, leading_marker);
    }

    let mut normalized = String::with_capacity(parser_markdown.len());
    let mut normalized_offsets = vec![source_offsets.get(0)];

    for (start, character) in parser_markdown.char_indices() {
        let end = start + character.len_utf8();
        let source_start = source_offsets.get(start);
        let source_end = source_offsets.get(end);
        let is_bare_carriage_return = character == '\r'
            && markdown.get(source_start..source_end) == Some("\r")
            && markdown.as_bytes().get(source_end) != Some(&b'\n');
        if is_bare_carriage_return {
            if goldmark_bare_cr_before_task_marker(markdown, source_start)
                || goldmark_bare_cr_ends_thematic_break(markdown, source_start)
                || goldmark_bare_cr_is_in_blank_line(markdown, source_start)
            {
                *normalized_offsets
                    .last_mut()
                    .expect("source offsets always have a boundary") = source_end;
                continue;
            }
            let replacement = if goldmark_bare_cr_is_leading(markdown, source_start) {
                leading_marker
            } else {
                marker
            };
            normalized.push(replacement);
            normalized_offsets.extend(
                std::iter::repeat_n(source_start, replacement.len_utf8().saturating_sub(1))
                    .chain(std::iter::once(source_end)),
            );
        } else {
            normalized.push(character);
            source_offsets.extend_range(&mut normalized_offsets, start + 1..end + 1);
        }
    }

    (
        normalized,
        SourceOffsets::Mapped(normalized_offsets),
        marker,
        leading_marker,
    )
}

fn goldmark_bare_cr_is_in_blank_line(markdown: &str, position: usize) -> bool {
    if goldmark_bare_cr_is_inside_literal_block(markdown, position) {
        return false;
    }
    let line_start = markdown[..position]
        .rfind('\n')
        .map_or(0, |offset| offset + 1);
    let line_end = markdown[position..]
        .find('\n')
        .map_or(markdown.len(), |offset| position + offset);
    markdown[line_start..line_end]
        .bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
}

fn goldmark_bare_cr_ends_thematic_break(markdown: &str, position: usize) -> bool {
    if goldmark_bare_cr_is_inside_literal_block(markdown, position)
        || !goldmark_bare_cr_is_trailing_whitespace(markdown, position)
    {
        return false;
    }
    let line_start = markdown[..position]
        .rfind('\n')
        .map_or(0, |offset| offset + 1);
    let prefix = &markdown[line_start..position];
    let content_start = goldmark_container_content_start(prefix).0;
    let content = prefix[content_start..].trim_matches([' ', '\t']);
    let mut characters = content.bytes();
    let Some(marker) = characters.next() else {
        return false;
    };
    matches!(marker, b'*' | b'-' | b'_')
        && characters.all(|character| character == marker)
        && content.len() >= 3
}

fn goldmark_bare_cr_is_inside_literal_block(markdown: &str, position: usize) -> bool {
    let line_start = markdown[..position]
        .rfind('\n')
        .map_or(0, |offset| offset + 1);
    let mut in_fence = false;
    let mut raw_html_block_end: Option<String> = None;
    for line_with_ending in markdown[..line_start].split_inclusive('\n') {
        let line = line_with_ending.trim_end_matches(['\r', '\n']);
        let (content_start, _) = goldmark_container_content_start(line);
        let content_line = &line[content_start..];
        let (_, quoted_line) = goldmark_blockquote_content(line);
        if let Some(end_marker) = &raw_html_block_end {
            let ended = if end_marker.is_empty() {
                quoted_line.trim().is_empty()
            } else {
                quoted_line.to_ascii_lowercase().contains(end_marker)
            };
            if ended {
                raw_html_block_end = None;
            }
            continue;
        }
        let trimmed = content_line.trim_start_matches(' ');
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(end_marker) = goldmark_raw_html_block_terminator(content_line) {
            if end_marker.is_empty() || !content_line.to_ascii_lowercase().contains(&end_marker) {
                raw_html_block_end = Some(end_marker);
            }
        }
    }
    in_fence || raw_html_block_end.is_some()
}

fn goldmark_bare_cr_is_trailing_whitespace(markdown: &str, position: usize) -> bool {
    if markdown.as_bytes().get(position + 1) == Some(&b'\n') {
        return false;
    }
    let after = &markdown[position + 1..];
    let line_end = after.find('\n').unwrap_or(after.len());
    let mut trailing = &after[..line_end];
    while trailing.ends_with('\r') {
        trailing = &trailing[..trailing.len() - 1];
    }
    trailing.bytes().all(|byte| matches!(byte, b' ' | b'\t'))
}

fn goldmark_bare_cr_before_task_marker(markdown: &str, position: usize) -> bool {
    let line_start = markdown[..position]
        .rfind('\n')
        .map_or(0, |offset| offset + 1);
    let prefix = &markdown[line_start..position];
    if goldmark_bare_cr_is_inside_literal_block(markdown, position)
        || !goldmark_bare_cr_is_leading(markdown, position)
        || !goldmark_container_content_start(prefix).1
    {
        return false;
    }
    let after = &markdown[position + 1..];
    let after = after.trim_start_matches(|character: char| character.is_ascii_whitespace());
    ["[ ]", "[x]", "[X]"]
        .into_iter()
        .any(|marker| after.starts_with(marker))
}

fn goldmark_bare_cr_is_leading(markdown: &str, position: usize) -> bool {
    let line_start = markdown[..position]
        .rfind('\n')
        .map_or(0, |offset| offset + 1);
    let prefix = &markdown[line_start..position];
    let mut content_start = goldmark_container_content_start(prefix).0;
    let remaining = &prefix[content_start..];
    let heading_hashes = remaining.bytes().take_while(|byte| *byte == b'#').count();
    if (1..=6).contains(&heading_hashes)
        && remaining
            .as_bytes()
            .get(heading_hashes)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        content_start += heading_hashes + 1;
    }
    prefix[content_start..]
        .bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
}

fn goldmark_raw_html_line_endings<'a>(
    markdown: &str,
    bare_cr_marker: char,
    leading_cr_marker: char,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !markdown.as_bytes().contains(&b'\r') {
        return events;
    }

    events
        .into_iter()
        .map(|(event, range)| {
            let html = match &event {
                Event::Html(html) | Event::InlineHtml(html) => html,
                _ => return (event, range),
            };
            if html.as_ref() == "\n"
                && markdown.get(range.clone()) == Some("\n")
                && range.start > 0
                && markdown.as_bytes().get(range.start - 1) == Some(&b'\r')
            {
                let restored = CowStr::from("\r\n");
                let event = match event {
                    Event::Html(_) => Event::Html(restored),
                    Event::InlineHtml(_) => Event::InlineHtml(restored),
                    _ => unreachable!(),
                };
                return (event, range);
            }
            let Some(source) = markdown
                .get(range.clone())
                .filter(|source| source.contains('\r'))
            else {
                return (event, range);
            };
            let mut normalized_source = String::with_capacity(source.len());
            let mut characters = source.char_indices().peekable();
            while let Some((offset, character)) = characters.next() {
                if character == '\r' {
                    if characters.peek().is_some_and(|(_, next)| *next == '\n') {
                        characters.next();
                        normalized_source.push('\n');
                    } else if goldmark_bare_cr_is_leading(markdown, range.start + offset) {
                        normalized_source.push(leading_cr_marker);
                    } else {
                        normalized_source.push(bare_cr_marker);
                    }
                } else {
                    normalized_source.push(character);
                }
            }
            if normalized_source != html.as_ref() {
                return (event, range);
            }

            let restored = CowStr::from(source.to_owned());
            let event = match event {
                Event::Html(_) => Event::Html(restored),
                Event::InlineHtml(_) => Event::InlineHtml(restored),
                _ => unreachable!(),
            };
            (event, range)
        })
        .collect()
}

fn goldmark_fenced_code_info<'a>(
    bare_cr_marker: char,
    leading_cr_marker: char,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !events.iter().any(|(event, _)| {
        matches!(
            event,
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
                if info.contains(bare_cr_marker) || info.contains(leading_cr_marker)
        )
    }) {
        return events;
    }

    events
        .into_iter()
        .map(|(event, range)| {
            let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) = event else {
                return (event, range);
            };
            let info = info
                .chars()
                .map(|character| {
                    if character == leading_cr_marker {
                        bare_cr_marker
                    } else {
                        character
                    }
                })
                .collect::<String>();
            if !info.contains(bare_cr_marker) {
                return (
                    Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info.into()))),
                    range,
                );
            }

            let info = info
                .trim_start_matches(bare_cr_marker)
                .trim_start_matches([' ', '\t'])
                .trim_end_matches(bare_cr_marker)
                .replace(bare_cr_marker, "\r");
            (
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(CowStr::from(info)))),
                range,
            )
        })
        .collect()
}

fn goldmark_trim_leading_bare_cr_markers<'a>(
    markdown: &str,
    marker: char,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut normalized = Vec::with_capacity(events.len());
    let mut in_code_block = 0usize;
    let mut skip_leading_break = false;
    for (event, range) in events {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block += 1;
                skip_leading_break = false;
                normalized.push((Event::Start(Tag::CodeBlock(kind)), range));
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = in_code_block.saturating_sub(1);
                normalized.push((Event::End(TagEnd::CodeBlock), range));
            }
            Event::Text(text) if in_code_block == 0 && text.contains(marker) => {
                let text = text.trim_start_matches(|character| {
                    character == marker || matches!(character, ' ' | '\t')
                });
                skip_leading_break = text.is_empty();
                let source_start = range.start;
                let trimmed_source_end = markdown
                    .get(range.clone())
                    .into_iter()
                    .flat_map(str::char_indices)
                    .filter_map(|(offset, character)| {
                        (character == '\r'
                            && goldmark_bare_cr_is_leading(markdown, source_start + offset))
                        .then_some(source_start + offset + 1)
                    })
                    .max()
                    .unwrap_or(source_start);
                normalized.push((
                    Event::Text(CowStr::from(text.to_owned())),
                    trimmed_source_end..range.end,
                ));
            }
            Event::SoftBreak | Event::HardBreak if in_code_block == 0 && skip_leading_break => {}
            Event::Text(text) => {
                if !text.trim().is_empty() {
                    skip_leading_break = false;
                }
                normalized.push((Event::Text(text), range));
            }
            other => {
                skip_leading_break = false;
                normalized.push((other, range));
            }
        }
    }

    let mut without_empty_paragraphs = Vec::with_capacity(normalized.len());
    let mut paragraph_start = None;
    for (event, range) in normalized {
        match event {
            Event::Start(Tag::Paragraph) => {
                paragraph_start = Some(without_empty_paragraphs.len());
                without_empty_paragraphs.push((Event::Start(Tag::Paragraph), range));
            }
            Event::End(TagEnd::Paragraph) => {
                if let Some(start) = paragraph_start.take() {
                    let empty = without_empty_paragraphs[start + 1..]
                        .iter()
                        .all(|(event, _)| {
                            matches!(event, Event::SoftBreak | Event::HardBreak)
                                || matches!(event, Event::Text(text) if text.trim().is_empty())
                        });
                    if empty {
                        without_empty_paragraphs.truncate(start);
                    } else {
                        without_empty_paragraphs.push((Event::End(TagEnd::Paragraph), range));
                    }
                } else {
                    without_empty_paragraphs.push((Event::End(TagEnd::Paragraph), range));
                }
            }
            other => without_empty_paragraphs.push((other, range)),
        }
    }
    without_empty_paragraphs
}

fn goldmark_trim_trailing_bare_cr_markers<'a>(
    markdown: &str,
    marker: char,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !events
        .iter()
        .any(|(event, _)| matches!(event, Event::Text(text) if text.contains(marker)))
    {
        return events;
    }

    let mut in_code_block = 0usize;
    events
        .into_iter()
        .map(|(event, range)| match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block += 1;
                (Event::Start(Tag::CodeBlock(kind)), range)
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = in_code_block.saturating_sub(1);
                (Event::End(TagEnd::CodeBlock), range)
            }
            Event::Text(text) if in_code_block == 0 && text.contains(marker) => {
                let trailing_cr_count = markdown
                    .get(range.clone())
                    .map(|source| {
                        source
                            .char_indices()
                            .filter(|(offset, character)| {
                                *character == '\r'
                                    && goldmark_bare_cr_is_trailing_whitespace(
                                        markdown,
                                        range.start + *offset,
                                    )
                            })
                            .count()
                    })
                    .unwrap_or_default();
                let mut remaining = trailing_cr_count;
                let mut trim_after_marker = false;
                let mut normalized = String::with_capacity(text.len());
                for character in text.chars() {
                    if character == marker && remaining > 0 {
                        remaining -= 1;
                        trim_after_marker = true;
                        while normalized
                            .chars()
                            .next_back()
                            .is_some_and(|previous| matches!(previous, ' ' | '\t'))
                        {
                            normalized.pop();
                        }
                    } else if trim_after_marker && matches!(character, ' ' | '\t') {
                        continue;
                    } else {
                        trim_after_marker = false;
                        normalized.push(character);
                    }
                }
                (Event::Text(CowStr::from(normalized)), range)
            }
            other => (other, range),
        })
        .collect()
}

fn goldmark_code_block_crlf<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !markdown.contains("\r\n") {
        return events;
    }

    let mut in_code_block = 0usize;
    events
        .into_iter()
        .map(|(event, range)| match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block += 1;
                (Event::Start(Tag::CodeBlock(kind)), range)
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = in_code_block.saturating_sub(1);
                (Event::End(TagEnd::CodeBlock), range)
            }
            Event::Text(text) if in_code_block > 0 => {
                let source = markdown.get(range.clone());
                let restored = source
                    .filter(|source| {
                        source.contains("\r\n") && source.replace("\r\n", "\n") == text.as_ref()
                    })
                    .map(str::to_owned)
                    .or_else(|| {
                        let mut restored = String::with_capacity(text.len());
                        let mut changed = false;
                        for (offset, character) in text.char_indices() {
                            if character == '\n' {
                                let source_offset = range.start + offset;
                                let bytes = markdown.as_bytes();
                                let follows_carriage_return = source_offset > 0
                                    && bytes.get(source_offset - 1) == Some(&b'\r')
                                    && bytes.get(source_offset) == Some(&b'\n');
                                let precedes_line_feed = bytes.get(source_offset) == Some(&b'\r')
                                    && bytes.get(source_offset + 1) == Some(&b'\n');
                                if follows_carriage_return || precedes_line_feed {
                                    restored.push('\r');
                                    changed = true;
                                }
                            }
                            restored.push(character);
                        }
                        changed.then_some(restored)
                    });
                if let Some(restored) = restored {
                    (Event::Text(CowStr::from(restored)), range)
                } else {
                    (Event::Text(text), range)
                }
            }
            other => (other, range),
        })
        .collect()
}

fn goldmark_code_span_opening_newlines<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !markdown.as_bytes().contains(&b'`') {
        return events;
    }

    events
        .into_iter()
        .map(|(event, range)| {
            let Event::Code(text) = event else {
                return (event, range);
            };
            let Some(source) = markdown.get(range.clone()) else {
                return (Event::Code(text), range);
            };
            let opening_end = source.bytes().take_while(|byte| *byte == b'`').count();
            if opening_end == 0 {
                return (Event::Code(text), range);
            }
            let closing_end = source
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'`')
                .count();
            if closing_end != opening_end || source.len() < opening_end + closing_end {
                return (Event::Code(text), range);
            }
            let content = &source[opening_end..source.len() - closing_end];
            if !content.contains(['\n', '\r']) {
                return (Event::Code(text), range);
            }
            // Goldmark replaces LF only and omits continuation-line indentation.
            let quote_prefix = markdown[..range.start]
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .trim_start_matches([' ', '\t'])
                .starts_with('>');

            let mut segments = content
                .split_inclusive('\n')
                .enumerate()
                .map(|(index, segment)| {
                    if index == 0 {
                        segment.to_owned()
                    } else {
                        let segment = segment.trim_start_matches([' ', '\t', '\r']);
                        if quote_prefix {
                            let mut segment = segment;
                            while let Some(quoted) = segment.strip_prefix('>') {
                                segment = quoted.trim_start_matches([' ', '\t']);
                            }
                            segment.to_owned()
                        } else {
                            segment.to_owned()
                        }
                    }
                })
                .collect::<Vec<_>>();
            let is_blank = segments.iter().all(|segment| {
                segment
                    .bytes()
                    .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
            });
            let trim_start = segments
                .first()
                .and_then(|segment| segment.as_bytes().first())
                .is_some_and(|byte| matches!(*byte, b' ' | b'\n'));
            let trim_end = segments
                .last()
                .and_then(|segment| segment.as_bytes().last())
                .is_some_and(|byte| matches!(*byte, b' ' | b'\n'));
            if !is_blank && trim_start && trim_end {
                if let Some(first) = segments.first_mut() {
                    first.remove(0);
                }
                if let Some(last) = segments.last_mut() {
                    last.pop();
                }
            }

            let mut normalized = String::new();
            for segment in segments {
                normalized.push_str(&segment.replace('\n', " "));
            }
            (Event::Code(CowStr::from(normalized)), range)
        })
        .collect()
}

fn goldmark_renderer_events<'a>(
    events: Vec<Event<'a>>,
    image_break_marker: &str,
) -> Vec<Event<'a>> {
    let mut normalized = Vec::with_capacity(events.len());
    let mut image_depth = 0usize;
    let mut suppressed_link_depth = 0usize;

    for event in events {
        if suppressed_link_depth > 0 {
            match event {
                Event::Start(_) => suppressed_link_depth += 1,
                Event::End(_) => suppressed_link_depth -= 1,
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(Tag::Image { .. }) => {
                image_depth += 1;
                normalized.push(event);
            }
            Event::End(TagEnd::Image) => {
                image_depth = image_depth.saturating_sub(1);
                normalized.push(event);
            }
            Event::Start(Tag::Link {
                link_type: LinkType::Autolink | LinkType::Email,
                ..
            }) if image_depth > 0 => suppressed_link_depth = 1,
            Event::SoftBreak | Event::HardBreak if image_depth > 0 => {
                normalized.push(Event::Text(CowStr::from(image_break_marker.to_owned())));
            }
            Event::Html(_) | Event::InlineHtml(_) if image_depth > 0 => {}
            Event::Text(text) if image_depth == 0 => {
                push_goldmark_text(&mut normalized, text.as_ref());
            }
            Event::Code(text) if image_depth == 0 => {
                normalized.push(Event::Html("<code>".into()));
                push_goldmark_text(&mut normalized, text.as_ref());
                normalized.push(Event::Html("</code>".into()));
            }
            _ => normalized.push(event),
        }
    }

    normalized
}

fn goldmark_list_html_block_breaks<'a>(events: Vec<Event<'a>>) -> Vec<Event<'a>> {
    let mut normalized = Vec::with_capacity(events.len());
    let mut list_item_depth = 0usize;
    for event in events {
        let starts_html_block =
            matches!(event, Event::Start(Tag::HtmlBlock)) && list_item_depth > 0;
        let previous_event_needs_break = normalized
            .last()
            .is_some_and(|event| !event_ends_with_block_break(event));
        if starts_html_block && previous_event_needs_break {
            normalized.push(Event::Html("\n".into()));
        }

        match event {
            Event::Start(Tag::Item) => list_item_depth += 1,
            Event::End(TagEnd::Item) => list_item_depth = list_item_depth.saturating_sub(1),
            _ => {}
        }
        normalized.push(event);
    }

    normalized
}

fn event_ends_with_block_break(event: &Event<'_>) -> bool {
    match event {
        Event::SoftBreak | Event::HardBreak | Event::Rule => true,
        Event::End(
            TagEnd::Paragraph
            | TagEnd::Heading(_)
            | TagEnd::CodeBlock
            | TagEnd::BlockQuote(_)
            | TagEnd::List(_),
        ) => true,
        Event::Html(html) | Event::InlineHtml(html) => html.ends_with('\n'),
        _ => false,
    }
}

struct GoldmarkTildeDelimiter {
    event_index: usize,
    text_offset: usize,
    original_length: usize,
    remaining: usize,
    can_open: bool,
    can_close: bool,
    scope: usize,
    scope_path: Vec<(usize, bool)>,
}

struct GoldmarkTildeSpan {
    start: (usize, usize),
    end: (usize, usize),
}

fn goldmark_restore_single_tilde_strikethroughs<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut starts = HashMap::<(usize, usize), Vec<usize>>::new();
    let mut replacements = HashMap::<usize, (Event<'a>, Range<usize>)>::new();

    for (index, (event, range)) in events.iter().enumerate() {
        match event {
            Event::Start(Tag::Strikethrough) => {
                starts
                    .entry((range.start, range.end))
                    .or_default()
                    .push(index);
            }
            Event::End(TagEnd::Strikethrough) => {
                let key = (range.start, range.end);
                let Some(start_index) = starts.get_mut(&key).and_then(Vec::pop) else {
                    continue;
                };
                let Some(source) = markdown.get(range.clone()) else {
                    continue;
                };
                let opening_length = source.bytes().take_while(|byte| *byte == b'~').count();
                let closing_run = source
                    .bytes()
                    .rev()
                    .take_while(|byte| *byte == b'~')
                    .count();
                let closing_start = source.len() - closing_run;
                let escaped_closing_tilde = source[..closing_start]
                    .bytes()
                    .rev()
                    .take_while(|byte| *byte == b'\\')
                    .count()
                    % 2
                    != 0;
                let closing_length = closing_run - usize::from(escaped_closing_tilde);
                if opening_length == 0
                    || closing_length == 0
                    || opening_length > 2
                    || closing_length > 2
                    || source.len() < opening_length + closing_length
                {
                    continue;
                }
                replacements.insert(
                    start_index,
                    (
                        Event::Text(CowStr::from(source[..opening_length].to_owned())),
                        range.start..range.start + opening_length,
                    ),
                );
                replacements.insert(
                    index,
                    (
                        Event::Text(CowStr::from(
                            source[source.len() - closing_length..].to_owned(),
                        )),
                        range.end - closing_length..range.end,
                    ),
                );
            }
            _ => {}
        }
    }

    events
        .into_iter()
        .enumerate()
        .map(|(index, event)| replacements.remove(&index).unwrap_or(event))
        .collect()
}

fn goldmark_single_tilde_strikethrough<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
    linkify_index: &LinkifySourceIndex,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !markdown.as_bytes().contains(&b'~') {
        return events;
    }

    let events = goldmark_restore_single_tilde_strikethroughs(markdown, events);
    let mut merged_events: Vec<(Event<'a>, Range<usize>)> = Vec::with_capacity(events.len());
    let mut merged_sources: Vec<Vec<Range<usize>>> = Vec::with_capacity(events.len());
    for (event, range) in events {
        if let Event::Text(text) = event {
            let merged =
                if let Some((Event::Text(previous), previous_range)) = merged_events.last_mut() {
                    if previous_range.end == range.start
                        && markdown.get(previous_range.clone()) == Some(previous.as_ref())
                        && markdown.get(range.clone()) == Some(text.as_ref())
                    {
                        let mut combined = previous.as_ref().to_owned();
                        combined.push_str(text.as_ref());
                        *previous = CowStr::from(combined);
                        previous_range.end = range.end;
                        merged_sources
                            .last_mut()
                            .expect("merged text event must have source ranges")
                            .push(range.clone());
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
            if !merged {
                merged_events.push((Event::Text(text), range.clone()));
                merged_sources.push(vec![range]);
            }
        } else {
            merged_events.push((event, range));
            merged_sources.push(Vec::new());
        }
    }
    let events = merged_events;
    let linkified_url_ranges =
        if has_linkify_candidates(markdown) || events_have_linkify_candidates(&events) {
            let linkify_events = goldmark_linkify_markdown_syntax(
                goldmark_linkify_emphasis_boundaries(events.clone(), markdown, linkify_index),
                markdown,
                linkify_index,
            );
            let mut ranges = linkify_events
                .into_iter()
                .filter_map(|(event, range)| match event {
                    Event::Start(Tag::Link {
                        link_type: LinkType::Autolink,
                        ..
                    }) => Some(range),
                    _ => None,
                })
                .collect::<Vec<_>>();
            ranges.extend(goldmark_linkify_text_url_ranges(
                &events,
                markdown,
                linkify_index,
            ));
            merge_linkify_ranges(&mut ranges);
            ranges
        } else {
            Vec::new()
        };

    let mut delimiters = Vec::new();
    let mut scope = 0;
    let mut next_scope = 1;
    let mut inline_scope_stack = Vec::new();
    let mut scope_path = vec![(scope, false)];
    let mut in_code_block = false;
    for (event_index, (event, range)) in events.iter().enumerate() {
        if goldmark_is_inline_tilde_scope_start(event) {
            inline_scope_stack.push(scope);
            scope = next_scope;
            next_scope += 1;
            let can_cross = matches!(event, Event::Start(Tag::Emphasis | Tag::Strong));
            scope_path.push((scope, can_cross));
        }
        if matches!(event, Event::Start(Tag::CodeBlock(_))) {
            in_code_block = true;
        }
        if let Event::Text(text) = event {
            if !in_code_block && markdown.get(range.clone()) == Some(text.as_ref()) {
                let bytes = text.as_bytes();
                let mut offset = 0;
                while offset < bytes.len() {
                    if bytes[offset] != b'~' {
                        offset += 1;
                        continue;
                    }

                    let start = offset;
                    while offset < bytes.len() && bytes[offset] == b'~' {
                        offset += 1;
                    }
                    let length = offset - start;
                    let source_offset = range.start + start;
                    let source_end = source_offset + length;
                    if length > 2
                        || linkify_range_contains(&linkified_url_ranges, source_offset)
                        || source_offset > 0
                            && markdown.as_bytes().get(source_offset - 1) == Some(&b'~')
                        || markdown.as_bytes().get(source_end) == Some(&b'~')
                        || markdown[..source_offset]
                            .bytes()
                            .rev()
                            .take_while(|byte| *byte == b'\\')
                            .count()
                            % 2
                            != 0
                    {
                        continue;
                    }

                    let before = markdown[..source_offset].chars().next_back().unwrap_or(' ');
                    let after = markdown[source_end..].chars().next().unwrap_or(' ');
                    let (can_open, can_close) = goldmark_tilde_delimiter_flanking(before, after);
                    delimiters.push(GoldmarkTildeDelimiter {
                        event_index,
                        text_offset: start,
                        original_length: length,
                        remaining: length,
                        can_open,
                        can_close,
                        scope,
                        scope_path: scope_path.clone(),
                    });
                }
            }
        }
        if goldmark_is_inline_tilde_scope_end(event) {
            if let Some(parent_scope) = inline_scope_stack.pop() {
                scope = parent_scope;
                scope_path.pop();
            }
        }
        if matches!(
            event,
            Event::End(
                TagEnd::Paragraph
                    | TagEnd::Heading(_)
                    | TagEnd::BlockQuote(_)
                    | TagEnd::List(_)
                    | TagEnd::Item
                    | TagEnd::TableCell
            )
        ) {
            scope = next_scope;
            next_scope += 1;
            scope_path.clear();
            scope_path.push((scope, false));
        }
        if matches!(event, Event::End(TagEnd::CodeBlock)) {
            in_code_block = false;
        }
    }

    if delimiters.is_empty() {
        return restore_goldmark_tilde_text_events(events, &merged_sources);
    }

    let mut active = vec![true; delimiters.len()];
    let mut spans = Vec::new();
    let mut consumed = HashMap::<usize, HashSet<usize>>::new();
    let mut closer_index = 0;
    while closer_index < delimiters.len() {
        if !active[closer_index] || !delimiters[closer_index].can_close {
            closer_index += 1;
            continue;
        }

        let mut retry_closer = true;
        while retry_closer && active[closer_index] && delimiters[closer_index].remaining > 0 {
            retry_closer = false;
            let mut maybe_opener = false;
            let mut found = None;
            for opener_index in (0..closer_index).rev() {
                let opener = &delimiters[opener_index];
                let closer = &delimiters[closer_index];
                if !active[opener_index]
                    || !opener.can_open
                    || !goldmark_tilde_scopes_compatible(opener, closer)
                {
                    continue;
                }
                maybe_opener = true;
                let modulo_three_blocks_match = (opener.can_close || closer.can_open)
                    && (opener.original_length + closer.original_length) % 3 == 0
                    && closer.original_length % 3 != 0;
                if modulo_three_blocks_match {
                    continue;
                }
                let consume = if opener.remaining >= 2 && closer.remaining >= 2 {
                    2
                } else {
                    1
                };
                found = Some((opener_index, consume));
                break;
            }

            let Some((opener_index, consume)) = found else {
                if !maybe_opener && !delimiters[closer_index].can_open {
                    active[closer_index] = false;
                }
                continue;
            };

            let (opener_event, opener_boundary, opener_exhausted) = {
                let opener = &mut delimiters[opener_index];
                let boundary = opener.text_offset + opener.remaining - consume;
                for offset in boundary..opener.text_offset + opener.remaining {
                    consumed
                        .entry(opener.event_index)
                        .or_default()
                        .insert(offset);
                }
                opener.remaining -= consume;
                (opener.event_index, boundary, opener.remaining == 0)
            };
            let (closer_event, closer_offset, closer_exhausted) = {
                let closer = &mut delimiters[closer_index];
                let offset = closer.text_offset + closer.original_length - closer.remaining;
                for offset in offset..offset + consume {
                    consumed
                        .entry(closer.event_index)
                        .or_default()
                        .insert(offset);
                }
                closer.remaining -= consume;
                (closer.event_index, offset, closer.remaining == 0)
            };
            spans.push(GoldmarkTildeSpan {
                start: (opener_event, opener_boundary),
                end: (closer_event, closer_offset),
            });

            active[opener_index + 1..closer_index].fill(false);
            if opener_exhausted {
                active[opener_index] = false;
            }
            if closer_exhausted {
                active[closer_index] = false;
            } else {
                retry_closer = true;
            }
        }
        closer_index += 1;
    }

    if spans.is_empty() {
        return restore_goldmark_tilde_text_events(events, &merged_sources);
    }

    let mut crossed_emphasis_events = goldmark_crossed_emphasis_events(markdown, &events, &spans);
    let mut starts = HashMap::<(usize, usize), Vec<usize>>::new();
    let mut ends = HashMap::<(usize, usize), Vec<usize>>::new();
    for (span_index, span) in spans.iter().enumerate() {
        starts.entry(span.start).or_default().push(span_index);
        ends.entry(span.end).or_default().push(span_index);
    }
    for indexes in starts.values_mut() {
        indexes.sort_by_key(|index| std::cmp::Reverse(spans[*index].end));
    }
    for indexes in ends.values_mut() {
        indexes.sort_by_key(|index| std::cmp::Reverse(spans[*index].start));
    }

    let mut output = Vec::with_capacity(events.len() + spans.len() * 2);
    for (event_index, (event, range)) in events.into_iter().enumerate() {
        if let Some(replacement) = crossed_emphasis_events.remove(&event_index) {
            output.push(replacement);
            continue;
        }
        let Event::Text(text) = event else {
            output.push((event, range));
            continue;
        };
        let Some(event_consumed) = consumed.get(&event_index) else {
            push_goldmark_tilde_text_event(&mut output, text, range, &merged_sources[event_index]);
            continue;
        };

        let text = text.as_ref();
        let mut boundaries = vec![0, text.len()];
        for ((index, offset), _) in starts.iter().chain(ends.iter()) {
            if *index == event_index {
                boundaries.push(*offset);
            }
        }
        boundaries.sort_unstable();
        boundaries.dedup();

        for boundary_index in 0..boundaries.len() {
            let boundary = boundaries[boundary_index];
            let point = range.start + boundary;
            if let Some(indexes) = ends.get(&(event_index, boundary)) {
                for _ in indexes {
                    output.push((Event::End(TagEnd::Strikethrough), point..point));
                }
            }
            if let Some(indexes) = starts.get(&(event_index, boundary)) {
                for _ in indexes {
                    output.push((Event::Start(Tag::Strikethrough), point..point));
                }
            }
            let Some(&next_boundary) = boundaries.get(boundary_index + 1) else {
                continue;
            };
            let mut chunk_start = boundary;
            for offset in boundary..next_boundary {
                if !event_consumed.contains(&offset) {
                    continue;
                }
                if chunk_start < offset {
                    push_goldmark_tilde_text_event(
                        &mut output,
                        CowStr::from(text[chunk_start..offset].to_owned()),
                        range.start + chunk_start..range.start + offset,
                        &merged_sources[event_index],
                    );
                }
                chunk_start = offset + 1;
            }
            if chunk_start < next_boundary {
                push_goldmark_tilde_text_event(
                    &mut output,
                    CowStr::from(text[chunk_start..next_boundary].to_owned()),
                    range.start + chunk_start..range.start + next_boundary,
                    &merged_sources[event_index],
                );
            }
        }
    }
    output
}

fn restore_goldmark_tilde_text_events<'a>(
    events: Vec<(Event<'a>, Range<usize>)>,
    merged_sources: &[Vec<Range<usize>>],
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut restored = Vec::with_capacity(events.len());
    for (event_index, (event, range)) in events.into_iter().enumerate() {
        if let Event::Text(text) = event {
            push_goldmark_tilde_text_event(
                &mut restored,
                text,
                range,
                &merged_sources[event_index],
            );
        } else {
            restored.push((event, range));
        }
    }
    restored
}

fn push_goldmark_tilde_text_event<'a>(
    events: &mut Vec<(Event<'a>, Range<usize>)>,
    text: CowStr<'a>,
    range: Range<usize>,
    source_ranges: &[Range<usize>],
) {
    if source_ranges.len() <= 1 {
        events.push((Event::Text(text), range));
        return;
    }

    let text = text.as_ref();
    for source_range in source_ranges {
        let start = range.start.max(source_range.start);
        let end = range.end.min(source_range.end);
        if start < end {
            let text_start = start - range.start;
            let text_end = end - range.start;
            events.push((
                Event::Text(CowStr::from(text[text_start..text_end].to_owned())),
                start..end,
            ));
        }
    }
}

fn goldmark_linkify_text_url_ranges(
    events: &[(Event<'_>, Range<usize>)],
    markdown: &str,
    linkify_index: &LinkifySourceIndex,
) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    for (event, range) in events {
        let Event::Text(text) = event else {
            continue;
        };
        let Some(source_text) = markdown
            .get(range.clone())
            .filter(|source| *source == text.as_ref())
        else {
            continue;
        };
        let mut search_from = 0;
        while let Some((start, end, _, link_type)) =
            find_link(source_text, search_from, range, markdown, linkify_index)
        {
            if link_type == LinkType::Autolink {
                ranges.push(range.start + start..range.start + end);
            }
            search_from = end.max(start + 1);
        }
    }
    ranges
}

fn merge_linkify_ranges(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        if let Some(previous) = merged.last_mut() {
            if range.start <= previous.end {
                previous.end = previous.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    *ranges = merged;
}

fn linkify_range_contains(ranges: &[Range<usize>], source_offset: usize) -> bool {
    let index = ranges.partition_point(|range| range.start <= source_offset);
    index > 0 && ranges[index - 1].contains(&source_offset)
}

fn goldmark_is_inline_tilde_scope_start(event: &Event<'_>) -> bool {
    matches!(
        event,
        Event::Start(
            Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Subscript
                | Tag::Superscript
                | Tag::Link { .. }
                | Tag::Image { .. }
        )
    )
}

fn goldmark_is_inline_tilde_scope_end(event: &Event<'_>) -> bool {
    matches!(
        event,
        Event::End(
            TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Subscript
                | TagEnd::Superscript
                | TagEnd::Link
                | TagEnd::Image
        )
    )
}

fn goldmark_tilde_scopes_compatible(
    opener: &GoldmarkTildeDelimiter,
    closer: &GoldmarkTildeDelimiter,
) -> bool {
    if opener.scope == closer.scope {
        return true;
    }
    let Some(opener_depth) = closer
        .scope_path
        .iter()
        .position(|(scope, _)| *scope == opener.scope)
    else {
        return false;
    };
    closer.scope_path[opener_depth + 1..]
        .iter()
        .all(|(_, can_cross)| *can_cross)
}

fn goldmark_crossed_emphasis_events<'a>(
    markdown: &str,
    events: &[(Event<'a>, Range<usize>)],
    spans: &[GoldmarkTildeSpan],
) -> HashMap<usize, (Event<'a>, Range<usize>)> {
    let mut replacements = HashMap::new();
    let mut open_tags = Vec::<(bool, usize, Range<usize>)>::new();

    for (index, (event, range)) in events.iter().enumerate() {
        let is_emphasis = match event {
            Event::Start(Tag::Emphasis) => Some(true),
            Event::Start(Tag::Strong) => Some(false),
            _ => None,
        };
        if let Some(is_emphasis) = is_emphasis {
            open_tags.push((is_emphasis, index, range.clone()));
            continue;
        }

        let is_emphasis_end = match event {
            Event::End(TagEnd::Emphasis) => Some(true),
            Event::End(TagEnd::Strong) => Some(false),
            _ => None,
        };
        let Some(is_emphasis_end) = is_emphasis_end else {
            continue;
        };
        let Some(open_index) = open_tags
            .iter()
            .rposition(|(is_emphasis, _, _)| *is_emphasis == is_emphasis_end)
        else {
            continue;
        };
        let (_, start_index, start_range) = open_tags.remove(open_index);
        let tag_range = start_range.start..range.end;
        let crosses_tilde_span = spans.iter().any(|span| {
            let span_start = events[span.start.0].1.start + span.start.1;
            let span_end = events[span.end.0].1.start + span.end.1;
            span_start < tag_range.end
                && tag_range.start < span_end
                && !(span_start <= tag_range.start && span_end >= tag_range.end)
                && !(tag_range.start <= span_start && tag_range.end >= span_end)
        });
        if !crosses_tilde_span {
            continue;
        }

        let Some(source) = markdown.get(tag_range.clone()) else {
            continue;
        };
        let Some(opening_marker) = source.as_bytes().first().copied() else {
            continue;
        };
        let Some(closing_marker) = source.as_bytes().last().copied() else {
            continue;
        };
        let opening_length = source
            .bytes()
            .take_while(|byte| *byte == opening_marker)
            .count();
        let closing_length = source
            .bytes()
            .rev()
            .take_while(|byte| *byte == closing_marker)
            .count();
        if opening_length == 0 || closing_length == 0 {
            continue;
        }
        replacements.insert(
            start_index,
            (
                Event::Text(CowStr::from(source[..opening_length].to_owned())),
                tag_range.start..tag_range.start + opening_length,
            ),
        );
        replacements.insert(
            index,
            (
                Event::Text(CowStr::from(
                    source[source.len() - closing_length..].to_owned(),
                )),
                tag_range.end - closing_length..tag_range.end,
            ),
        );
    }

    replacements
}

fn goldmark_tilde_delimiter_flanking(before: char, after: char) -> (bool, bool) {
    let before_is_punctuation = goldmark_is_punctuation(before);
    let before_is_whitespace = before.is_whitespace();
    let after_is_punctuation = goldmark_is_punctuation(after);
    let after_is_whitespace = after.is_whitespace();
    let can_open = !after_is_whitespace
        && (!after_is_punctuation || before_is_whitespace || before_is_punctuation);
    let can_close = !before_is_whitespace
        && (!before_is_punctuation || after_is_whitespace || after_is_punctuation);
    (can_open, can_close)
}

fn goldmark_is_punctuation(character: char) -> bool {
    // Goldmark uses Unicode 17; unicode-general-category uses Unicode 16.
    // Add only Unicode 17 punctuation and symbol values missing from the crate tables.
    matches!(
        character as u32,
        0x20C1
            | 0x2B96
            | 0xFBC3..=0xFBD2
            | 0xFD90..=0xFD91
            | 0xFDC8..=0xFDCE
            | 0x10ED0..=0x10ED8
            | 0x1CCFA..=0x1CCFC
            | 0x1CEBA..=0x1CED0
            | 0x1CEE0..=0x1CEF0
            | 0x1F6D8
            | 0x1F777..=0x1F77A
            | 0x1F8D0..=0x1F8D8
            | 0x1FA54..=0x1FA57
            | 0x1FA8A
            | 0x1FA8E
            | 0x1FAC8
            | 0x1FACD
            | 0x1FAEA
            | 0x1FAEF
            | 0x1FBFA
    ) || matches!(
        get_general_category(character),
        GeneralCategory::ClosePunctuation
            | GeneralCategory::ConnectorPunctuation
            | GeneralCategory::DashPunctuation
            | GeneralCategory::FinalPunctuation
            | GeneralCategory::InitialPunctuation
            | GeneralCategory::OpenPunctuation
            | GeneralCategory::OtherPunctuation
            | GeneralCategory::CurrencySymbol
            | GeneralCategory::MathSymbol
            | GeneralCategory::ModifierSymbol
            | GeneralCategory::OtherSymbol
    )
}

fn goldmark_heading_trailing_spaces<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut normalized = Vec::with_capacity(events.len());
    for (event, range) in events {
        if matches!(event, Event::End(TagEnd::Heading(_))) {
            if let Some(raw_heading) = markdown.get(range.clone()) {
                if let Some(closing_hashes) = goldmark_atx_closing_hashes(raw_heading) {
                    trim_last_heading_text_whitespace(&mut normalized);
                    trim_atx_closing_hashes(&mut normalized, &closing_hashes);
                } else if atx_heading_has_trailing_whitespace(raw_heading) {
                    trim_last_heading_text_whitespace(&mut normalized);
                }

                let trailing_spaces = goldmark_heading_trailing_space_count(raw_heading);
                if trailing_spaces > 0 {
                    normalized.push((
                        Event::Text(CowStr::from(" ".repeat(trailing_spaces))),
                        range.clone(),
                    ));
                }
            }
        }
        normalized.push((event, range));
    }
    normalized
}

struct AtxClosingHashes<'a> {
    content_before_separator: &'a str,
    separator: &'a str,
    hashes: &'a str,
    trailing_spaces: usize,
}

fn atx_heading_line(raw_heading: &str) -> Option<(&str, &str)> {
    let line = heading_line_content(raw_heading.lines().next().unwrap_or(""));
    let line = line.trim_start_matches(|character: char| character.is_ascii_whitespace());
    let heading_marks = line.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&heading_marks) {
        return None;
    }

    let rest = &line[heading_marks..];
    if !rest.is_empty() && !rest.starts_with(|character: char| character.is_ascii_whitespace()) {
        return None;
    }
    Some((
        rest,
        rest.trim_start_matches(|character: char| character.is_ascii_whitespace()),
    ))
}

fn atx_heading_has_trailing_whitespace(raw_heading: &str) -> bool {
    atx_heading_line(raw_heading).is_some_and(|(_, content)| {
        content
            .chars()
            .next_back()
            .is_some_and(|character| character.is_ascii_whitespace())
    })
}

fn goldmark_atx_closing_hashes(raw_heading: &str) -> Option<AtxClosingHashes<'_>> {
    let (rest, content) = atx_heading_line(raw_heading)?;
    let content = content.trim_end_matches(|character: char| character.is_ascii_whitespace());
    let hash_count = content
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'#')
        .count();
    if hash_count == 0 {
        return None;
    }

    let before_hashes = &content[..content.len() - hash_count];
    let separator_start = before_hashes
        .trim_end_matches(|character: char| character.is_ascii_whitespace())
        .len();
    let separator = &before_hashes[separator_start..];
    let content_before_separator = &before_hashes[..separator_start];
    if separator.is_empty() {
        // The whitespace after the opening marks also separates an empty heading from its closing marks.
        if !content_before_separator.is_empty() || rest.is_empty() {
            return None;
        }
    }

    Some(AtxClosingHashes {
        content_before_separator,
        separator,
        hashes: &content[content.len() - hash_count..],
        trailing_spaces: separator.chars().count().saturating_sub(1),
    })
}

fn trim_last_heading_text_whitespace(events: &mut [(Event<'_>, Range<usize>)]) {
    if let Some((Event::Text(text), _)) = events.last_mut() {
        let trimmed = text.trim_end_matches(|character: char| character.is_ascii_whitespace());
        if trimmed.len() != text.len() {
            *text = CowStr::from(trimmed.to_owned());
        }
    }
}

fn trim_atx_closing_hashes(
    events: &mut [(Event<'_>, Range<usize>)],
    closing_hashes: &AtxClosingHashes<'_>,
) {
    let Some((Event::Text(text), _)) = events.last_mut() else {
        return;
    };

    let suffix = format!("{}{}", closing_hashes.separator, closing_hashes.hashes);
    if let Some(trimmed) = text.strip_suffix(&suffix) {
        *text = CowStr::from(trimmed.to_owned());
    } else if closing_hashes.content_before_separator.is_empty()
        && text.ends_with(closing_hashes.hashes)
    {
        let trimmed = &text[..text.len() - closing_hashes.hashes.len()];
        *text = CowStr::from(trimmed.to_owned());
    }
}

fn goldmark_heading_trailing_space_count(raw_heading: &str) -> usize {
    goldmark_atx_closing_hashes(raw_heading)
        .map(|closing_hashes| closing_hashes.trailing_spaces)
        .unwrap_or(0)
}

fn goldmark_hard_break_spaces<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut normalized = Vec::with_capacity(events.len());
    for (event, range) in events {
        if matches!(event, Event::HardBreak) {
            let source = markdown.get(range.clone()).unwrap_or_default();
            let line = source.trim_end_matches(['\r', '\n']);
            let trailing_whitespace_start = line.trim_end_matches([' ', '\t']).len();
            let trailing_whitespace = &line[trailing_whitespace_start..];
            let trailing_spaces = trailing_whitespace
                .bytes()
                .rev()
                .take_while(|byte| *byte == b' ')
                .count();

            if trailing_whitespace.contains('\t') && trailing_spaces < 2 {
                let preserved = &trailing_whitespace[..trailing_whitespace.len().saturating_sub(1)];
                if !preserved.is_empty() {
                    normalized.push((
                        Event::Text(CowStr::from(preserved.to_owned())),
                        range.clone(),
                    ));
                }
                normalized.push((Event::SoftBreak, range));
                continue;
            }

            let excess_spaces = trailing_spaces.saturating_sub(3);
            if trailing_whitespace.contains('\t') && trailing_spaces >= 3 {
                let preserved = &trailing_whitespace[..trailing_whitespace.len() - trailing_spaces];
                if !preserved.is_empty() {
                    normalized.push((
                        Event::Text(CowStr::from(preserved.to_owned())),
                        range.clone(),
                    ));
                }
            }
            if excess_spaces > 0 {
                normalized.push((
                    Event::Text(CowStr::from(" ".repeat(excess_spaces))),
                    range.clone(),
                ));
            }
        }
        normalized.push((event, range));
    }
    normalized
}

fn push_goldmark_text<'a>(events: &mut Vec<Event<'a>>, text: &str) {
    let mut start = 0;
    for (index, _) in text.match_indices('\"') {
        if start < index {
            events.push(Event::Text(CowStr::from(text[start..index].to_owned())));
        }
        events.push(Event::Html("&quot;".into()));
        start = index + 1;
    }
    if start < text.len() {
        events.push(Event::Text(CowStr::from(text[start..].to_owned())));
    }
}

fn goldmark_heading_task_markers<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !markdown.as_bytes().contains(&b'[') {
        return events;
    }

    let mut normalized = Vec::with_capacity(events.len());
    let mut list_item_depth = 0usize;
    let mut heading_task = None;
    let mut heading_task_strip_until = None;
    let mut skipping_link = false;

    for (event, range) in events {
        if skipping_link {
            if matches!(event, Event::End(TagEnd::Link)) {
                skipping_link = false;
            }
            continue;
        }

        if let Some(strip_until) = heading_task_strip_until {
            if range.start < strip_until {
                if let Event::Text(text) = &event {
                    let drop = (strip_until - range.start).min(text.len());
                    if range.end > strip_until && drop < text.len() {
                        normalized.push((
                            Event::Text(text[drop..].to_owned().into()),
                            strip_until..range.end,
                        ));
                    }
                }
                if range.end >= strip_until {
                    heading_task_strip_until = None;
                }
                continue;
            }
            heading_task_strip_until = None;
        }

        if matches!(event, Event::Start(Tag::Item)) {
            list_item_depth += 1;
        }
        if matches!(event, Event::End(TagEnd::Heading(_))) {
            heading_task = None;
        }
        if list_item_depth > 0 {
            if let Event::Start(Tag::Heading { .. }) = &event {
                heading_task = goldmark_heading_task_prefix(markdown, &range);
            }
        }

        if let Some((task_start, checked)) = heading_task {
            if range.start == task_start {
                if let Some(source) = markdown.get(range.clone()) {
                    let marker_is_valid = markdown
                        .get(task_start..task_start + 3)
                        .is_some_and(|marker| matches!(marker, "[x]" | "[X]" | "[ ]"));
                    if marker_is_valid {
                        if let Event::Text(text) = &event {
                            normalized
                                .push((Event::TaskListMarker(checked), task_start..task_start + 3));
                            let drop = (task_start + 3 - range.start).min(text.len());
                            if range.end > task_start + 3 && drop < text.len() {
                                normalized.push((
                                    Event::Text(text[drop..].to_owned().into()),
                                    task_start + 3..range.end,
                                ));
                            }
                            if range.end < task_start + 3 {
                                heading_task_strip_until = Some(task_start + 3);
                            }
                            heading_task = None;
                            continue;
                        }
                    }
                    if let (
                        Some(suffix),
                        Event::Start(Tag::Link {
                            link_type: LinkType::Inline,
                            ..
                        }),
                    ) = (
                        source
                            .get(3..)
                            .filter(|suffix| suffix.starts_with('('))
                            .filter(|_| marker_is_valid),
                        &event,
                    ) {
                        normalized
                            .push((Event::TaskListMarker(checked), range.start..range.start + 3));
                        normalized.push((
                            Event::Text(suffix.to_owned().into()),
                            range.start + 3..range.end,
                        ));
                        heading_task = None;
                        skipping_link = true;
                        continue;
                    }
                }
            }
        }

        let is_end_item = matches!(event, Event::End(TagEnd::Item));
        normalized.push((event, range));
        if is_end_item {
            list_item_depth = list_item_depth.saturating_sub(1);
        }
    }

    normalized
}

fn goldmark_out_of_range_hex_entities<'a>(
    markdown: &str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !markdown.contains("&#x") && !markdown.contains("&#X") {
        return events;
    }

    events
        .into_iter()
        .map(|(event, range)| {
            let Some(source) = markdown.get(range.clone()) else {
                return (event, range);
            };
            let event = match event {
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }) => Event::Start(Tag::Link {
                    link_type,
                    dest_url: normalize_out_of_range_hex_entities(dest_url, source),
                    title,
                    id,
                }),
                Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    title,
                    id,
                }) => Event::Start(Tag::Image {
                    link_type,
                    dest_url: normalize_out_of_range_hex_entities(dest_url, source),
                    title,
                    id,
                }),
                event => event,
            };
            (event, range)
        })
        .collect()
}

fn normalize_out_of_range_hex_entities<'a>(value: CowStr<'a>, source: &str) -> CowStr<'a> {
    let bytes = value.as_bytes();
    let mut normalized = String::with_capacity(value.len());
    let mut copied_until = 0;
    let mut index = 0;

    while index + 3 < bytes.len() {
        if bytes[index..].starts_with(b"&#x") || bytes[index..].starts_with(b"&#X") {
            let digits_start = index + 3;
            let mut end = digits_start;
            let mut codepoint = Some(0u32);
            while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                codepoint = codepoint
                    .and_then(|number| number.checked_mul(16))
                    .and_then(|number| number.checked_add((bytes[end] as char).to_digit(16)?));
                end += 1;
            }
            if end > digits_start && bytes.get(end) == Some(&b';') {
                end += 1;
                let entity = &value[index..end];
                let invalid = codepoint.and_then(char::from_u32).is_none();
                if invalid && source.contains(entity) {
                    normalized.push_str(&value[copied_until..index]);
                    normalized.push_str("%EF%BF%BD");
                    index = end;
                    copied_until = end;
                    continue;
                }
            }
        }
        index += 1;
    }

    if copied_until == 0 {
        value
    } else {
        normalized.push_str(&value[copied_until..]);
        CowStr::from(normalized)
    }
}

fn goldmark_heading_task_prefix(markdown: &str, range: &Range<usize>) -> Option<(usize, bool)> {
    let raw_heading = markdown.get(range.clone())?;
    let source = heading_source(raw_heading);
    let bytes = source.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'[' || bytes[2] != b']' {
        return None;
    }
    let checked = match bytes[1] {
        b'x' | b'X' => true,
        b' ' => false,
        _ => return None,
    };
    let source_offset = source.as_ptr() as usize - raw_heading.as_ptr() as usize;
    Some((range.start + source_offset, checked))
}

fn add_heading_ids<'a>(
    markdown: &str,
    mut events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    if !events
        .iter()
        .any(|(event, _)| matches!(event, Event::Start(Tag::Heading { id: None, .. })))
    {
        return events;
    }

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
    let lines = raw_heading.lines().collect::<Vec<_>>();
    let first_line = heading_line_content(lines.first().copied().unwrap_or(""));
    if let Some(content) = atx_heading_source(first_line) {
        return content;
    }

    if lines.len() > 1
        && is_setext_underline(heading_line_content(lines.last().copied().unwrap_or("")))
    {
        return heading_line_content(lines[lines.len() - 2]);
    }

    first_line
}

fn atx_heading_source(line: &str) -> Option<&str> {
    let line = line.trim_start_matches(|character: char| character.is_ascii_whitespace());
    let heading_marks = line.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&heading_marks) {
        return None;
    }

    let rest = &line[heading_marks..];
    if !rest.is_empty() && !rest.starts_with(|character: char| character.is_ascii_whitespace()) {
        return None;
    }

    let content = rest.trim_matches(|character: char| character.is_ascii_whitespace());
    let trailing_marks = content
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'#')
        .count();
    if trailing_marks > 0 {
        let before_marks = &content[..content.len() - trailing_marks];
        if before_marks.ends_with(|character: char| character.is_ascii_whitespace()) {
            return Some(
                before_marks.trim_end_matches(|character: char| character.is_ascii_whitespace()),
            );
        }
    }
    Some(content)
}

fn heading_line_content(mut line: &str) -> &str {
    loop {
        let leading = line.len() - line.trim_start_matches(' ').len();
        if leading > 3 {
            return line;
        }
        let remainder = &line[leading..];
        let Some(after_quote) = remainder.strip_prefix('>') else {
            return line;
        };
        line = after_quote.strip_prefix([' ', '\t']).unwrap_or(after_quote);
    }
}

fn is_setext_underline(line: &str) -> bool {
    let line = line.trim_matches([' ', '\t']);
    let Some(marker) = line.as_bytes().first().copied() else {
        return false;
    };
    matches!(marker, b'=' | b'-') && line.bytes().all(|byte| byte == marker)
}

fn mark_markdown_attribute_events<'a>(
    events: Vec<Event<'a>>,
    url_marker: &str,
    title_marker: &str,
) -> Vec<Event<'a>> {
    if !events
        .iter()
        .any(|event| matches!(event, Event::Start(Tag::Link { .. } | Tag::Image { .. })))
    {
        return events;
    }

    events
        .into_iter()
        .map(|event| match event {
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => Event::Start(Tag::Link {
                link_type,
                dest_url: CowStr::from(format!("{}{url_marker}", dest_url.as_ref())),
                title: mark_attribute_title(title, title_marker),
                id,
            }),
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => Event::Start(Tag::Image {
                link_type,
                dest_url: CowStr::from(format!("{}{url_marker}", dest_url.as_ref())),
                title: mark_attribute_title(title, title_marker),
                id,
            }),
            event => event,
        })
        .collect()
}

fn mark_attribute_title<'a>(title: CowStr<'a>, marker: &str) -> CowStr<'a> {
    if title.is_empty() {
        title
    } else {
        CowStr::from(format!("{}{marker}", title.as_ref()))
    }
}

fn normalize_markdown_attribute_values(
    html: String,
    url_marker: &str,
    title_marker: &str,
) -> String {
    if !html.contains(url_marker) && !html.contains(title_marker) {
        return html;
    }

    let html = normalize_marked_attribute(html, url_marker, &["href=\"", "src=\""], |value| {
        normalize_goldmark_url_attribute(value)
    });
    normalize_marked_attribute(html, title_marker, &["title=\""], |value| {
        normalize_goldmark_title_attribute(value)
    })
}

fn normalize_marked_attribute(
    mut html: String,
    marker: &str,
    attributes: &[&str],
    normalize: impl Fn(&str) -> String,
) -> String {
    while let Some(marker_start) = html.find(marker) {
        let attribute_start = attributes
            .iter()
            .filter_map(|attribute| html[..marker_start].rfind(attribute))
            .max();
        let Some(attribute_start) = attribute_start else {
            html.replace_range(marker_start..marker_start + marker.len(), "");
            continue;
        };
        let value_start = attribute_start
            + attributes
                .iter()
                .find(|attribute| html[attribute_start..].starts_with(**attribute))
                .expect("attribute start must match an attribute")
                .len();
        if html[value_start..marker_start].contains('>') {
            html.replace_range(marker_start..marker_start + marker.len(), "");
            continue;
        }
        let normalized = normalize(&html[value_start..marker_start]);
        html.replace_range(value_start..marker_start + marker.len(), &normalized);
    }
    html
}

fn normalize_goldmark_url_attribute(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut normalized = String::with_capacity(value.len());
    let mut copied_until = 0;
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index..].starts_with(b"&#x27;") || bytes[index..].starts_with(b"&#39;") {
            normalized.push_str(&value[copied_until..index]);
            normalized.push('\'');
            index += if bytes[index..].starts_with(b"&#x27;") {
                6
            } else {
                5
            };
            copied_until = index;
        } else if bytes[index] == b'^' {
            normalized.push_str(&value[copied_until..index]);
            normalized.push_str("%5E");
            index += 1;
            copied_until = index;
        } else if bytes[index] == b'%' {
            normalized.push_str(&value[copied_until..index]);
            if index + 2 < bytes.len()
                && bytes[index + 1].is_ascii_hexdigit()
                && value.is_char_boundary(index + 3)
            {
                normalized.push_str(&value[index..index + 3]);
                index += 3;
            } else {
                normalized.push_str("%25");
                index += 1;
            }
            copied_until = index;
        } else {
            index += 1;
        }
    }

    normalized.push_str(&value[copied_until..]);
    normalized
}

fn normalize_goldmark_title_attribute(value: &str) -> String {
    value.replace("&#39;", "'").replace("&#x27;", "'")
}

fn normalize_markdown_images(mut html: String, marker: &str, image_break_marker: &str) -> String {
    if !html.contains(marker) {
        return html;
    }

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
        let normalized = html[content_start..end]
            .replace(image_break_marker, "\n")
            .replace(" />", ">")
            .replace("&#39;", "'");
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
                mark_table_renderer_event(&mut marked, event, marker, "table-start");
            }
            Event::End(TagEnd::Table) => {
                mark_table_renderer_event(&mut marked, event, marker, "table-end");
                marked.push(Event::Html(format!("{marker}end-->").into()));
            }
            Event::Start(Tag::TableHead) => {
                mark_table_renderer_event(&mut marked, event, marker, "head-start");
            }
            Event::End(TagEnd::TableHead) => {
                mark_table_renderer_event(&mut marked, event, marker, "head-end");
            }
            Event::Start(Tag::TableRow) => {
                mark_table_renderer_event(&mut marked, event, marker, "row-start");
            }
            Event::End(TagEnd::TableRow) => {
                mark_table_renderer_event(&mut marked, event, marker, "row-end");
            }
            Event::Start(Tag::TableCell) => {
                mark_table_renderer_event(&mut marked, event, marker, "cell-start");
            }
            Event::End(TagEnd::TableCell) => {
                mark_table_renderer_event(&mut marked, event, marker, "cell-end");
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
            Event::Html(html) => {
                marked.push(Event::Html(
                    mark_raw_thematic_breaks(html.as_ref(), marker).into(),
                ));
            }
            Event::InlineHtml(html) => {
                marked.push(Event::InlineHtml(
                    mark_raw_thematic_breaks(html.as_ref(), marker).into(),
                ));
            }
            _ => marked.push(event),
        }
    }
    marked
}

fn mark_table_renderer_event<'a>(
    marked: &mut Vec<Event<'a>>,
    event: Event<'a>,
    marker: &str,
    kind: &str,
) {
    marked.push(Event::Html(format!("{marker}table-{kind}-start-->").into()));
    marked.push(event);
    marked.push(Event::Html(format!("{marker}table-{kind}-end-->").into()));
}

fn normalize_markdown_task_markers(mut html: String, marker: &str) -> String {
    if !html.contains(marker) {
        return html;
    }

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
    if !html.contains(marker) {
        return html;
    }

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

fn mark_raw_thematic_breaks(html: &str, marker: &str) -> String {
    html.replace(
        "<hr />",
        &format!("<hr data-go-blog-raw-rule=\"{marker}\">"),
    )
}

fn normalize_markdown_rules(html: String, marker: &str) -> String {
    let raw_rule_marker = format!("<hr data-go-blog-raw-rule=\"{marker}\">");
    let html = if html.contains("<hr />") {
        html.replace("<hr />", "<hr>")
    } else {
        html
    };
    if html.contains(&raw_rule_marker) {
        html.replace(&raw_rule_marker, "<hr />")
    } else {
        html
    }
}

// Goldmark accepts table shapes that pulldown-cmark rejects or reads differently.
fn goldmark_table_parser_source(markdown: &str) -> (String, SourceOffsets) {
    if !markdown
        .bytes()
        .any(|byte| matches!(byte, b'|' | b':' | b'[' | b'\r' | b'\t'))
    {
        return (markdown.to_owned(), SourceOffsets::Identity);
    }

    let lines = markdown
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start..*offset, line))
        })
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return (markdown.to_owned(), SourceOffsets::Identity);
    }

    let task_source_insertions = goldmark_task_source_insertions(&lines);
    let mut extra_header_cells = HashMap::new();
    let mut leading_header_pipes = HashMap::new();
    let mut trailing_header_pipes = HashMap::new();
    let mut trailing_delimiter_pipes = HashSet::new();
    let mut nested_list_tabs = HashMap::new();
    let mut literal_list_pipes = HashMap::new();
    let mut escaped_short_delimiters = HashMap::new();
    let mut escaped_empty_crlf_list_markers = HashMap::new();
    let mut tight_list_table_blanks = HashSet::new();
    let mut table_delimiter_lines = HashSet::new();
    let mut table_delimiter_list_indentation = HashMap::new();
    let mut in_fence = false;
    let mut raw_html_block_end: Option<String> = None;
    for index in 0..lines.len() {
        let (_, line_with_ending) = &lines[index];
        let line = line_with_ending.trim_end_matches(['\r', '\n']);
        let (content_start, in_list_item) = goldmark_container_content_start(line);
        let content_line = &line[content_start..];
        let (_, line) = goldmark_blockquote_content(line);
        if let Some(end_marker) = &raw_html_block_end {
            let ended = if end_marker.is_empty() {
                line.trim().is_empty()
            } else {
                line.to_ascii_lowercase().contains(end_marker)
            };
            if ended {
                raw_html_block_end = None;
            }
            continue;
        }

        let trimmed = content_line.trim_start_matches(' ');
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || content_line.len() - trimmed.len() > 3 {
            continue;
        }
        if let Some(marker) = goldmark_empty_crlf_list_marker(line_with_ending) {
            escaped_empty_crlf_list_markers.insert(index, marker);
        }
        if let Some(tab) = goldmark_nested_list_tab_to_remove(line) {
            nested_list_tabs.insert(index, tab);
        }
        if line.trim().is_empty() && goldmark_blank_precedes_list_table(&lines, index) {
            tight_list_table_blanks.insert(index);
            continue;
        }
        // Preserve a leading pipe in list text unless the row starts a table.
        if in_list_item && content_line.starts_with('|') {
            literal_list_pipes.insert(index, content_start);
        }
        if index + 1 == lines.len() {
            continue;
        }
        if let Some(end_marker) = goldmark_raw_html_block_terminator(content_line) {
            if end_marker.is_empty() || !content_line.to_ascii_lowercase().contains(&end_marker) {
                raw_html_block_end = Some(end_marker);
            }
            continue;
        }

        let next_line = lines[index + 1].1.trim_end_matches(['\r', '\n']);
        let (_, next_line) = goldmark_blockquote_content(next_line);
        if next_line.len() - next_line.trim_start_matches(' ').len() > 3 {
            continue;
        }
        let next_content_start = goldmark_container_content_start(next_line).0;
        let delimiter_line = &next_line[next_content_start..];
        let next_starts_list_item = goldmark_list_item_content_start(next_line).is_some();
        let header_has_pipe = !unescaped_table_pipes(content_line).is_empty();
        let delimiter_has_pipe = !unescaped_table_pipes(delimiter_line).is_empty();
        let delimiter_source = lines[index + 1].1;
        let has_bare_cr = delimiter_source
            .match_indices('\r')
            .any(|(position, _)| delimiter_source.as_bytes().get(position + 1) != Some(&b'\n'));
        let is_goldmark_table = header_has_pipe || delimiter_has_pipe || has_bare_cr;
        if let Some(columns) = goldmark_table_delimiter_columns(delimiter_line)
            .filter(|_| !next_starts_list_item && is_goldmark_table)
        {
            table_delimiter_lines.insert(index + 1);
            if in_list_item {
                let (_, current_container_line) = goldmark_blockquote_content(line);
                let desired_indent = goldmark_container_content_start(current_container_line).0;
                let (quote_prefix, next_container_line) = goldmark_blockquote_content(next_line);
                let existing_indent =
                    next_container_line.len() - next_container_line.trim_start_matches(' ').len();
                if desired_indent > existing_indent {
                    table_delimiter_list_indentation.insert(
                        index + 1,
                        (
                            quote_prefix + existing_indent,
                            desired_indent - existing_indent,
                        ),
                    );
                }
            }
            let header_columns = goldmark_table_cell_count(content_line);
            if !content_line.trim().is_empty()
                && !header_has_pipe
                && (delimiter_has_pipe || has_bare_cr)
            {
                trailing_header_pipes.insert(index, content_start + content_line.len());
            }
            if !delimiter_has_pipe && (header_has_pipe || has_bare_cr) {
                trailing_delimiter_pipes.insert(index + 1);
            }
            let leading_list_pipe = in_list_item && content_line.starts_with('|');
            if columns > header_columns {
                extra_header_cells.insert(index, columns - header_columns);
            }
            if leading_list_pipe && columns >= header_columns {
                leading_header_pipes.insert(index, content_start);
                literal_list_pipes.remove(&index);
            }
        } else if let Some(colon) = goldmark_short_list_delimiter_colon(next_line) {
            escaped_short_delimiters.insert(index + 1, colon);
        }
    }

    let mut parser_markdown = String::with_capacity(markdown.len());
    let mut source_offsets = vec![0];
    for (index, (range, line_with_ending)) in lines.iter().enumerate() {
        if tight_list_table_blanks.contains(&index) {
            *source_offsets
                .last_mut()
                .expect("source offsets always have a boundary") = range.end;
            continue;
        }
        if table_delimiter_lines.contains(&index) {
            push_goldmark_table_delimiter_line(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.clone(),
                line_with_ending,
                trailing_delimiter_pipes.contains(&index),
                table_delimiter_list_indentation.get(&index).copied(),
            );
        } else if let Some(&marker) = escaped_empty_crlf_list_markers.get(&index) {
            let marker = range.start + marker;
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.start..marker,
            );
            push_mapped_replacement(
                &mut parser_markdown,
                &mut source_offsets,
                "\\",
                marker..marker,
            );
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                marker..range.end,
            );
        } else if let Some(&extra_cells) = extra_header_cells.get(&index) {
            let content_end = line_with_ending
                .trim_end_matches(['\r', '\n'])
                .trim_end_matches(' ')
                .len();
            let insertion = range.start + content_end;
            let header = &markdown[range.start..insertion];
            let padding = if header.ends_with('|') {
                " |".repeat(extra_cells)
            } else {
                format!(" | |{}", " |".repeat(extra_cells.saturating_sub(1)))
            };
            // Drop the leading outer pipe so pulldown-cmark reads this list table header.
            let source_start = if let Some(&pipe) = leading_header_pipes.get(&index) {
                let pipe = range.start + pipe;
                push_mapped_source(
                    &mut parser_markdown,
                    &mut source_offsets,
                    markdown,
                    range.start..pipe,
                );
                let mut after_pipe = pipe + 1;
                while markdown
                    .as_bytes()
                    .get(after_pipe)
                    .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
                {
                    after_pipe += 1;
                }
                after_pipe.min(insertion)
            } else {
                range.start
            };
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                source_start..insertion,
            );
            push_mapped_replacement(
                &mut parser_markdown,
                &mut source_offsets,
                &padding,
                insertion..insertion,
            );
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                insertion..range.end,
            );
        } else if let Some(&pipe) = leading_header_pipes.get(&index) {
            let pipe = range.start + pipe;
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.start..pipe,
            );
            let mut after_pipe = pipe + 1;
            while markdown
                .as_bytes()
                .get(after_pipe)
                .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
            {
                after_pipe += 1;
            }
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                after_pipe..range.end,
            );
        } else if let Some(&pipe) = literal_list_pipes.get(&index) {
            let pipe = range.start + pipe;
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.start..pipe,
            );
            push_mapped_replacement(
                &mut parser_markdown,
                &mut source_offsets,
                "&#124;",
                pipe..pipe + 1,
            );
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                pipe + 1..range.end,
            );
        } else if let Some(&colon) = escaped_short_delimiters.get(&index) {
            let colon = range.start + colon;
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.start..colon,
            );
            push_mapped_replacement(
                &mut parser_markdown,
                &mut source_offsets,
                "&#58;",
                colon..colon + 1,
            );
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                colon + 1..range.end,
            );
        } else if let Some(&tab) = nested_list_tabs.get(&index) {
            let tab = range.start + tab;
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.start..tab,
            );
            *source_offsets
                .last_mut()
                .expect("source offsets always have a boundary") = tab + 1;
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                tab + 1..range.end,
            );
        } else if let Some(&pipe) = trailing_header_pipes.get(&index) {
            let pipe = range.start + pipe;
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.start..pipe,
            );
            push_mapped_replacement(&mut parser_markdown, &mut source_offsets, "|", pipe..pipe);
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                pipe..range.end,
            );
        } else {
            push_mapped_source(
                &mut parser_markdown,
                &mut source_offsets,
                markdown,
                range.clone(),
            );
        }
    }

    let mut mapped_insertions = task_source_insertions
        .into_iter()
        .filter_map(|(source_position, insertion)| {
            let output_position = source_offsets
                .iter()
                .position(|&mapped| mapped == source_position)?;
            Some((output_position, source_position, insertion))
        })
        .collect::<Vec<_>>();
    mapped_insertions.sort_by_key(|(output_position, _, _)| std::cmp::Reverse(*output_position));
    for (output_position, source_position, insertion) in mapped_insertions {
        parser_markdown.insert_str(output_position, &insertion);
        source_offsets.splice(
            output_position + 1..output_position + 1,
            std::iter::repeat_n(source_position, insertion.len()),
        );
    }

    (parser_markdown, SourceOffsets::Mapped(source_offsets))
}

fn push_goldmark_table_delimiter_line(
    output: &mut String,
    source_offsets: &mut Vec<usize>,
    source: &str,
    range: Range<usize>,
    line: &str,
    append_pipe: bool,
    list_indentation: Option<(usize, usize)>,
) {
    let line_ending_length = if line.ends_with("\r\n") {
        2
    } else if line.ends_with('\n') {
        1
    } else {
        0
    };
    let insertion = append_pipe.then_some(range.end - line_ending_length);
    let list_insertion = list_indentation.map(|(offset, spaces)| (range.start + offset, spaces));
    let mut segment_start = range.start;
    let mut inserted = false;
    let mut list_inserted = false;
    for (offset, character) in line.char_indices() {
        let position = range.start + offset;
        if let Some((insert_at, spaces)) = list_insertion {
            if !list_inserted && insert_at == position {
                push_mapped_source(output, source_offsets, source, segment_start..position);
                push_mapped_replacement(
                    output,
                    source_offsets,
                    &" ".repeat(spaces),
                    position..position,
                );
                segment_start = position;
                list_inserted = true;
            }
        }
        if insertion == Some(position) {
            push_mapped_source(output, source_offsets, source, segment_start..position);
            push_mapped_replacement(output, source_offsets, "|", position..position);
            segment_start = position;
            inserted = true;
        }
        if character == '\r' && source.as_bytes().get(position + 1) != Some(&b'\n') {
            push_mapped_source(output, source_offsets, source, segment_start..position);
            *source_offsets
                .last_mut()
                .expect("source offsets always have a boundary") = position + 1;
            segment_start = position + 1;
        }
    }
    if let Some((insert_at, spaces)) = list_insertion {
        if !list_inserted && insert_at == range.end {
            push_mapped_source(output, source_offsets, source, segment_start..range.end);
            push_mapped_replacement(
                output,
                source_offsets,
                &" ".repeat(spaces),
                range.end..range.end,
            );
            segment_start = range.end;
        }
    }
    if insertion == Some(range.end) && !inserted {
        push_mapped_source(output, source_offsets, source, segment_start..range.end);
        push_mapped_replacement(output, source_offsets, "|", range.end..range.end);
    } else {
        push_mapped_source(output, source_offsets, source, segment_start..range.end);
    }
}

fn goldmark_blank_precedes_list_table(lines: &[(Range<usize>, &str)], blank_index: usize) -> bool {
    let Some((_, previous_line)) = blank_index
        .checked_sub(1)
        .and_then(|index| lines.get(index))
    else {
        return false;
    };
    let previous_line = previous_line.trim_end_matches(['\r', '\n']);
    let Some(item_content_start) = goldmark_list_item_content_start(previous_line) else {
        return false;
    };
    let Some((_, header_line)) = lines.get(blank_index + 1) else {
        return false;
    };
    let header_line = header_line.trim_end_matches(['\r', '\n']);
    let header_indent = header_line.len() - header_line.trim_start_matches(' ').len();
    if header_indent < item_content_start || header_indent > 3 {
        return false;
    }
    let header = &header_line[header_indent..];
    if goldmark_list_item_content_start(header_line).is_some() {
        return false;
    }
    let Some((_, delimiter_line)) = lines.get(blank_index + 2) else {
        return false;
    };
    let delimiter_line = delimiter_line
        .trim_end_matches(['\r', '\n'])
        .trim_start_matches(' ');
    goldmark_table_delimiter_columns(delimiter_line)
        .is_some_and(|columns| columns == goldmark_table_cell_count(header))
}

fn goldmark_task_source_insertions(lines: &[(Range<usize>, &str)]) -> Vec<(usize, String)> {
    let mut insertions = Vec::new();
    let mut in_fence = false;
    let mut raw_html_block_end: Option<String> = None;
    for (index, (range, line_with_ending)) in lines.iter().enumerate() {
        let line = line_with_ending.trim_end_matches(['\r', '\n']);
        let (content_start, in_list_item) = goldmark_container_content_start(line);
        let content_line = &line[content_start..];
        if let Some(end_marker) = &raw_html_block_end {
            let ended = if end_marker.is_empty() {
                line.trim().is_empty()
            } else {
                line.to_ascii_lowercase().contains(end_marker)
            };
            if ended {
                raw_html_block_end = None;
            }
            continue;
        }

        let trimmed = content_line.trim_start_matches(' ');
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(end_marker) = goldmark_raw_html_block_terminator(content_line) {
            if end_marker.is_empty() || !content_line.to_ascii_lowercase().contains(&end_marker) {
                raw_html_block_end = Some(end_marker);
            }
            continue;
        }

        if !in_list_item {
            continue;
        }
        let content = content_line;
        let bytes = content.as_bytes();
        if bytes.len() < 3
            || bytes[0] != b'['
            || !matches!(bytes[1], b' ' | b'x' | b'X')
            || bytes[2] != b']'
        {
            continue;
        }

        let task_content_start = content_start + 3;
        if !line[task_content_start..]
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_whitespace())
        {
            insertions.push((range.start + task_content_start, " ".to_owned()));
        }

        if line[task_content_start..]
            .trim_matches(|character: char| character.is_ascii_whitespace())
            .is_empty()
        {
            let Some((next_range, next_line_with_ending)) = lines.get(index + 1) else {
                continue;
            };
            let next_line = next_line_with_ending.trim_end_matches(['\r', '\n']);
            if !next_line.is_empty()
                && !next_line.starts_with(|character: char| character.is_ascii_whitespace())
                && goldmark_list_item_content_start(next_line).is_none()
                && !goldmark_task_continuation_is_block(next_line)
            {
                insertions.push((next_range.start, " ".repeat(content_start)));
            }
        }
    }
    insertions
}

fn goldmark_empty_crlf_list_marker(line: &str) -> Option<usize> {
    let content = line.strip_suffix("\r\n")?;
    let content_start = goldmark_container_content_start(content).0;
    let remaining = &content[content_start..];
    let bytes = remaining.as_bytes();
    if bytes.len() == 1 && matches!(bytes[0], b'-' | b'+' | b'*') {
        return Some(content_start);
    }
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    (digits > 0 && digits <= 9 && bytes.len() == digits + 1 && matches!(bytes[digits], b'.' | b')'))
        .then_some(content_start + digits)
}

fn goldmark_nested_list_tab_to_remove(line: &str) -> Option<usize> {
    let outer_content_start = goldmark_list_item_content_start(line)?;
    let nested_line = &line[outer_content_start..];
    let nested_content_start = goldmark_list_item_content_start(nested_line)?;
    let indentation = nested_line.len() - nested_line.trim_start_matches(' ').len();
    let nested_content = &nested_line[indentation..];
    let marker_end = if nested_content
        .as_bytes()
        .first()
        .is_some_and(|byte| matches!(byte, b'-' | b'+' | b'*'))
    {
        1
    } else {
        nested_content
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
            + 1
    };
    let whitespace = &nested_line[indentation + marker_end..nested_content_start];
    let tab = whitespace.find('\t')?;
    (tab > 0 && whitespace[..tab].bytes().all(|byte| byte == b' '))
        .then_some(outer_content_start + indentation + marker_end + tab)
}

fn goldmark_list_item_content_start(line: &str) -> Option<usize> {
    let indentation = line.len() - line.trim_start_matches(' ').len();
    if indentation > 3 {
        return None;
    }
    let content = &line[indentation..];
    let bytes = content.as_bytes();
    let marker_end = if bytes
        .first()
        .is_some_and(|byte| matches!(byte, b'-' | b'+' | b'*'))
        && bytes.get(1).is_some_and(u8::is_ascii_whitespace)
    {
        1
    } else {
        let digits = bytes
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if digits == 0
            || digits > 9
            || !bytes
                .get(digits)
                .is_some_and(|byte| matches!(byte, b'.' | b')'))
            || !bytes.get(digits + 1).is_some_and(u8::is_ascii_whitespace)
        {
            return None;
        }
        digits + 1
    };
    let whitespace = content[marker_end..]
        .bytes()
        .take_while(u8::is_ascii_whitespace)
        .count();
    Some(indentation + marker_end + whitespace)
}

fn goldmark_container_content_start(line: &str) -> (usize, bool) {
    let mut position = 0;
    let mut last_container_was_list = false;

    loop {
        let remaining = &line[position..];
        let indentation = remaining.len() - remaining.trim_start_matches(' ').len();
        if indentation > 0 {
            if indentation > 3 {
                break;
            }
            position += indentation;
            continue;
        }

        let remaining = &line[position..];
        let bytes = remaining.as_bytes();
        if bytes.first() == Some(&b'>')
            && bytes.get(1).is_none_or(|byte| byte.is_ascii_whitespace())
        {
            position += 1;
            if line
                .as_bytes()
                .get(position)
                .is_some_and(u8::is_ascii_whitespace)
            {
                position += 1;
            }
            last_container_was_list = false;
            continue;
        }
        if let Some(content_start) = goldmark_list_item_content_start(remaining) {
            position += content_start;
            last_container_was_list = true;
            continue;
        }
        break;
    }

    (position, last_container_was_list)
}

fn goldmark_blockquote_content(line: &str) -> (usize, &str) {
    let mut offset = 0;
    let mut found_quote = false;

    loop {
        let remaining = &line[offset..];
        let indentation = remaining.len() - remaining.trim_start_matches(' ').len();
        if indentation > 3 {
            break;
        }
        let marker = offset + indentation;
        let Some(b'>') = line.as_bytes().get(marker).copied() else {
            break;
        };
        if line
            .as_bytes()
            .get(marker + 1)
            .is_some_and(|byte| !byte.is_ascii_whitespace())
        {
            break;
        }
        found_quote = true;
        offset = marker + 1;
        if line
            .as_bytes()
            .get(offset)
            .is_some_and(u8::is_ascii_whitespace)
        {
            offset += 1;
        }
    }

    if found_quote {
        (offset, &line[offset..])
    } else {
        (0, line)
    }
}

fn goldmark_task_continuation_is_block(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if trimmed.starts_with('>')
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || goldmark_raw_html_block_terminator(line).is_some()
    {
        return true;
    }
    let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if (1..=6).contains(&hashes)
        && trimmed
            .as_bytes()
            .get(hashes)
            .is_some_and(u8::is_ascii_whitespace)
    {
        return true;
    }
    let marks = trimmed
        .bytes()
        .take_while(|byte| matches!(byte, b'-' | b'_' | b'*'))
        .count();
    marks >= 3 && trimmed[marks..].trim().is_empty()
}

fn goldmark_raw_html_block_terminator(line: &str) -> Option<String> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("<!--") {
        return Some("-->".to_owned());
    }
    if lower.starts_with("<?") {
        return Some("?>".to_owned());
    }
    if lower.starts_with("<![cdata[") {
        return Some("]]>".to_owned());
    }
    if lower.starts_with("<!") {
        return Some(">".to_owned());
    }

    if !lower.starts_with('<') {
        return None;
    }
    let closing_tag = lower.starts_with("</");
    let tag_start = if closing_tag { 2 } else { 1 };
    let tag_end = lower[tag_start..]
        .bytes()
        .take_while(u8::is_ascii_alphanumeric)
        .count()
        + tag_start;
    if tag_end == tag_start {
        return None;
    }
    let tag = &lower[tag_start..tag_end];
    if !closing_tag && matches!(tag, "script" | "pre" | "style" | "textarea") {
        return Some(format!("</{tag}>"));
    }
    const BLOCK_TAGS: &[&str] = &[
        "address",
        "article",
        "aside",
        "base",
        "basefont",
        "blockquote",
        "body",
        "caption",
        "center",
        "col",
        "colgroup",
        "dd",
        "details",
        "dialog",
        "dir",
        "div",
        "dl",
        "dt",
        "fieldset",
        "figcaption",
        "figure",
        "footer",
        "form",
        "frame",
        "frameset",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "head",
        "header",
        "hr",
        "html",
        "iframe",
        "legend",
        "li",
        "link",
        "main",
        "menu",
        "menuitem",
        "nav",
        "noframes",
        "ol",
        "optgroup",
        "option",
        "p",
        "param",
        "search",
        "section",
        "summary",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "title",
        "tr",
        "track",
        "ul",
    ];
    BLOCK_TAGS.contains(&tag).then(String::new)
}

fn goldmark_table_cell_count(line: &str) -> usize {
    let line = line.trim();
    let pipes = unescaped_table_pipes(line);
    if pipes.is_empty() {
        return 1;
    }
    let leading_pipe = pipes.first() == Some(&0);
    let trailing_pipe = pipes.last() == Some(&(line.len() - 1));
    pipes.len() + 1 - usize::from(leading_pipe) - usize::from(trailing_pipe)
}

fn goldmark_table_delimiter_columns(line: &str) -> Option<usize> {
    let line = line.trim();
    let cells = split_goldmark_table_cells(line);
    if cells.is_empty()
        || !cells
            .iter()
            .all(|cell| valid_goldmark_table_delimiter(cell))
    {
        return None;
    }
    Some(cells.len())
}

fn split_goldmark_table_cells(line: &str) -> Vec<&str> {
    let line = line.trim();
    let pipes = unescaped_table_pipes(line);
    let starts_with_pipe = pipes.first() == Some(&0);
    let ends_with_pipe = !line.is_empty() && pipes.last() == Some(&(line.len() - 1));
    let start = usize::from(starts_with_pipe);
    let end = line.len() - usize::from(ends_with_pipe);
    if start > end {
        return Vec::new();
    }
    let pipes = pipes
        .into_iter()
        .filter(|pipe| *pipe >= start && *pipe < end)
        .collect::<Vec<_>>();
    let mut cells = Vec::with_capacity(pipes.len() + 1);
    let mut cell_start = start;
    for pipe in pipes {
        cells.push(line[cell_start..pipe].trim());
        cell_start = pipe + 1;
    }
    cells.push(line[cell_start..end].trim());
    cells
}

fn unescaped_table_pipes(line: &str) -> Vec<usize> {
    let bytes = line.as_bytes();
    let mut pipes = Vec::new();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'|' {
            continue;
        }
        let mut slashes = 0;
        let mut previous = index;
        while previous > 0 && bytes[previous - 1] == b'\\' {
            slashes += 1;
            previous -= 1;
        }
        if slashes % 2 == 0 {
            pipes.push(index);
        }
    }
    pipes
}

fn valid_goldmark_table_delimiter(cell: &str) -> bool {
    let cell = cell.trim();
    let core = cell.strip_prefix(':').unwrap_or(cell);
    let core = core.strip_suffix(':').unwrap_or(core);
    !core.is_empty()
        && core.bytes().all(|byte| byte == b'-')
        && cell.bytes().all(|byte| matches!(byte, b'-' | b':'))
}

fn goldmark_short_list_delimiter_colon(line: &str) -> Option<usize> {
    let leading = line.len() - line.trim_start().len();
    let line = line.trim_start();
    let marker_end = if line.starts_with("- ") || line.starts_with("+ ") || line.starts_with("* ") {
        2
    } else {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        (digits > 0
            && line.as_bytes().get(digits) == Some(&b'.')
            && line.as_bytes().get(digits + 1) == Some(&b' '))
        .then_some(digits + 2)?
    };
    let cells = split_goldmark_table_cells(line);
    if cells.len() < 2
        || !cells
            .iter()
            .all(|cell| !cell.is_empty() && cell.bytes().all(|byte| matches!(byte, b'-' | b':')))
        || cells
            .iter()
            .any(|cell| cell.bytes().filter(|byte| *byte == b'-').count() >= 2)
    {
        return None;
    }
    line[marker_end..]
        .find(':')
        .map(|offset| leading + marker_end + offset)
}

fn push_mapped_source(
    output: &mut String,
    source_offsets: &mut Vec<usize>,
    source: &str,
    range: Range<usize>,
) {
    output.push_str(&source[range.clone()]);
    source_offsets.extend(range.start + 1..=range.end);
}

fn push_mapped_replacement(
    output: &mut String,
    source_offsets: &mut Vec<usize>,
    replacement: &str,
    source_range: Range<usize>,
) {
    output.push_str(replacement);
    for index in 1..=replacement.len() {
        source_offsets.push(if index == replacement.len() {
            source_range.end
        } else {
            source_range.start
        });
    }
}

fn map_source_range(range: Range<usize>, source_offsets: &SourceOffsets) -> Range<usize> {
    source_offsets.get(range.start)..source_offsets.get(range.end)
}

fn normalize_markdown_tables(mut html: String, marker: &str) -> String {
    if !html.contains(marker) {
        return html;
    }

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
        let mut formatted = goldmark_table_format(&html[table_start..end], marker);
        // Goldmark starts block tables on a new line inside list items.
        let inside_list_item = html[..start].rfind("<li>").is_some_and(|list_item_start| {
            html[..start]
                .rfind("</li>")
                .is_none_or(|list_item_end| list_item_start > list_item_end)
        });
        if inside_list_item && !html[..start].ends_with('\n') {
            formatted.insert(0, '\n');
        }
        html.replace_range(start..end + end_marker.len(), &formatted);
        offset = start + formatted.len();
        if html[offset..].starts_with('\n') {
            html.remove(offset);
        }
    }
    html
}

// Format generated table tags only. Raw HTML inside cells keeps its exact bytes.
fn goldmark_table_format(table: &str, marker: &str) -> String {
    let mut formatted = String::new();
    let mut rest = table;
    let mut body_pending = false;
    let mut body_open = false;

    loop {
        let Some((start, kind)) = find_table_event_marker(rest, marker) else {
            formatted.push_str(rest);
            break;
        };
        formatted.push_str(&rest[..start]);
        let start_marker = format!("{marker}table-{kind}-start-->");
        let content_start = start + start_marker.len();
        let end_marker = format!("{marker}table-{kind}-end-->");
        let Some(relative_end) = rest[content_start..].find(&end_marker) else {
            formatted.push_str(&rest[start..]);
            break;
        };
        let content_end = content_start + relative_end;
        let content = &rest[content_start..content_end];

        match kind {
            "table-start" => {
                body_pending = false;
                body_open = false;
                formatted.push_str("<table>\n");
            }
            "head-start" => formatted.push_str("<thead>\n<tr>\n"),
            "head-end" => {
                formatted.push_str("</tr>\n</thead>\n");
                body_pending = true;
            }
            "row-start" => {
                if body_pending {
                    formatted.push_str("<tbody>\n");
                    body_pending = false;
                    body_open = true;
                }
                formatted.push_str("<tr>\n");
            }
            "row-end" => formatted.push_str("</tr>\n"),
            "cell-start" => {
                formatted
                    .push_str(&content.replace(" style=\"text-align: ", " style=\"text-align:"));
            }
            "cell-end" => {
                formatted.push_str(
                    &content
                        .replace("</th>", "</th>\n")
                        .replace("</td>", "</td>\n"),
                );
            }
            "table-end" => {
                if body_open {
                    formatted.push_str("</tbody>\n");
                }
                formatted.push_str("</table>\n");
            }
            _ => formatted.push_str(content),
        }
        rest = &rest[content_end + end_marker.len()..];
    }

    formatted
}

fn find_table_event_marker(text: &str, marker: &str) -> Option<(usize, &'static str)> {
    [
        "table-start",
        "head-start",
        "head-end",
        "row-start",
        "row-end",
        "cell-start",
        "cell-end",
        "table-end",
    ]
    .into_iter()
    .filter_map(|kind| {
        text.find(&format!("{marker}table-{kind}-start-->"))
            .map(|start| (start, kind))
    })
    .min_by_key(|(start, _)| *start)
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

fn linkify<'a>(
    events: Vec<(Event<'a>, Range<usize>)>,
    markdown: &str,
    bare_cr_marker: char,
    linkify_index: &LinkifySourceIndex,
) -> Vec<(Event<'a>, Range<usize>)> {
    let has_bare_cr_marker = events
        .iter()
        .any(|(event, _)| matches!(event, Event::Text(text) if text.contains(bare_cr_marker)));
    let events = if has_bare_cr_marker {
        events
            .into_iter()
            .map(|(event, range)| match event {
                Event::Text(text) if text.contains(bare_cr_marker) => (
                    Event::Text(CowStr::from(text.replace(bare_cr_marker, "\r"))),
                    range,
                ),
                event => (event, range),
            })
            .collect()
    } else {
        events
    };
    if !has_linkify_candidates(markdown) && !events_have_linkify_candidates(&events) {
        return merge_adjacent_text_events(events);
    }
    let events = goldmark_linkify_emphasis_boundaries(events, markdown, linkify_index);
    let events = goldmark_linkify_markdown_syntax(events, markdown, linkify_index);
    let events = merge_adjacent_text_events(events);
    let mut linked = Vec::with_capacity(events.len());
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;
    let mut code_block_depth = 0usize;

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
            Event::Start(Tag::CodeBlock(_)) => {
                code_block_depth += 1;
                linked.push((event, range));
            }
            Event::End(TagEnd::CodeBlock) => {
                code_block_depth = code_block_depth.saturating_sub(1);
                linked.push((event, range));
            }
            Event::Text(text) if link_depth == 0 && image_depth == 0 && code_block_depth == 0 => {
                let pieces = linkify_text(text.as_ref(), &range, markdown, linkify_index);
                linked.extend(pieces.into_iter().map(|event| (event, range.clone())));
            }
            _ => linked.push((event, range)),
        }
    }

    linked
}

// Goldmark linkifies URLs before Markdown parses underscores inside their paths.
fn goldmark_linkify_emphasis_boundaries<'a>(
    events: Vec<(Event<'a>, Range<usize>)>,
    markdown: &str,
    linkify_index: &LinkifySourceIndex,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut normalized = Vec::with_capacity(events.len());
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;
    let mut index = 0;

    while index < events.len() {
        if link_depth == 0 && image_depth == 0 {
            if let Some((emphasis_end, source_start, source_end, destination, link_type)) =
                goldmark_emphasis_link(&events, index, markdown, linkify_index)
            {
                let prefix_range = source_start - 1..source_start;
                normalized.push((Event::Text(CowStr::from("_")), prefix_range));
                let link_range = source_start..source_end;
                normalized.push((
                    Event::Start(Tag::Link {
                        link_type,
                        dest_url: CowStr::from(destination),
                        title: CowStr::from(""),
                        id: CowStr::from(""),
                    }),
                    link_range.clone(),
                ));
                let mut label = Vec::new();
                push_link_label(
                    &mut label,
                    markdown.get(link_range.clone()).unwrap_or_default(),
                );
                normalized.extend(label.into_iter().map(|event| (event, link_range.clone())));
                index = emphasis_end + 1;
                let mut suffix_event = None;
                while index < events.len() {
                    let (event, range) = &events[index];
                    if matches!(event, Event::End(TagEnd::Paragraph)) || range.start >= source_end {
                        break;
                    }
                    if range.end <= source_end {
                        index += 1;
                        continue;
                    }
                    if let Event::Text(text) = event {
                        let suffix_start = source_end - range.start;
                        let source_prefix = markdown.get(range.start..source_end);
                        if let Some(source_prefix) = source_prefix {
                            if text.get(..suffix_start) == Some(source_prefix) {
                                if let Some(suffix) = text.get(suffix_start..) {
                                    if !suffix.is_empty() {
                                        suffix_event = Some((
                                            Event::Text(CowStr::from(suffix.to_owned())),
                                            source_end..range.end,
                                        ));
                                    }
                                    index += 1;
                                    break;
                                }
                            }
                        }
                    }
                    index += 1;
                }
                normalized.push((Event::End(TagEnd::Link), link_range));
                if let Some(suffix_event) = suffix_event {
                    normalized.push(suffix_event);
                }
                continue;
            }
        }

        let (event, range) = events[index].clone();
        match event {
            Event::Start(Tag::Link { .. }) => link_depth += 1,
            Event::End(TagEnd::Link) => link_depth = link_depth.saturating_sub(1),
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            _ => {}
        }
        normalized.push((event, range));
        index += 1;
    }

    normalized
}

fn goldmark_linkify_markdown_syntax<'a>(
    mut events: Vec<(Event<'a>, Range<usize>)>,
    markdown: &str,
    linkify_index: &LinkifySourceIndex,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut linked = Vec::with_capacity(events.len());
    let mut link_depth = 0usize;
    let mut image_depth = 0usize;
    let mut code_block_depth = 0usize;
    let mut index = 0;

    while index < events.len() {
        let (event, range) = events[index].clone();
        if link_depth == 0 && image_depth == 0 && code_block_depth == 0 {
            if let (Event::Text(text), Some(source_text)) = (&event, markdown.get(range.clone())) {
                if source_text == text.as_ref() {
                    let mut search_from = 0;
                    let mut transformed = false;
                    while let Some((start, _, _, _)) =
                        find_link(source_text, search_from, &range, markdown, linkify_index)
                    {
                        let source_start = range.start + start;
                        let Some((source_end, destination, link_type)) =
                            linkify_link_at_source_start(markdown, source_start, linkify_index)
                        else {
                            search_from = start + 1;
                            continue;
                        };
                        if source_end > range.end {
                            if let Some((next_index, suffix)) = goldmark_linkify_source_span_end(
                                &events, index, source_end, markdown,
                            ) {
                                goldmark_linkify_remove_crossed_emphasis(
                                    &mut linked,
                                    &events,
                                    index,
                                    next_index,
                                    source_start,
                                    source_end,
                                    markdown,
                                );
                                if start > 0 {
                                    linked.push((
                                        Event::Text(CowStr::from(source_text[..start].to_owned())),
                                        range.start..source_start,
                                    ));
                                }
                                let link_range = source_start..source_end;
                                linked.push((
                                    Event::Start(Tag::Link {
                                        link_type,
                                        dest_url: CowStr::from(destination),
                                        title: CowStr::from(""),
                                        id: CowStr::from(""),
                                    }),
                                    link_range.clone(),
                                ));
                                let mut label = Vec::new();
                                push_link_label(
                                    &mut label,
                                    markdown.get(link_range.clone()).unwrap_or_default(),
                                );
                                linked.extend(
                                    label.into_iter().map(|event| (event, link_range.clone())),
                                );
                                linked.push((Event::End(TagEnd::Link), link_range));
                                if !suffix.is_empty() {
                                    let mut remainder = suffix;
                                    remainder.extend_from_slice(&events[next_index..]);
                                    events = remainder;
                                    link_depth = 0;
                                    image_depth = 0;
                                    code_block_depth = 0;
                                    index = 0;
                                } else {
                                    index = next_index;
                                }
                                transformed = true;
                                break;
                            }
                        }
                        search_from = if source_end <= range.end {
                            source_end - range.start
                        } else {
                            start + 1
                        };
                    }
                    if transformed {
                        continue;
                    }
                }
            }
        }

        match &event {
            Event::Start(Tag::Link { .. }) => link_depth += 1,
            Event::End(TagEnd::Link) => link_depth = link_depth.saturating_sub(1),
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth = image_depth.saturating_sub(1),
            Event::Start(Tag::CodeBlock(_)) => code_block_depth += 1,
            Event::End(TagEnd::CodeBlock) => code_block_depth = code_block_depth.saturating_sub(1),
            _ => {}
        }
        linked.push((event, range));
        index += 1;
    }

    linked
}

type SourceEvent<'a> = (Event<'a>, Range<usize>);

fn goldmark_linkify_source_span_end<'a>(
    events: &[SourceEvent<'a>],
    start_index: usize,
    source_end: usize,
    markdown: &str,
) -> Option<(usize, Vec<SourceEvent<'a>>)> {
    let mut index = start_index;
    let link_start = events.get(start_index)?.1.start;
    let mut covered_until = events.get(start_index)?.1.end;
    while index < events.len() {
        let (event, range) = &events[index];
        if matches!(event, Event::End(TagEnd::Paragraph)) {
            return (covered_until >= source_end).then_some((index, Vec::new()));
        }
        if index > start_index && range.start >= source_end {
            return (covered_until >= source_end).then_some((index, Vec::new()));
        }
        if covered_until >= source_end
            && matches!(
                event,
                Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item)
            )
        {
            return Some((index, Vec::new()));
        }
        if range.end > source_end {
            if range.start >= link_start
                && source_end > range.start
                && matches!(event, Event::Code(_))
            {
                let suffix = markdown
                    .get(source_end..range.end)
                    .map(|suffix| goldmark_reparse_inline_suffix(suffix, source_end))
                    .unwrap_or_default();
                return Some((index + 1, suffix));
            }
            if range.start >= link_start
                && matches!(
                    event,
                    Event::Start(Tag::Emphasis | Tag::Strong | Tag::Strikethrough)
                )
            {
                index += 1;
                continue;
            }
            if range.start >= link_start
                && source_end >= range.start
                && matches!(event, Event::Start(Tag::Link { .. } | Tag::Image { .. }))
            {
                if let Some((container_end, container_range)) =
                    goldmark_linkify_container_end(events, index)
                {
                    let suffix_end = range.end.max(container_range.end);
                    if source_end <= suffix_end {
                        let suffix = markdown
                            .get(source_end..suffix_end)
                            .filter(|suffix| !suffix.is_empty());
                        let suffix_event = suffix.map(|suffix| {
                            (
                                Event::Text(CowStr::from(suffix.to_owned())),
                                source_end..suffix_end,
                            )
                        });
                        return Some((container_end + 1, suffix_event.into_iter().collect()));
                    }
                }
            }
            if matches!(
                event,
                Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough)
            ) && range.start < link_start
                && source_end <= range.end
                && covered_until >= source_end
            {
                let next_index = if source_end == range.end {
                    index + 1
                } else {
                    index
                };
                return Some((next_index, Vec::new()));
            }
            if matches!(
                event,
                Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough)
            ) && range.start >= link_start
                && covered_until >= source_end
            {
                let suffix = markdown
                    .get(source_end..range.end)
                    .filter(|suffix| !suffix.is_empty());
                let suffix_event = suffix.map(|suffix| {
                    (
                        Event::Text(CowStr::from(suffix.to_owned())),
                        source_end..range.end,
                    )
                });
                return Some((index + 1, suffix_event.into_iter().collect()));
            }
            if let Event::Text(text) = event {
                if markdown.get(range.clone()) == Some(text.as_ref()) {
                    let suffix_offset = source_end.checked_sub(range.start)?;
                    if suffix_offset <= text.len() && text.is_char_boundary(suffix_offset) {
                        let suffix = text.get(suffix_offset..)?;
                        let suffix_event = (!suffix.is_empty()).then(|| {
                            (
                                Event::Text(CowStr::from(suffix.to_owned())),
                                source_end..range.end,
                            )
                        });
                        return Some((index + 1, suffix_event.into_iter().collect()));
                    }
                }
            }
            return None;
        }
        covered_until = covered_until.max(range.end);
        index += 1;
    }
    (covered_until >= source_end).then_some((index, Vec::new()))
}

fn goldmark_linkify_remove_crossed_emphasis(
    linked: &mut [SourceEvent<'_>],
    events: &[SourceEvent<'_>],
    link_index: usize,
    next_index: usize,
    source_start: usize,
    source_end: usize,
    markdown: &str,
) {
    let mut active = Vec::new();
    for (event, range) in &events[..link_index] {
        match event {
            Event::Start(Tag::Emphasis) => active.push((TagEnd::Emphasis, range.clone())),
            Event::Start(Tag::Strong) => active.push((TagEnd::Strong, range.clone())),
            Event::Start(Tag::Strikethrough) => active.push((TagEnd::Strikethrough, range.clone())),
            Event::End(end @ (TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough)) => {
                if let Some(position) = active.iter().rposition(|(start, _)| start == end) {
                    active.remove(position);
                }
            }
            _ => {}
        }
    }

    for (end, opener_range) in active {
        let closer_is_linkified = events[link_index..next_index].iter().any(|(event, range)| {
            matches!(event, Event::End(candidate) if *candidate == end)
                && range.end > source_start
                && range.end <= source_end
        });
        if !closer_is_linkified {
            continue;
        }
        if let Some((event, range)) = linked.iter_mut().find(|(event, range)| {
            range == &opener_range
                && matches!(
                    (end, event),
                    (TagEnd::Emphasis, Event::Start(Tag::Emphasis))
                        | (TagEnd::Strong, Event::Start(Tag::Strong))
                        | (TagEnd::Strikethrough, Event::Start(Tag::Strikethrough))
                )
        }) {
            let marker_len = if end == TagEnd::Strong { 2 } else { 1 };
            let marker_range = range.start..range.start + marker_len;
            if let Some(delimiter) = markdown.get(marker_range.clone()) {
                *event = Event::Text(CowStr::from(delimiter.to_owned()));
                *range = marker_range;
            }
        }
    }
}

// Goldmark linkifies before inline parsing, so reparse text left after a split code span.
fn goldmark_reparse_inline_suffix(suffix: &str, source_start: usize) -> Vec<SourceEvent<'static>> {
    let wrapped = format!("x{suffix}");
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let mut reparsed = Vec::new();

    for (event, range) in Parser::new_ext(&wrapped, options).into_offset_iter() {
        if matches!(
            event,
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph)
        ) {
            continue;
        }
        if range.end <= 1 {
            continue;
        }
        let event = match event {
            Event::Text(text) if range.start == 0 => {
                let text = text.strip_prefix('x').unwrap_or(text.as_ref());
                if text.is_empty() {
                    continue;
                }
                Event::Text(CowStr::from(text.to_owned()))
            }
            event => event.into_static(),
        };
        reparsed.push((
            event,
            source_start + range.start.saturating_sub(1)
                ..source_start + range.end.saturating_sub(1),
        ));
    }

    reparsed
}

fn goldmark_linkify_container_end(
    events: &[SourceEvent<'_>],
    start_index: usize,
) -> Option<(usize, Range<usize>)> {
    let (start_event, _) = events.get(start_index)?;
    let is_image = matches!(start_event, Event::Start(Tag::Image { .. }));
    if !is_image && !matches!(start_event, Event::Start(Tag::Link { .. })) {
        return None;
    }

    let mut depth = 0usize;
    for (index, (event, range)) in events.iter().enumerate().skip(start_index) {
        match (is_image, event) {
            (true, Event::Start(Tag::Image { .. })) | (false, Event::Start(Tag::Link { .. })) => {
                depth += 1
            }
            (true, Event::End(TagEnd::Image)) | (false, Event::End(TagEnd::Link)) => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some((index, range.clone()));
                }
            }
            _ => {}
        }
    }
    None
}

fn goldmark_emphasis_link(
    events: &[(Event<'_>, Range<usize>)],
    start: usize,
    markdown: &str,
    linkify_index: &LinkifySourceIndex,
) -> Option<(usize, usize, usize, String, LinkType)> {
    let (Event::Start(Tag::Emphasis), emphasis_range) = events.get(start)? else {
        return None;
    };
    let (Event::Text(_), text_range) = events.get(start + 1)? else {
        return None;
    };
    let source_start = text_range.start;
    if source_start == 0
        || emphasis_range.start.checked_add(1) != Some(source_start)
        || markdown.as_bytes().get(source_start - 1) != Some(&b'_')
    {
        return None;
    }

    let (emphasis_end, closing_range) =
        events[start + 2..]
            .iter()
            .enumerate()
            .find_map(|(offset, (event, range))| {
                matches!(event, Event::End(TagEnd::Emphasis)).then_some((start + 2 + offset, range))
            })?;
    if closing_range.end <= source_start
        || markdown.as_bytes().get(closing_range.end - 1) != Some(&b'_')
    {
        return None;
    }

    let (source_end, destination, link_type) =
        linkify_link_at_source_start(markdown, source_start, linkify_index)?;
    (source_end > closing_range.end).then_some((
        emphasis_end,
        source_start,
        source_end,
        destination,
        link_type,
    ))
}

fn merge_adjacent_text_events<'a>(
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<(Event<'a>, Range<usize>)> {
    let mut merged: Vec<(Event<'a>, Range<usize>)> = Vec::with_capacity(events.len());
    for (event, range) in events {
        if let Event::Text(text) = event {
            if let Some((Event::Text(previous), previous_range)) = merged.last_mut() {
                if previous_range.end == range.start
                    && ((previous_range.end - previous_range.start == previous.len()
                        && range.end - range.start == text.len())
                        || has_linkify_url_prefix(previous.as_ref()))
                {
                    *previous = CowStr::from(format!("{}{}", previous.as_ref(), text.as_ref()));
                    previous_range.end = range.end;
                    continue;
                }
            }
            merged.push((Event::Text(text), range));
        } else {
            merged.push((event, range));
        }
    }
    merged
}

fn linkify_text<'a>(
    text: &str,
    source_range: &Range<usize>,
    markdown: &str,
    linkify_index: &LinkifySourceIndex,
) -> Vec<Event<'a>> {
    let source_text = markdown.get(source_range.clone());
    if !has_linkify_candidates(text) && !source_text.is_some_and(has_linkify_candidates) {
        return vec![Event::Text(CowStr::from(text.to_owned()))];
    }

    let mut events = Vec::new();
    let mut cursor = 0;

    if let Some(source_text) = source_text {
        if source_text.len() != text.len() {
            if let Some((start, end, destination, link_type)) =
                find_link(source_text, 0, source_range, markdown, linkify_index)
            {
                let source_prefix = &source_text[..start];
                let source_suffix = &source_text[end..];
                let rendered_prefix = if text.starts_with(source_prefix) {
                    Some(source_prefix.to_owned())
                } else {
                    goldmark_decoded_markdown_text(source_prefix)
                        .filter(|prefix| text.starts_with(prefix))
                };
                let rendered_suffix = if text.ends_with(source_suffix) {
                    Some(source_suffix.to_owned())
                } else {
                    goldmark_decoded_markdown_text(source_suffix)
                        .filter(|suffix| text.ends_with(suffix))
                };
                if let (Some(rendered_prefix), Some(rendered_suffix)) =
                    (rendered_prefix, rendered_suffix)
                {
                    let text_start = rendered_prefix.len();
                    let text_end = text.len() - rendered_suffix.len();
                    if text_start > 0 {
                        events.push(Event::Text(CowStr::from(text[..text_start].to_owned())));
                    }
                    events.push(Event::Start(Tag::Link {
                        link_type,
                        dest_url: CowStr::from(destination),
                        title: CowStr::from(""),
                        id: CowStr::from(""),
                    }));
                    push_link_label(&mut events, &source_text[start..end]);
                    events.push(Event::End(TagEnd::Link));
                    // Pulldown can omit whitespace before an unmatched delimiter.
                    let retained_prefix = &text[..text_end];
                    let trailing_whitespace_start =
                        retained_prefix.trim_end_matches(char::is_whitespace).len();
                    if trailing_whitespace_start < text_end {
                        events.push(Event::Text(CowStr::from(
                            retained_prefix[trailing_whitespace_start..].to_owned(),
                        )));
                    }
                    if text_end < text.len() {
                        let suffix_range = source_range.start + end..source_range.end;
                        events.extend(linkify_text(
                            &text[text_end..],
                            &suffix_range,
                            markdown,
                            linkify_index,
                        ));
                    }
                    return events;
                }
            }
        }
    }

    while let Some((start, end, destination, link_type)) =
        find_link(text, cursor, source_range, markdown, linkify_index)
    {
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
        push_link_label(&mut events, display);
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

fn goldmark_decoded_markdown_text(source: &str) -> Option<String> {
    let mut decoded = String::new();
    for event in Parser::new_ext(source, Options::empty()) {
        match event {
            Event::Text(text) => decoded.push_str(&text),
            Event::SoftBreak => decoded.push('\n'),
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph) => {}
            _ => return None,
        }
    }
    Some(decoded)
}

fn push_link_label<'a>(events: &mut Vec<Event<'a>>, label: &str) {
    let mut start = 0;
    for (index, _) in label.match_indices('"') {
        if start < index {
            events.push(Event::Text(CowStr::from(label[start..index].to_owned())));
        }
        events.push(Event::Html("&quot;".into()));
        start = index + 1;
    }
    if start < label.len() {
        events.push(Event::Text(CowStr::from(label[start..].to_owned())));
    }
}

fn has_linkify_url_prefix(text: &str) -> bool {
    ["https://", "http://", "ftp://", "www."]
        .iter()
        .any(|prefix| text.contains(prefix))
}

fn has_linkify_candidates(text: &str) -> bool {
    has_linkify_url_prefix(text) || text.contains('@')
}

fn has_linkify_url_prefix_at(bytes: &[u8], index: usize) -> bool {
    bytes[index..].starts_with(b"https://")
        || bytes[index..].starts_with(b"http://")
        || bytes[index..].starts_with(b"ftp://")
        || bytes[index..].starts_with(b"www.")
}

fn events_have_linkify_candidates(events: &[(Event<'_>, Range<usize>)]) -> bool {
    let prefixes = [b"https://".as_slice(), b"http://", b"ftp://", b"www."];
    let mut suffix = [0; 7];
    let mut suffix_len = 0;

    for (event, _) in events {
        let Event::Text(text) = event else {
            suffix_len = 0;
            continue;
        };
        if has_linkify_candidates(text) {
            return true;
        }
        let bytes = text.as_bytes();
        for prefix in prefixes {
            for split in 1..prefix.len().min(suffix_len + 1) {
                if suffix[suffix_len - split..suffix_len] == prefix[..split]
                    && bytes.starts_with(&prefix[split..])
                {
                    return true;
                }
            }
        }
        if bytes.len() >= suffix.len() {
            suffix.copy_from_slice(&bytes[bytes.len() - 7..]);
            suffix_len = suffix.len();
        } else {
            let excess = suffix_len
                .saturating_add(bytes.len())
                .saturating_sub(suffix.len());
            suffix.copy_within(excess..suffix_len, 0);
            suffix_len -= excess;
            suffix[suffix_len..suffix_len + bytes.len()].copy_from_slice(bytes);
            suffix_len += bytes.len();
        }
    }
    false
}

struct LinkifySourceIndex {
    unmatched_brackets: Vec<bool>,
}

impl LinkifySourceIndex {
    fn empty() -> Self {
        Self {
            unmatched_brackets: Vec::new(),
        }
    }

    fn new(markdown: &str) -> Self {
        let bytes = markdown.as_bytes();
        if !bytes.contains(&b'[') {
            return Self::empty();
        }

        let mut unmatched_brackets = vec![false; markdown.len() + 1];
        let mut paragraph_start = 0;
        loop {
            let paragraph_end = markdown[paragraph_start..]
                .find("\n\n")
                .map_or(markdown.len(), |offset| paragraph_start + offset);
            Self::index_paragraph(
                &markdown[paragraph_start..paragraph_end],
                paragraph_start,
                &mut unmatched_brackets,
            );
            if paragraph_end == markdown.len() {
                break;
            }
            unmatched_brackets[paragraph_end + 1] = unmatched_brackets[paragraph_end];
            paragraph_start = paragraph_end + 2;
            unmatched_brackets[paragraph_start] = false;
        }

        for (source_end, state) in unmatched_brackets
            .iter_mut()
            .enumerate()
            .take(markdown.len())
        {
            if !markdown.is_char_boundary(source_end) {
                *state = false;
            }
        }

        Self { unmatched_brackets }
    }

    fn has_unmatched_bracket(&self, source_end: usize) -> bool {
        self.unmatched_brackets
            .get(source_end)
            .copied()
            .unwrap_or(false)
    }

    fn index_paragraph(source_text: &str, source_start: usize, states: &mut [bool]) {
        let source = source_text.as_bytes();
        let mut runs = Vec::<(usize, usize, bool)>::new();
        let mut offset = 0;
        let mut backslash_run = 0usize;
        while offset < source.len() {
            if source[offset] == b'`' {
                let start = offset;
                while offset < source.len() && source[offset] == b'`' {
                    offset += 1;
                }
                runs.push((start, offset, !backslash_run.is_multiple_of(2)));
                backslash_run = 0;
            } else {
                if source[offset] == b'\\' {
                    backslash_run = backslash_run.saturating_add(1);
                } else {
                    backslash_run = 0;
                }
                offset += 1;
            }
        }

        let mut next_run_by_length = HashMap::<usize, usize>::new();
        let mut matching_ends = HashMap::<usize, usize>::new();
        for &(start, end, escaped) in runs.iter().rev() {
            let length = end - start;
            if escaped {
                if length > 1 {
                    if let Some(&matching_end) = next_run_by_length.get(&(length - 1)) {
                        matching_ends.insert(start + 1, matching_end);
                    }
                }
                continue;
            }
            if let Some(&matching_end) = next_run_by_length.get(&length) {
                matching_ends.insert(start, matching_end);
            }
            next_run_by_length.insert(length, end);
        }

        let mut depth = 0usize;
        let mut offset = 0;
        let mut backslash_run = 0usize;
        while offset < source.len() {
            let absolute = source_start + offset;
            let byte = source[offset];
            let state = depth > 0;

            if byte == b'`' && backslash_run.is_multiple_of(2) {
                let mut run_end = offset + 1;
                while run_end < source.len() && source[run_end] == b'`' {
                    run_end += 1;
                }
                let span_end = matching_ends.get(&offset).copied().unwrap_or(run_end);
                states[absolute..=source_start + span_end].fill(state);
                offset = span_end;
                backslash_run = 0;
                continue;
            }

            let has_url_prefix = source[offset..].starts_with(b"https://")
                || source[offset..].starts_with(b"http://")
                || source[offset..].starts_with(b"ftp://")
                || source[offset..].starts_with(b"www.");
            let is_linkify_boundary = offset == 0
                || matches!(
                    source[offset - 1],
                    b'\n' | b' ' | b'`' | b'*' | b'_' | b'~' | b'(' | b'>'
                );
            if has_url_prefix && is_linkify_boundary {
                if let Some((end, _)) = url_end(source_text, offset) {
                    states[absolute..=source_start + end].fill(state);
                    offset = end;
                    backslash_run = 0;
                    continue;
                }
            }

            states[absolute] = state;
            let escaped = !backslash_run.is_multiple_of(2);
            if !escaped {
                match byte {
                    b'[' => depth += 1,
                    b']' => depth = depth.saturating_sub(1),
                    _ => {}
                }
            }
            states[absolute + 1] = depth > 0;
            if byte == b'\\' {
                backslash_run = backslash_run.saturating_add(1);
            } else {
                backslash_run = 0;
            }
            offset += 1;
        }
        states[source_start + source.len()] = depth > 0;
    }
}

fn linkify_link_at_source_start(
    markdown: &str,
    source_start: usize,
    linkify_index: &LinkifySourceIndex,
) -> Option<(usize, String, LinkType)> {
    let source_range = source_start..markdown.len();
    let bytes = markdown.as_bytes();
    let url = has_linkify_url_prefix_at(bytes, source_start)
        .then(|| url_end(markdown, source_start))
        .flatten();
    let email = if url.is_none() {
        email_end(markdown, source_start)
    } else {
        None
    };
    if url.is_none() && email.is_none()
        || linkify_source_boundary_is_blocked(markdown, &source_range, 0, linkify_index)
    {
        return None;
    }
    if let Some((end, is_www)) = url {
        let display = &markdown[source_start..end];
        let destination = if is_www {
            format!("http://{display}")
        } else {
            display.to_owned()
        };
        return Some((end, destination, LinkType::Autolink));
    }
    email.map(|end| (end, markdown[source_start..end].to_owned(), LinkType::Email))
}

fn find_link(
    text: &str,
    from: usize,
    source_range: &Range<usize>,
    markdown: &str,
    linkify_index: &LinkifySourceIndex,
) -> Option<(usize, usize, String, LinkType)> {
    let bytes = text.as_bytes();
    let mut email_local_runs = EmailLocalRunCache::default();
    let mut cached_email_domain = None;

    let mut index = from;
    while index < bytes.len() {
        if !text.is_char_boundary(index) {
            index += 1;
            continue;
        }
        let at_linkify_trigger = index == 0
            || matches!(
                bytes[index - 1],
                b'\n' | b' ' | b'`' | b'*' | b'_' | b'~' | b'('
            );
        if at_linkify_trigger {
            let url = has_linkify_url_prefix_at(bytes, index)
                .then(|| url_end(text, index))
                .flatten();
            let local_end = email_local_runs.end(bytes, index);
            let email = email_end_with_local_end(text, index, local_end, &mut cached_email_domain);
            if (url.is_some() || email.is_some())
                && !linkify_source_boundary_is_blocked(markdown, source_range, index, linkify_index)
            {
                if let Some((end, is_www)) = url {
                    let display = &text[index..end];
                    let destination = if is_www {
                        format!("http://{display}")
                    } else {
                        display.to_owned()
                    };
                    if source_matches_link(markdown, source_range, index, display) {
                        return Some((index, end, destination, LinkType::Autolink));
                    }
                }
                if let Some(end) = email {
                    if source_matches_link(markdown, source_range, index, &text[index..end]) {
                        return Some((index, end, text[index..end].to_owned(), LinkType::Email));
                    }
                }
            }
        }
        index += 1;
    }
    None
}

fn linkify_source_boundary_is_blocked(
    markdown: &str,
    source_range: &Range<usize>,
    text_start: usize,
    linkify_index: &LinkifySourceIndex,
) -> bool {
    let Some(source_start) = source_range.start.checked_add(text_start) else {
        return false;
    };
    let Some(prefix) = markdown.get(..source_start) else {
        return false;
    };

    // Do not start links after bracketed text, but allow task-list checkboxes.
    if prefix.ends_with(']') && !goldmark_task_checkbox_boundary(prefix) {
        return true;
    }
    if prefix.ends_with("&amp;") || linkify_index.has_unmatched_bracket(source_start) {
        return true;
    }

    if !prefix.ends_with('~') {
        return false;
    }
    prefix[..prefix.len() - 1]
        .bytes()
        .rev()
        .take_while(|byte| *byte == b'\\')
        .count()
        % 2
        != 0
}

fn goldmark_task_checkbox_boundary(prefix: &str) -> bool {
    let line_start = prefix.rfind('\n').map_or(0, |index| index + 1);
    let line = &prefix[line_start..];
    let Some(open) = line.rfind('[') else {
        return false;
    };
    if !matches!(&line[open..], "[ ]" | "[x]" | "[X]") {
        return false;
    }

    let marker_prefix = line[..open].trim_end();
    if let Some(list_marker) = marker_prefix.chars().last() {
        if matches!(list_marker, '-' | '+' | '*')
            && marker_prefix[..marker_prefix.len() - list_marker.len_utf8()]
                .trim()
                .is_empty()
        {
            return true;
        }
    }
    marker_prefix.strip_suffix('.').is_some_and(|number| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

#[cfg(test)]
fn has_unmatched_linkify_bracket_slow(markdown: &str, source_end: usize) -> bool {
    let Some(prefix) = markdown.get(..source_end) else {
        return false;
    };
    let paragraph_start = prefix.rfind("\n\n").map_or(0, |index| index + 2);
    let paragraph_end = markdown[paragraph_start..]
        .find("\n\n")
        .map_or(markdown.len(), |index| paragraph_start + index);
    let source = &markdown[paragraph_start..paragraph_end];
    let source_limit = source_end.saturating_sub(paragraph_start).min(source.len());
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut offset = 0;

    while offset < source_limit {
        if bytes[offset] == b'`'
            && source[..offset]
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\\')
                .count()
                % 2
                == 0
        {
            let start = offset;
            while offset < bytes.len() && bytes[offset] == b'`' {
                offset += 1;
            }
            let delimiter_length = offset - start;
            let mut search = offset;
            let mut code_end = None;
            while search < bytes.len() {
                let Some(relative) = bytes[search..].iter().position(|byte| *byte == b'`') else {
                    break;
                };
                let run_start = search + relative;
                let mut run_end = run_start;
                while run_end < bytes.len() && bytes[run_end] == b'`' {
                    run_end += 1;
                }
                let escaped = source[..run_start]
                    .bytes()
                    .rev()
                    .take_while(|byte| *byte == b'\\')
                    .count()
                    % 2
                    != 0;
                if !escaped && run_end - run_start == delimiter_length {
                    code_end = Some(run_end);
                    break;
                }
                search = run_end;
            }
            if let Some(code_end) = code_end {
                if code_end > source_limit {
                    break;
                }
                offset = code_end;
            }
            continue;
        }

        let has_url_prefix = bytes[offset..].starts_with(b"https://")
            || bytes[offset..].starts_with(b"http://")
            || bytes[offset..].starts_with(b"ftp://")
            || bytes[offset..].starts_with(b"www.");
        let is_linkify_boundary = offset == 0
            || matches!(
                bytes[offset - 1],
                b'\n' | b' ' | b'`' | b'*' | b'_' | b'~' | b'(' | b'>'
            );
        if has_url_prefix && is_linkify_boundary {
            if let Some((end, _)) = url_end(source, offset) {
                offset = end.min(source_limit);
                continue;
            }
        }

        if matches!(bytes[offset], b'[' | b']') {
            let escaped = source[..offset]
                .bytes()
                .rev()
                .take_while(|byte| *byte == b'\\')
                .count()
                % 2
                != 0;
            if !escaped {
                if bytes[offset] == b'[' {
                    depth += 1;
                } else {
                    depth = depth.saturating_sub(1);
                }
            }
        }
        offset += 1;
    }
    depth > 0
}

fn source_matches_link(
    markdown: &str,
    source_range: &Range<usize>,
    text_start: usize,
    display: &str,
) -> bool {
    source_range
        .start
        .checked_add(text_start)
        .and_then(|start| start.checked_add(display.len()).map(|end| start..end))
        .and_then(|range| markdown.get(range))
        == Some(display)
}

fn email_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if start >= bytes.len() || is_ascii_punctuation(bytes[start]) {
        return None;
    }

    let mut at = start;
    while at < bytes.len() && is_email_local_byte(bytes[at]) {
        at += 1;
    }
    if at == start || bytes.get(at) != Some(&b'@') {
        return None;
    }

    let domain_start = at + 1;
    let end = email_domain_end(bytes, domain_start)?;
    if !bytes[at..end.saturating_sub(1)].contains(&b'.')
        || bytes
            .get(end)
            .is_some_and(|byte| matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(trim_link_punctuation(bytes, start, end))
}

#[derive(Default)]
struct EmailLocalRunCache {
    last_run: Option<Range<usize>>,
}

impl EmailLocalRunCache {
    fn end(&mut self, bytes: &[u8], start: usize) -> usize {
        if let Some(run) = &self.last_run {
            if run.contains(&start) {
                return run.end;
            }
        }

        let mut end = start;
        while end < bytes.len() && is_email_local_byte(bytes[end]) {
            end += 1;
        }
        if end > start {
            self.last_run = Some(start..end);
        }
        end
    }
}

fn email_end_with_local_end(
    text: &str,
    start: usize,
    local_end: usize,
    cached_domain: &mut Option<(usize, Option<usize>)>,
) -> Option<usize> {
    let bytes = text.as_bytes();
    if start >= bytes.len() || is_ascii_punctuation(bytes[start]) {
        return None;
    }
    if local_end == start || bytes.get(local_end) != Some(&b'@') {
        return None;
    }

    let domain_end = match *cached_domain {
        Some((cached_at, domain_end)) if cached_at == local_end => domain_end,
        _ => {
            let domain_end = email_domain_end_for_at(bytes, local_end);
            *cached_domain = Some((local_end, domain_end));
            domain_end
        }
    }?;
    Some(trim_link_punctuation(bytes, start, domain_end))
}

fn email_domain_end_for_at(bytes: &[u8], at: usize) -> Option<usize> {
    let end = email_domain_end(bytes, at + 1)?;
    if !bytes[at..end.saturating_sub(1)].contains(&b'.')
        || bytes
            .get(end)
            .is_some_and(|byte| matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Some(end)
}

fn email_domain_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut label_start = start;
    let mut domain_end = None;

    loop {
        if !bytes
            .get(label_start)
            .is_some_and(u8::is_ascii_alphanumeric)
        {
            break;
        }
        let mut label_end = label_start;
        let mut last_alphanumeric = label_start + 1;
        while label_end < bytes.len()
            && label_end - label_start < 63
            && (bytes[label_end].is_ascii_alphanumeric() || bytes[label_end] == b'-')
        {
            label_end += 1;
            if bytes[label_end - 1].is_ascii_alphanumeric() {
                last_alphanumeric = label_end;
            }
        }
        domain_end = Some(last_alphanumeric);
        if bytes.get(last_alphanumeric) != Some(&b'.') {
            break;
        }
        label_start = last_alphanumeric + 1;
    }

    domain_end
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

fn is_ascii_punctuation(byte: u8) -> bool {
    matches!(byte, b'!'..=b'/' | b':'..=b'@' | b'['..=b'`' | b'{'..=b'~')
}

fn url_end(text: &str, start: usize) -> Option<(usize, bool)> {
    let bytes = text.as_bytes();
    let (host_start, is_www, has_port) = if bytes[start..].starts_with(b"https://") {
        (start + 8, false, true)
    } else if bytes[start..].starts_with(b"http://") || bytes[start..].starts_with(b"ftp://") {
        (start + 7, false, true)
    } else if bytes[start..].starts_with(b"www.") {
        (start + 4, true, false)
    } else {
        return None;
    };

    let mut host_run_end = host_start;
    while host_run_end < bytes.len()
        && host_run_end - host_start < 256
        && is_linkify_host_byte(bytes[host_run_end])
    {
        host_run_end += 1;
    }
    let dot = (host_start + 1..=host_run_end).rev().find(|&index| {
        bytes.get(index) == Some(&b'.')
            && bytes
                .get(index + 1)
                .is_some_and(|byte| byte.is_ascii_lowercase())
    })?;
    let mut end = dot + 1;
    while end < bytes.len() && bytes[end].is_ascii_lowercase() {
        end += 1;
    }

    if has_port && bytes.get(end) == Some(&b':') {
        let mut port_end = end + 1;
        while port_end < bytes.len() && bytes[port_end].is_ascii_digit() {
            port_end += 1;
        }
        if port_end > end + 1 {
            end = port_end;
        }
    }

    if bytes
        .get(end)
        .is_some_and(|byte| matches!(byte, b'/' | b'#' | b'?'))
    {
        end += 1;
        while end < bytes.len() && is_linkify_path_byte(bytes[end], is_www) {
            end += 1;
        }
    }

    if bytes.get(end.wrapping_sub(1)) == Some(&b'.') {
        end -= 1;
    } else if bytes.get(end.wrapping_sub(1)) == Some(&b')') {
        let mut balance = 0isize;
        for byte in &bytes[start..end] {
            match byte {
                b'(' => balance -= 1,
                b')' => balance += 1,
                _ => {}
            }
        }
        if balance > 0 {
            end -= balance as usize;
        }
    } else if bytes.get(end.wrapping_sub(1)) == Some(&b';') {
        let mut index = end - 1;
        while index > start && bytes[index - 1].is_ascii_alphanumeric() {
            index -= 1;
        }
        if index < end - 1 && bytes.get(index - 1) == Some(&b'&') {
            end = index - 1;
        }
    }

    end = trim_link_punctuation(bytes, start, end);
    (end > start).then_some((end, is_www))
}

fn is_linkify_host_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'@' | b':' | b'%' | b'.' | b'_' | b'+' | b'~' | b'#' | b'='
        )
}

fn is_linkify_path_byte(byte: u8, is_www: bool) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'@'
                | b':'
                | b'%'
                | b'_'
                | b'+'
                | b'.'
                | b'~'
                | b'#'
                | b'$'
                | b'!'
                | b'?'
                | b'&'
                | b'/'
                | b'='
                | b'('
                | b')'
                | b';'
                | b','
                | b'\''
                | b'"'
                | b'>'
                | b'^'
                | b'{'
                | b'}'
                | b'['
                | b']'
                | b'`'
        ) && !(is_www && byte == b'$')
}

fn trim_link_punctuation(bytes: &[u8], start: usize, mut end: usize) -> usize {
    while end > start
        && matches!(
            bytes[end - 1],
            b'?' | b'!' | b'.' | b',' | b':' | b'*' | b'_' | b'~'
        )
    {
        end -= 1;
    }
    end
}

type GoldmarkFootnoteLabel = (String, Vec<Vec<u8>>);

fn goldmark_footnote_label_key(
    label: &str,
    markdown: &str,
    source_range: &Range<usize>,
) -> GoldmarkFootnoteLabel {
    let mut whitespace_runs = Vec::new();
    if let Some(source_label) = goldmark_footnote_source_label(markdown, source_range) {
        let bytes = source_label.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index].is_ascii_whitespace() {
                let start = index;
                while index < bytes.len() && bytes[index].is_ascii_whitespace() {
                    index += 1;
                }
                if start > 0 && index < bytes.len() {
                    whitespace_runs.push(bytes[start..index].to_vec());
                }
            } else {
                index += 1;
            }
        }
    }
    (label.to_string(), whitespace_runs)
}

fn goldmark_footnote_source_label<'a>(
    markdown: &'a str,
    source_range: &Range<usize>,
) -> Option<&'a str> {
    let source = markdown.get(source_range.clone())?;
    let marker_start = source.find("[^")?;
    let label_start = marker_start + 2;
    let bytes = source.as_bytes();
    let mut index = label_start;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index = (index + 2).min(bytes.len()),
            b']' => return source.get(label_start..index),
            _ => index += 1,
        }
    }
    None
}

fn goldmark_footnotes<'a>(
    markdown: &'a str,
    events: Vec<(Event<'a>, Range<usize>)>,
) -> Vec<Event<'a>> {
    let mut definitions = Vec::<(usize, usize, GoldmarkFootnoteLabel)>::new();
    let mut open_definitions = Vec::new();
    for (index, (event, range)) in events.iter().enumerate() {
        match event {
            Event::Start(Tag::FootnoteDefinition(label)) => {
                open_definitions.push((index, goldmark_footnote_label_key(label, markdown, range)));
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
                Event::FootnoteReference(_) => {
                    goldmark_unresolved_footnote_reference(markdown, range)
                }
                _ => vec![event],
            })
            .collect();
    }
    definitions.sort_by_key(|(start, _, _)| *start);

    let mut definition_by_label = HashMap::<GoldmarkFootnoteLabel, usize>::new();
    let mut owners = vec![None; events.len()];
    for (definition_index, (start, end, label)) in definitions.iter().enumerate() {
        definition_by_label
            .entry(label.clone())
            .or_insert(definition_index);
        for owner in owners.iter_mut().take(*end).skip(*start + 1) {
            *owner = Some(definition_index);
        }
    }

    let mut reference_order = Vec::new();
    let first_definition_start = definitions[0].0;
    for index in 0..events.len() {
        if index == first_definition_start {
            for (start, end, _) in &definitions {
                reference_order.extend((*start + 1..*end).filter(|reference_index| {
                    matches!(events[*reference_index].0, Event::FootnoteReference(_))
                }));
            }
        }
        if owners[index].is_none() && matches!(events[index].0, Event::FootnoteReference(_)) {
            reference_order.push(index);
        }
    }

    let mut numbers = HashMap::<usize, usize>::new();
    let mut references = HashMap::<usize, Vec<String>>::new();
    let mut reference_html = HashMap::<usize, String>::new();
    for index in reference_order {
        let Event::FootnoteReference(label) = &events[index].0 else {
            continue;
        };
        let label = goldmark_footnote_label_key(label, markdown, &events[index].1);
        let Some(definition_index) = definition_by_label.get(&label).copied() else {
            continue;
        };
        let next_number = numbers.len() + 1;
        let number = *numbers.entry(definition_index).or_insert(next_number);
        let refs = references.entry(definition_index).or_default();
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

    let mut used_definitions = numbers.keys().copied().collect::<Vec<_>>();
    used_definitions.sort_by_key(|definition_index| numbers[definition_index]);

    let mut backlinks = HashMap::<usize, String>::new();
    for definition_index in &used_definitions {
        let (start, end, _) = &definitions[*definition_index];
        let html = references[definition_index]
            .iter()
            .map(|reference_id| {
                format!(
                    "&#160;<a href=\"#{reference_id}\" class=\"footnote-backref\" role=\"doc-backlink\">&#x21a9;&#xfe0e;</a>"
                )
            })
            .collect::<String>();
        let insertion_index = goldmark_footnote_backlink_index(&events, *start, *end);
        backlinks.insert(insertion_index, html);
    }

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
        let (event, range) = &events[index];
        if let Some(html) = reference_html.get(&index) {
            output.push(Event::Html(html.clone().into()));
        } else if matches!(event, Event::FootnoteReference(_)) {
            output.extend(goldmark_unresolved_footnote_reference(
                markdown,
                range.clone(),
            ));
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
    for definition_index in used_definitions {
        let (start, end, _) = &definitions[definition_index];
        let number = numbers[&definition_index];
        output.push(Event::Html(format!("<li id=\"fn:{number}\">\n").into()));
        for index in start + 1..*end {
            if backlinks.contains_key(&index) {
                output.push(Event::Html(backlinks[&index].clone().into()));
            }
            if owners[index].is_some_and(|owner| owner != definition_index) {
                continue;
            }
            if let Some(html) = reference_html.get(&index) {
                output.push(Event::Html(html.clone().into()));
            } else if matches!(events[index].0, Event::FootnoteReference(_)) {
                output.extend(goldmark_unresolved_footnote_reference(
                    markdown,
                    events[index].1.clone(),
                ));
            } else {
                output.push(events[index].0.clone());
            }
        }
        if let Some(html) = backlinks.get(end) {
            output.push(Event::Html(html.clone().into()));
        }
        output.push(Event::Html("</li>\n".into()));
    }
    output.push(Event::Html("</ol>\n</div>\n".into()));
    output
}

fn goldmark_unresolved_footnote_reference<'a>(
    markdown: &'a str,
    source_range: Range<usize>,
) -> Vec<Event<'a>> {
    let Some(source) = markdown.get(source_range) else {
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

fn goldmark_footnote_backlink_index(
    events: &[(Event<'_>, Range<usize>)],
    start: usize,
    end: usize,
) -> usize {
    let mut depth = 0;
    let mut direct_child_is_paragraph = false;
    let mut last_child_is_paragraph = false;
    let mut last_child_end = None;

    for (index, (event, _)) in events.iter().enumerate().take(end).skip(start + 1) {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    direct_child_is_paragraph = matches!(tag, Tag::Paragraph);
                }
                depth += 1;
            }
            Event::End(_) if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    last_child_end = Some(index);
                    last_child_is_paragraph = direct_child_is_paragraph;
                }
            }
            Event::Rule | Event::Html(_) | Event::InlineHtml(_) if depth == 0 => {
                last_child_end = Some(index);
                last_child_is_paragraph = false;
            }
            _ => {}
        }
    }

    if last_child_is_paragraph {
        last_child_end.unwrap_or(end)
    } else {
        end
    }
}

#[cfg(test)]
mod tests {
    use super::render_markdown;
    use super::{
        email_end, find_link, goldmark_linkify_text_url_ranges, has_linkify_url_prefix,
        has_linkify_url_prefix_at, has_unmatched_linkify_bracket_slow, linkify_range_contains,
        linkify_source_boundary_is_blocked, source_matches_link, url_end, LinkifySourceIndex,
    };
    use super::{CowStr, Event, LinkType};
    use crate::content::read_article;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn find_link_reference(
        text: &str,
        from: usize,
        source_range: &std::ops::Range<usize>,
        markdown: &str,
        linkify_index: &LinkifySourceIndex,
    ) -> Option<(usize, usize, String, LinkType)> {
        let bytes = text.as_bytes();
        let has_url_candidate = has_linkify_url_prefix(text);
        let has_email_candidate = bytes.contains(&b'@');
        if !has_url_candidate && !has_email_candidate {
            return None;
        }

        let mut index = from;
        while index < bytes.len() {
            if !text.is_char_boundary(index) {
                index += 1;
                continue;
            }
            let at_linkify_trigger = index == 0
                || matches!(
                    bytes[index - 1],
                    b'\n' | b' ' | b'`' | b'*' | b'_' | b'~' | b'('
                );
            if at_linkify_trigger {
                let url = (has_url_candidate && has_linkify_url_prefix_at(bytes, index))
                    .then(|| url_end(text, index))
                    .flatten();
                let email = has_email_candidate
                    .then(|| email_end(text, index))
                    .flatten();
                if (url.is_some() || email.is_some())
                    && !linkify_source_boundary_is_blocked(
                        markdown,
                        source_range,
                        index,
                        linkify_index,
                    )
                {
                    if let Some((end, is_www)) = url {
                        let display = &text[index..end];
                        let destination = if is_www {
                            format!("http://{display}")
                        } else {
                            display.to_owned()
                        };
                        if source_matches_link(markdown, source_range, index, display) {
                            return Some((index, end, destination, LinkType::Autolink));
                        }
                    }
                    if let Some(end) = email {
                        if source_matches_link(markdown, source_range, index, &text[index..end]) {
                            return Some((
                                index,
                                end,
                                text[index..end].to_owned(),
                                LinkType::Email,
                            ));
                        }
                    }
                }
            }
            index += 1;
        }
        None
    }

    #[test]
    fn find_link_matches_reference_for_randomized_text() {
        let fragments = [
            "a",
            "b",
            "_",
            ".",
            "@",
            "example",
            "com",
            " ",
            "[",
            "]",
            "(",
            ")",
            "\n",
            "`",
            "é",
            "!",
            "-",
            "&amp;",
            "https://x.y",
            "www.x.y",
        ];
        let mut state = 0x6a09_e667_f3bc_c909u64;
        for _ in 0..256 {
            let mut markdown = String::new();
            for _ in 0..32 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                markdown.push_str(fragments[state as usize % fragments.len()]);
            }
            let source_range = 0..markdown.len();
            let index = LinkifySourceIndex::new(&markdown);
            for from in 0..=markdown.len() {
                assert_eq!(
                    find_link(&markdown, from, &source_range, &markdown, &index),
                    find_link_reference(&markdown, from, &source_range, &markdown, &index),
                    "{markdown:?} from {from}"
                );
            }
        }
    }

    #[test]
    fn find_link_matches_reference_for_adversarial_email_runs() {
        for (repeat, suffix) in [
            (1_024, "a@example.com"),
            (1_024, "a@example"),
            (1_024, "a@example.com-"),
        ] {
            let markdown = format!("[{}{}", "a_".repeat(repeat), suffix);
            let source_range = 0..markdown.len();
            let index = LinkifySourceIndex::new(&markdown);
            assert_eq!(
                find_link(&markdown, 0, &source_range, &markdown, &index),
                find_link_reference(&markdown, 0, &source_range, &markdown, &index),
                "{suffix:?}"
            );
        }

        let mut markdown = format!("{}@invalid ", "a".repeat(64 * 1_024));
        for address in 0..64 {
            if address > 0 {
                markdown.push(' ');
            }
            markdown.push_str(&format!("user{address}@example.com"));
        }
        let source_range = 0..markdown.len();
        let index = LinkifySourceIndex::new(&markdown);
        let mut from = 0;
        let mut found = 0;
        while let Some(actual) = find_link(&markdown, from, &source_range, &markdown, &index) {
            assert_eq!(
                Some(actual.clone()),
                find_link_reference(&markdown, from, &source_range, &markdown, &index),
                "from {from}"
            );
            assert_eq!(actual.3, LinkType::Email);
            from = actual.1.max(actual.0 + 1);
            found += 1;
        }
        assert_eq!(found, 64);
    }

    #[test]
    fn code_span_newlines_match_goldmark_oracle() {
        for (markdown, expected) in [
            ("`\na`", "<p><code> a</code></p>\n"),
            ("`\n  a`", "<p><code> a</code></p>\n"),
            ("`\r\na`", "<p><code>\r a</code></p>\n"),
            ("``\n``", "<p><code> </code></p>\n"),
            ("`a\nb\nc`", "<p><code>a b c</code></p>\n"),
            ("`x\n y`\n", "<p><code>x y</code></p>\n"),
            ("`x\r\n y`\r\n", "<p><code>x\r y</code></p>\n"),
            ("`a\r\nb\r\nc`", "<p><code>a\r b\r c</code></p>\n"),
            ("`a\r\nb\r\n`", "<p><code>a\r b\r </code></p>\n"),
            ("`a\r\nb\r\nc\r\n`", "<p><code>a\r b\r c\r </code></p>\n"),
            ("`\na\n`", "<p><code>a</code></p>\n"),
            (
                "> `a\r\n> b`\n",
                "<blockquote>\n<p><code>a\r b</code></p>\n</blockquote>\n",
            ),
            (
                "- `a\r\n  b`\n",
                "<ul>\n<li><code>a\r b</code></li>\n</ul>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn bare_carriage_returns_keep_goldmark_whitespace_and_block_parsing() {
        for (markdown, expected) in [
            ("\r&amp;*  \r\n", "<p>&amp;*</p>\n"),
            ("\r***![alt](/img)\n", "<p>***<img src=\"/img\" alt=\"alt\"></p>\n"),
            ("\r- |\n", "<p>- |</p>\n"),
            (
                "\rhttps://x.io/a\n",
                "<p><a href=\"https://x.io/a\">https://x.io/a</a></p>\n",
            ),
            (
                "- \r[x]\n",
                "<ul>\n<li><input checked=\"\" disabled=\"\" type=\"checkbox\"> </li>\n</ul>\n",
            ),
            (
                "*\r\n`hello`[^n]*\n",
                "<p>*\n<code>hello</code>[^n]*</p>\n",
            ),
            (
                "hello\r_https://x.io/a- ~\r\n***```_---\n",
                "<p>hello\r<em><a href=\"https://x.io/a-\">https://x.io/a-</a> ~\n***```</em>---</p>\n",
            ),
            (
                "\r\r\t*** > *(url)日本語<div>&amp;<div>_\n",
                "<p>*** &gt; *(url)日本語<div>&amp;<div>_</p>\n",
            ),
            (
                "[^n]---\r\r\n---\n",
                "<h2 id=\"n---\">[^n]---</h2>\n",
            ),
            ("***\r\r\n\t\n", "<hr>\n"),
            ("\r\t\r\n\n", ""),
            (
                "\r\r\n日本語&amp;\t\r\n  \r\n~\n",
                "<p>日本語&amp;</p>\n<p>~</p>\n",
            ),
            (" \r\r\n|\n\r\n", "<p>|</p>\n"),
            (
                "\r\r\n<div>*\t\n# [x]\r~日本語<div>\n",
                "<div>*\t\n# [x]\r~日本語<div>\n",
            ),
            (
                "_(url)``# ``- \r\r\n",
                "<p>_(url)<code># </code>-</p>\n",
            ),
            (
                "***\t 日本語~\r\t\r\n\r\n<div>\n",
                "<p>***\t 日本語~</p>\n<div>\n",
            ),
            ("hello(url)hello\r\t\n", "<p>hello(url)hello</p>\n"),
            (" ``\r\r\r\n\n", "<p>``</p>\n"),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn code_carriage_returns_match_goldmark_exactly() {
        for (markdown, expected) in [
            ("`\r \n`\n", "<p><code>\r  </code></p>\n"),
            ("`\r \r\n`\n", "<p><code>\r \r </code></p>\n"),
            ("`\r``\n", "<p>`\r``</p>\n"),
            ("`\r\r\n`\n", "<p><code>\r\r </code></p>\n"),
            ("``\r \n``\n", "<p><code>\r  </code></p>\n"),
            ("``\r \r\n``\n", "<p><code>\r \r </code></p>\n"),
            ("``\r```\n", "<p>``\r```</p>\n"),
            ("``\r\r\n``\n", "<p><code>\r\r </code></p>\n"),
            (
                "```a\nb\r\n```\n",
                "<pre><code class=\"language-a\">b\r\n</code></pre>\n",
            ),
            (
                "```a\r\nb\r\n```\n",
                "<pre><code class=\"language-a\">b\r\n</code></pre>\n",
            ),
            (
                "```a\rb\n```\n",
                "<pre><code class=\"language-a\rb\"></code></pre>\n",
            ),
            (
                "``` a\rb\r\n```\n",
                "<pre><code class=\"language-a\rb\"></code></pre>\n",
            ),
            (
                "```\ra\nb\r\n```\n",
                "<pre><code class=\"language-a\">b\r\n</code></pre>\n",
            ),
            (
                "```\ta\r\nb\r\n```\n",
                "<pre><code class=\"language-a\">b\r\n</code></pre>\n",
            ),
            (
                "```  a\r\nb\r\n```\n",
                "<pre><code class=\"language-a\">b\r\n</code></pre>\n",
            ),
            (
                "```\na\r\nb\r\n```\n",
                "<pre><code>a\r\nb\r\n</code></pre>\n",
            ),
            ("```\na\nb\r\n```\n", "<pre><code>a\nb\r\n</code></pre>\n"),
            ("```\na\r\nb```\n", "<pre><code>a\r\nb```\n</code></pre>\n"),
            (
                "```\n a\r\nb\r\n```\n",
                "<pre><code> a\r\nb\r\n</code></pre>\n",
            ),
            ("```\n  \r\n```\n", "<pre><code>  \r\n</code></pre>\n"),
            (
                "```\n&amp;\r\n```\n",
                "<pre><code>&amp;amp;\r\n</code></pre>\n",
            ),
            ("```\n\r\n```\n", "<pre><code>\r\n</code></pre>\n"),
            (
                "```\r\na\r\nb\r\n```\n",
                "<pre><code>a\r\nb\r\n</code></pre>\n",
            ),
            ("```\r ```\n", "<p><code>\r </code></p>\n"),
            ("```\r````\n", "<p>```\r````</p>\n"),
            ("```\r```\n", "<p><code>\r</code></p>\n"),
            ("```\r`\n```\n", "<p>```\r`</p>\n<pre><code></code></pre>\n"),
            (
                "    alpha\r\n    beta\r\n",
                "<pre><code>alpha\r\nbeta\r\n</code></pre>\n",
            ),
            (
                "```\n- \r[x]\n***\r\r\n```\n",
                "<pre><code>- \r[x]\n***\r\r\n</code></pre>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn mixed2_carriage_return_and_table_cases_match_goldmark() {
        for (markdown, expected) in [
            (
                "hello(url)hello\n\t\r\r\n*** # ``*\n",
                "<p>hello(url)hello</p>\n<p>*** # ``*</p>\n",
            ),
            ("\t\r\t\n", ""),
            (
                "``\t   \r\n[^n]~hello   \t\n",
                "<p>``\t<br>\n[^n]~hello</p>\n",
            ),
            (
                "``\n\r_ `_\t[^n]\t``hello\n",
                "<p><code> _ `_\t[^n]\t</code>hello</p>\n",
            ),
            (
                "~hello****``\n\r``~\n",
                "<p><del>hello****<code> </code></del></p>\n",
            ),
            (
                "```---***\r  \n# \n",
                "<pre><code class=\"language----***\"># \n</code></pre>\n",
            ),
            (
                "*# \r\n---|\n",
                "<table>\n<thead>\n<tr>\n<th>*#</th>\n</tr>\n</thead>\n</table>\n",
            ),
            (
                "[^n]\r\n- - \t_---_~\r\n \n",
                "<p>[^n]</p>\n<ul>\n<li>\n<ul>\n<li><em>---</em>~</li>\n</ul>\n</li>\n</ul>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn atx_heading_closing_spaces_match_goldmark_exactly() {
        let markdown = r#"## foo ##
  ###   bar    ###
"#;
        assert_eq!(
            render_markdown(markdown),
            r#"<h2 id="foo">foo</h2>
<h3 id="bar">bar   </h3>
"#
        );
    }

    #[test]
    fn atx_heading_tabs_and_closing_hash_whitespace_match_goldmark_exactly() {
        let cases = [
            ("  #\t", "heading", ""),
            (" foo\t", "foo", "foo"),
            (" é A\t", "-a", "é A"),
            (" [x](u)\t", "xu", "<a href=\"u\">x</a>"),
            (" foo ###\t", "foo", "foo"),
            (" foo  # ", "foo", "foo "),
            (" foo  #  ", "foo", "foo "),
            (" foo  #\t", "foo", "foo "),
            (" foo   # ", "foo", "foo  "),
            (" foo   #  ", "foo", "foo  "),
            (" foo   #\t", "foo", "foo  "),
            ("   #\t", "heading", ""),
            (" 日本語\t", "heading", "日本語"),
            (" --\t", "--", "--"),
            (" _\t", "-", "_"),
            ("  foo\t", "foo", "foo"),
            ("  é A\t", "-a", "é A"),
            ("  [x](u)\t", "xu", "<a href=\"u\">x</a>"),
            ("  foo ###\t", "foo", "foo"),
            ("  foo  # ", "foo", "foo "),
            ("  foo  #  ", "foo", "foo "),
            ("  foo  #\t", "foo", "foo "),
            ("  foo   # ", "foo", "foo  "),
            ("  foo   #  ", "foo", "foo  "),
            ("  foo   #\t", "foo", "foo  "),
            ("    #\t", "heading", ""),
            ("  日本語\t", "heading", "日本語"),
            ("  --\t", "--", "--"),
            ("  _\t", "-", "_"),
            ("\tfoo\t", "foo", "foo"),
            ("\té A\t", "-a", "é A"),
            ("\t[x](u)\t", "xu", "<a href=\"u\">x</a>"),
            ("\tfoo ###\t", "foo", "foo"),
            ("\tfoo  # ", "foo", "foo "),
            ("\tfoo  #  ", "foo", "foo "),
            ("\tfoo  #\t", "foo", "foo "),
            ("\tfoo   # ", "foo", "foo  "),
            ("\tfoo   #  ", "foo", "foo  "),
            ("\tfoo   #\t", "foo", "foo  "),
            ("\t  #\t", "heading", ""),
            ("\t日本語\t", "heading", "日本語"),
            ("\t--\t", "--", "--"),
            ("\t_\t", "-", "_"),
        ];

        for (markers, tag) in [("#", "h1"), ("##", "h2"), ("###", "h3")] {
            for (source, id, body) in cases {
                let markdown = format!("{markers}{source}\n");
                let expected = format!("<{tag} id=\"{id}\">{body}</{tag}>\n");
                assert_eq!(render_markdown(&markdown), expected, "{markdown:?}");
            }
        }
    }

    #[test]
    fn task_list_markers_match_goldmark_with_adjacent_content() {
        for (markdown, expected) in [
            (
                r#"- [x](u)
<div>
"#,
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> (u)</li>
</ul>
<div>
"#,
            ),
            (
                r#"- [x]foo
  <div>
"#,
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> foo
<div>
</li>
</ul>
"#,
            ),
            (
                r#"- [x](u)
  <div>
"#,
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> (u)
<div>
</li>
</ul>
"#,
            ),
            (
                "- [x](u)\n\t<div>\n",
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> (u)
  <div>
</li>
</ul>
"#,
            ),
            (
                "- [x]<div>\n<div>\n",
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> <div></li>
</ul>
<div>
"#,
            ),
            (
                "- [x]`code`\n",
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> <code>code</code></li>
</ul>
"#,
            ),
            (
                "- [x]![x](u)\n",
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> <img src="u" alt="x"></li>
</ul>
"#,
            ),
            (
                "- [x][x](u)\n",
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> <a href="u">x</a></li>
</ul>
"#,
            ),
            (
                "- [x]foo  \nbar\n",
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> foo<br>
bar</li>
</ul>
"#,
            ),
            (
                "- [ ] \nbar\n",
                r#"<ul>
<li><input disabled="" type="checkbox"> bar</li>
</ul>
"#,
            ),
            (
                "- [x]\nbar\n",
                r#"<ul>
<li><input checked="" disabled="" type="checkbox"> bar</li>
</ul>
"#,
            ),
            (
                "1. [x](u)\nbar\n",
                r#"<ol>
<li><input checked="" disabled="" type="checkbox"> (u)
bar</li>
</ol>
"#,
            ),
            (
                "1. [x](u)\n  <div>\n",
                r#"<ol>
<li><input checked="" disabled="" type="checkbox"> (u)</li>
</ol>
  <div>
"#,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }

        assert_eq!(
            render_markdown("```\n- [x]foo\n```\n"),
            "<pre><code>- [x]foo\n</code></pre>\n"
        );
    }

    #[test]
    fn nested_task_lists_match_goldmark_exactly() {
        let contexts = [
            (
                "> - ",
                "<blockquote>\n<ul>\n<li>",
                "</li>\n</ul>\n</blockquote>\n",
            ),
            (
                "> 1. ",
                "<blockquote>\n<ol>\n<li>",
                "</li>\n</ol>\n</blockquote>\n",
            ),
            (
                "- - ",
                "<ul>\n<li>\n<ul>\n<li>",
                "</li>\n</ul>\n</li>\n</ul>\n",
            ),
            (
                "- > - ",
                "<ul>\n<li>\n<blockquote>\n<ul>\n<li>",
                "</li>\n</ul>\n</blockquote>\n</li>\n</ul>\n",
            ),
        ];
        let task_states = [("x", true), ("X", true), (" ", false)];
        let contents = [
            ("a", "a"),
            ("(url)", "(url)"),
            ("[b](/url)", "<a href=\"/url\">b</a>"),
            ("`c`", "<code>c</code>"),
            ("<b>", "<b>"),
        ];

        for (list_prefix, html_prefix, html_suffix) in contexts {
            for (state, checked) in task_states {
                let checkbox = if checked {
                    "<input checked=\"\" disabled=\"\" type=\"checkbox\"> "
                } else {
                    "<input disabled=\"\" type=\"checkbox\"> "
                };
                for (source, rendered) in contents {
                    let markdown = format!("{list_prefix}[{state}]{source}\n");
                    let expected = format!("{html_prefix}{checkbox}{rendered}{html_suffix}");
                    assert_eq!(render_markdown(&markdown), expected, "{markdown:?}");
                }
            }
        }

        assert_eq!(
            render_markdown("> ```\n> - [x]foo\n> ```\n"),
            "<blockquote>\n<pre><code>- [x]foo\n</code></pre>\n</blockquote>\n"
        );
        assert_eq!(
            render_markdown("- > ```\n  > - [x]foo\n  > ```\n"),
            "<ul>\n<li>\n<blockquote>\n<pre><code>- [x]foo\n</code></pre>\n</blockquote>\n</li>\n</ul>\n"
        );
    }

    #[test]
    fn image_alt_apostrophes_match_goldmark_exactly() {
        assert_eq!(
            render_markdown("![a'b](x)\n"),
            r#"<p><img src="x" alt="a'b"></p>
"#
        );
    }

    #[test]
    fn image_alt_newlines_and_autolinks_match_goldmark_in_containers() {
        for (markdown, expected) in [
            ("![a\nb](x)\n", "<p><img src=\"x\" alt=\"a\nb\"></p>\n"),
            (
                "- ![a\nb](x)\n",
                "<ul>\n<li><img src=\"x\" alt=\"a\nb\"></li>\n</ul>\n",
            ),
            (
                "> ![a\nb](x)\n",
                "<blockquote>\n<p><img src=\"x\" alt=\"a\nb\"></p>\n</blockquote>\n",
            ),
            (
                "1. ![a\nb](x)\n",
                "<ol>\n<li><img src=\"x\" alt=\"a\nb\"></li>\n</ol>\n",
            ),
            (
                "![<https://example.com>](x)\n",
                "<p><img src=\"x\" alt=\"\"></p>\n",
            ),
            (
                "- ![<https://example.com>](x)\n",
                "<ul>\n<li><img src=\"x\" alt=\"\"></li>\n</ul>\n",
            ),
            (
                "> ![<https://example.com>](x)\n",
                "<blockquote>\n<p><img src=\"x\" alt=\"\"></p>\n</blockquote>\n",
            ),
            (
                "1. ![<https://example.com>](x)\n",
                "<ol>\n<li><img src=\"x\" alt=\"\"></li>\n</ol>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn task_markers_in_list_item_headings_match_goldmark() {
        for (markdown, expected) in [
            (
                "- ## [x](url)\n",
                "<ul>\n<li>\n<h2 id=\"xurl\"><input checked=\"\" disabled=\"\" type=\"checkbox\"> (url)</h2>\n</li>\n</ul>\n",
            ),
            (
                "1. ## [x](url)\n",
                "<ol>\n<li>\n<h2 id=\"xurl\"><input checked=\"\" disabled=\"\" type=\"checkbox\"> (url)</h2>\n</li>\n</ol>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn form_feed_entities_match_goldmark_without_changing_code_literals() {
        assert_eq!(render_markdown("&#12;\n"), "<p>\u{000c}</p>\n");
        assert_eq!(
            render_markdown("before&#12;after\n"),
            "<p>before\u{000c}after</p>\n"
        );
        assert_eq!(
            render_markdown("[&#12;](url \"&#12;\")\n"),
            "<p><a href=\"url\" title=\"\u{000c}\">\u{000c}</a></p>\n"
        );
        assert_eq!(
            render_markdown("[x](&#12;)\n"),
            "<p><a href=\"%0C\">x</a></p>\n"
        );
        assert_eq!(
            render_markdown("![&#12;](url)\n"),
            "<p><img src=\"url\" alt=\"\u{000c}\"></p>\n"
        );
        assert_eq!(render_markdown("<div>&#12;</div>\n"), "<div>&#12;</div>\n");
        assert_eq!(
            render_markdown("`&#12;`\n"),
            "<p><code>&amp;#12;</code></p>\n"
        );
        assert_eq!(
            render_markdown("```\n&#12;\n```\n"),
            "<pre><code>&amp;#12;\n</code></pre>\n"
        );
    }

    #[test]
    fn out_of_range_hex_entities_in_link_urls_match_goldmark() {
        assert_eq!(
            render_markdown("[x](&#x1234567;)\n"),
            "<p><a href=\"%EF%BF%BD\">x</a></p>\n"
        );
    }

    #[test]
    fn raw_html_at_the_start_of_a_list_item_matches_goldmark_exactly() {
        assert_eq!(
            render_markdown("- <div>\n- foo\n"),
            r#"<ul>
<li>
<div>
</li>
<li>foo</li>
</ul>
"#
        );
    }

    #[test]
    fn paragraph_hard_break_spaces_match_goldmark_exactly() {
        assert_eq!(
            render_markdown("aaa     \nbbb     \n"),
            r#"<p>aaa  <br>
bbb</p>
"#
        );
    }

    #[test]
    fn hard_break_spaces_match_goldmark_exactly() {
        for (markdown, expected) in [
            ("foo       \nbaz\n", "<p>foo    <br>\nbaz</p>\n"),
            ("a  \t\nb\n", "<p>a  \nb</p>\n"),
            ("a  \t\r\nb\r\n", "<p>a  \nb</p>\n"),
            ("a\t  \nb\n", "<p>a<br>\nb</p>\n"),
            ("a  \t \nb\n", "<p>a  \t\nb</p>\n"),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn escaping_matches_goldmark_entities_and_quotes() {
        let markdown = concat!(
            "A \"quote\" &amp; &#38; &#x26; &copy; &unknown; \\* \\_ \\& \\<\n\n",
            "`inline \"quote\" &amp; <tag>`\n\n",
            "```<x>\n\"quotes\" &amp; <tag>\n```\n\n",
            "```lang\"&<>\ncode\n```\n\n",
            "```\n\n```\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p>A &quot;quote&quot; &amp; &amp; &amp; © &amp;unknown; * _ &amp; &lt;</p>\n",
                "<p><code>inline &quot;quote&quot; &amp;amp; &lt;tag&gt;</code></p>\n",
                "<pre><code class=\"language-&lt;x&gt;\">&quot;quotes&quot; &amp;amp; &lt;tag&gt;\n</code></pre>\n",
                "<pre><code class=\"language-lang&quot;&amp;&lt;&gt;\">code\n</code></pre>\n",
                "<pre><code>\n</code></pre>\n",
            )
        );
    }

    #[test]
    fn images_match_goldmark_alt_text_and_attributes() {
        let markdown = r###"![**bold** *em* `code` <span>html</span> &amp;](<a b?x="y"> "title \"quote\" & <tag>")
"###;
        assert_eq!(
            render_markdown(markdown),
            "<p><img src=\"a%20b?x=%22y%22\" alt=\"bold em code html &amp;\" title=\"title &quot;quote&quot; &amp; &lt;tag&gt;\"></p>\n"
        );
    }

    #[test]
    fn hard_breaks_match_goldmark_with_spaces_backslashes_and_soft_breaks() {
        let markdown = "first  \nsecond\\\nthird\nsoft\n";
        assert_eq!(
            render_markdown(markdown),
            "<p>first<br>\nsecond<br>\nthird\nsoft</p>\n"
        );
    }

    #[test]
    fn linkify_urls_do_not_turn_tildes_into_strikethrough_delimiters() {
        let markdown = concat!(
            "__http://test.com/~/a__\n",
            "__http://test.com/~/__\n",
            "__http://test.com/~__\n",
            "__http://test.com/a/~__\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p><strong><a href=\"http://test.com/~/a\">http://test.com/~/a</a></strong>\n",
                "<strong><a href=\"http://test.com/~/\">http://test.com/~/</a></strong>\n",
                "<strong><a href=\"http://test.com/\">http://test.com/</a>~</strong>\n",
                "<strong><a href=\"http://test.com/a/\">http://test.com/a/</a>~</strong></p>\n",
            )
        );
    }

    #[test]
    fn one_two_and_three_tilde_strikethrough_rules_match_goldmark_exactly() {
        for (markdown, expected) in [
            ("~a~\n", "<p><del>a</del></p>\n"),
            ("~a~x\n", "<p><del>a</del>x</p>\n"),
            ("x~a~x\n", "<p>x<del>a</del>x</p>\n"),
            ("~a b~x\n", "<p><del>a b</del>x</p>\n"),
            ("~~a~~\n", "<p><del>a</del></p>\n"),
            ("x~~a~~x\n", "<p>x<del>a</del>x</p>\n"),
            ("~a~~\n", "<p><del>a</del>~</p>\n"),
            ("~a b~~\n", "<p><del>a b</del>~</p>\n"),
            ("~~a~\n", "<p>~<del>a</del></p>\n"),
            ("~a~~x\n", "<p>~a~~x</p>\n"),
            ("~~a~x\n", "<p>~~a~x</p>\n"),
            ("~~a~~~\n", "<p>~~a~~~</p>\n"),
            ("~ a~\n", "<p>~ a~</p>\n"),
            ("~a ~\n", "<p>~a ~</p>\n"),
            ("x ~~~a~~~ y\n", "<p>x ~~~a~~~ y</p>\n"),
            (
                "~~~a~~~\n",
                "<pre><code class=\"language-a~~~\"></code></pre>\n",
            ),
            ("~a~~~b~x\n", "<p><del>a~~~b</del>x</p>\n"),
            ("~a~~~b~~\n", "<p><del>a~~~b</del>~</p>\n"),
            ("~a~b~\n", "<p><del>a</del>b~</p>\n"),
            ("~*a*~\n", "<p><del><em>a</em></del></p>\n"),
            ("*~a~*\n", "<p><em><del>a</del></em></p>\n"),
            ("[~a~](x)\n", "<p><a href=\"x\"><del>a</del></a></p>\n"),
            ("![~a~](x)\n", "<p><img src=\"x\" alt=\"a\"></p>\n"),
            ("\\~a~\n", "<p>~a~</p>\n"),
            ("~a\\~\n", "<p>~a~</p>\n"),
            ("`~a~`\n", "<p><code>~a~</code></p>\n"),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn adversarial_tilde_cases_match_goldmark_exactly() {
        for (markdown, expected) in [
            ("~~x ~y~~\n", "<p>~<del>x <del>y</del></del></p>\n"),
            ("```\n~x~\n```\n", "<pre><code>~x~\n</code></pre>\n"),
            ("    ~x~\n", "<pre><code>~x~\n</code></pre>\n"),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn adversarial_inline_cases_match_goldmark_exactly() {
        for (markdown, expected) in [
            ("*~b*~\n", "<p><em>~b</em>~</p>\n"),
            ("`\n `\n", "<p><code> </code></p>\n"),
            ("a\u{301}~!x~\n", "<p>a\u{301}~!x~</p>\n"),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn nested_emphasis_and_strikethrough_match_goldmark_delimiter_precedence() {
        let markdown = "~/~~*~!/*~~\n";
        assert_eq!(render_markdown(markdown), "<p><del>/~~*</del>!/*~~</p>\n");
    }

    #[test]
    fn unicode_delimiter_flanking_matches_goldmark_category_oracles() {
        for (markdown, expected) in [
            ("a\u{1ab0}~!x~\n", "<p>a\u{1ab0}~!x~</p>\n"),
            ("a\u{20d0}~!x~\n", "<p>a\u{20d0}~!x~</p>\n"),
            ("a\u{e0100}~!x~\n", "<p>a\u{e0100}~!x~</p>\n"),
            ("a©~!x~\n", "<p>a©<del>!x</del></p>\n"),
            ("a\u{20c1}~!x~\n", "<p>a\u{20c1}<del>!x</del></p>\n"),
            ("a😀~!x~\n", "<p>a😀<del>!x</del></p>\n"),
            ("a。~!x~\n", "<p>a。<del>!x</del></p>\n"),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkified_url_absorbing_a_strikethrough_closer_matches_goldmark() {
        let markdown = "~-`~`https://ex.am/~x~~`~`<b>+&amp;\n";
        assert_eq!(
            render_markdown(markdown),
            "<p>~-<code>~</code><a href=\"https://ex.am/~x~~%60~%60\">https://ex.am/~x~~`~`</a><b>+&amp;</p>\n"
        );
    }

    #[test]
    fn linkified_urls_take_precedence_over_overlapping_markdown_syntax() {
        for (markdown, expected) in [
            (
                "https://ex.am/~x!+~&amp;é~é\n",
                "<p><a href=\"https://ex.am/~x!+\">https://ex.am/~x!+</a><del>&amp;é</del>é</p>\n",
            ),
            (
                "https://ex.am/~x)[x](y)\nhttps://ex.am/~x*é\n",
                "<p><a href=\"https://ex.am/~x)%5Bx%5D(y\">https://ex.am/~x)[x](y</a>)\n<a href=\"https://ex.am/~x\">https://ex.am/~x</a>*é</p>\n",
            ),
            (
                "https://ex.am/~x)+b&amp;[x](y)\\~!é\n",
                "<p><a href=\"https://ex.am/~x)+b&amp;amp;%5Bx%5D(y\">https://ex.am/~x)+b&amp;amp;[x](y</a>)~!é</p>\n",
            ),
            (
                "<b>https://ex.am/~x~~)[x](y)\n",
                "<p><b><a href=\"https://ex.am/~x~~)%5Bx%5D(y\">https://ex.am/~x~~)[x](y</a>)</p>\n",
            ),
            (
                "b~~~_https://ex.am/~x))[x](y)_)\n",
                "<p>b~~~<em><a href=\"https://ex.am/~x))%5Bx%5D(y\">https://ex.am/~x))[x](y</a>)</em>)</p>\n",
            ),
            (
                "https://ex.am/~x~~)-[x](y)*\n",
                "<p><a href=\"https://ex.am/~x~~)-%5Bx%5D(y\">https://ex.am/~x~~)-[x](y</a>)*</p>\n",
            ),
            (
                "* _(~~https://ex.am/~x[x](y)\n",
                "<ul>\n<li>_(~~<a href=\"https://ex.am/~x%5Bx%5D(y)\">https://ex.am/~x[x](y)</a></li>\n</ul>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn adversarial_linkified_tilde_delimiters_match_goldmark_exactly() {
        for (markdown, expected) in [
            (
                "。\\~https://ex.am/~x\\~~*~~~\n",
                "<p>。~https://ex.am/~x~~*~~~</p>\n",
            ),
            (
                "b~https://ex.am/~x_*\n\\~~\n",
                "<p>b~<a href=\"https://ex.am/~x\">https://ex.am/~x</a>_*\n~~</p>\n",
            ),
            (
                "https://ex.am/~x/é~~~https://ex.am/~x_[x](y)\n\n",
                "<p><a href=\"https://ex.am/~x/\">https://ex.am/~x/</a>é~~~<a href=\"https://ex.am/~x_%5Bx%5D(y)\">https://ex.am/~x_[x](y)</a></p>\n",
            ),
            (
                "https://ex.am/~x https://ex.am/~x`~`(https://ex.am/~x&amp;é\n",
                "<p><a href=\"https://ex.am/~x\">https://ex.am/~x</a> <a href=\"https://ex.am/~x%60~%60(https://ex.am/~x\">https://ex.am/~x`~`(https://ex.am/~x</a>&amp;é</p>\n",
            ),
            (
                "+\\~-<b>`~`~https://ex.am/~x~~\n",
                "<p>+~-<b><code>~</code><del><a href=\"https://ex.am/~x\">https://ex.am/~x</a></del>~</p>\n",
            ),
            (
                "~~\\~~~-`~`_~~+\n",
                "<p><del>~~~-<code>~</code>_</del>+</p>\n",
            ),
            (
                "https://ex.am/~x)_b(b_\n",
                "<p><a href=\"https://ex.am/~x)_b(b\">https://ex.am/~x)_b(b</a>_</p>\n",
            ),
            (
                "https://ex.am/~xé_https://ex.am/~x[x](y)\n",
                "<p><a href=\"https://ex.am/~x\">https://ex.am/~x</a>é_<a href=\"https://ex.am/~x%5Bx%5D(y)\">https://ex.am/~x[x](y)</a></p>\n",
            ),
            (
                "~ahttps://ex.am/~x/\\~[x](y)https://ex.am/~x-~~\n",
                "<p><del>ahttps://ex.am/<del>x/~<a href=\"y\">x</a><a href=\"https://ex.am/~x-\">https://ex.am/~x-</a></del></del></p>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn adversarial_list_table_cases_match_goldmark_exactly() {
        for (markdown, expected) in [
            (
                "- |a|b|\n  |-|-|\n",
                "<ul>\n<li>\n<table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n</tr>\n</thead>\n</table>\n</li>\n</ul>\n",
            ),
            (
                "- a\n\n  |a|b|\n  |-|-|\n",
                "<ul>\n<li>a\n<table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n</tr>\n</thead>\n</table>\n</li>\n</ul>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn list_thematic_breaks_and_empty_items_match_goldmark() {
        for (markdown, expected) in [
            ("- Foo\n---\n", "<ul>\n<li>Foo</li>\n</ul>\n<hr>\n"),
            ("- foo\n-----\n", "<ul>\n<li>foo</li>\n</ul>\n<hr>\n"),
            (
                "- foo\n-\n- bar\n",
                "<ul>\n<li>foo</li>\n<li></li>\n<li>bar</li>\n</ul>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn thematic_breaks_match_goldmark_without_rewriting_raw_html() {
        let markdown = "---\n\n***\n\n___\n\n<hr />\n";
        assert_eq!(render_markdown(markdown), "<hr>\n<hr>\n<hr>\n<hr />\n");
    }

    #[test]
    fn raw_html_matches_goldmark_with_unsafe_html_enabled() {
        let markdown = "<div title=\"x\">raw &amp;</div>\n\n<span title=\"x\">raw &amp;</span>\n\n<!-- comment -->\n";
        assert_eq!(
            render_markdown(markdown),
            "<div title=\"x\">raw &amp;</div>\n<p><span title=\"x\">raw &amp;</span></p>\n<!-- comment -->\n"
        );
    }

    #[test]
    fn raw_html_preserves_carriage_returns_and_crlf_like_goldmark() {
        for (markdown, expected) in [
            ("<div>\r\nhi\r\n</div>\r\n", "<div>\r\nhi\r\n</div>\r\n"),
            ("<i a=\"\r\">\r\n", "<i a=\"\r\">\r\n"),
            (
                "<script>\rfoo\r</script>\r\n",
                "<script>\rfoo\r</script>\r\n",
            ),
            (
                "<div>\r\n<i a=\"\r\">\r\ninside\r\n</div>\r\n",
                "<div>\r\n<i a=\"\r\">\r\ninside\r\n</div>\r\n",
            ),
            (
                "<div>\r\n<span>inline</span>\r\n</div>\r\n",
                "<div>\r\n<span>inline</span>\r\n</div>\r\n",
            ),
            (
                "before <i a=\"\r\">after\r\n",
                "<p>before <i a=\"\r\">after</p>\n",
            ),
            (
                "<div>\r\n<script>\rfoo\r</script>\r\n</div>\r\n",
                "<div>\r\n<script>\rfoo\r</script>\r\n</div>\r\n",
            ),
            (
                "<div>\n- \r[x]\n***\r\r\n</div>\n",
                "<div>\n- \r[x]\n***\r\r\n</div>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn raw_html_blocks_start_on_new_lines_after_tight_list_content() {
        for (markdown, expected) in [
            (
                r#"- foo
  <div>
"#,
                r#"<ul>
<li>foo
<div>
</li>
</ul>
"#,
            ),
            (
                r#"- `code`
  <div>
"#,
                r#"<ul>
<li><code>code</code>
<div>
</li>
</ul>
"#,
            ),
            (
                r#"- [ ] foo
  <div>
"#,
                r#"<ul>
<li><input disabled="" type="checkbox"> foo
<div>
</li>
</ul>
"#,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn crlf_fenced_code_and_raw_html_inside_lists_match_goldmark() {
        for (markdown, expected) in [
            (
                "- item\r\n  ```text\r\n  foo\r\n  ```\r\n- next\r\n",
                "<ul>\n<li>item\n<pre><code class=\"language-text\">foo\r\n</code></pre>\n</li>\n<li>next</li>\n</ul>\n",
            ),
            (
                "- item\r\n  <div>\r\n  raw\r\n  </div>\r\n",
                "<ul>\n<li>item\n<div>\r\nraw\r\n</div>\r\n</li>\n</ul>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn quoted_html_after_a_tab_matches_goldmark_exactly() {
        assert_eq!(
            render_markdown("> \t<div>~\n_\n"),
            "<blockquote>\n<p><div>~\n_</p>\n</blockquote>\n"
        );
    }

    #[test]
    fn raw_html_block_breaks_match_goldmark_only_for_tight_list_text() {
        let tight_list =
            "- item text\n\t<div class=\"x\">\n  <iframe>inside</iframe>\n</div>\n- next\n";
        assert_eq!(
            render_markdown(tight_list),
            "<ul>\n<li>item text\n  <div class=\"x\">\n<iframe>inside</iframe>\n</li>\n</ul>\n</div>\n- next\n"
        );

        let loose_list = "- item text\n\n  <div class=\"x\">\n  raw\n  </div>\n\n- next\n";
        assert_eq!(
            render_markdown(loose_list),
            "<ul>\n<li>\n<p>item text</p>\n<div class=\"x\">\nraw\n</div>\n</li>\n<li>\n<p>next</p>\n</li>\n</ul>\n"
        );

        let inline_html = "- item <span>inline</span> end\n- next\n";
        assert_eq!(
            render_markdown(inline_html),
            "<ul>\n<li>item <span>inline</span> end</li>\n<li>next</li>\n</ul>\n"
        );

        let root_html = "before\n\n<div class=\"x\">\nraw\n</div>\n\nafter\n";
        assert_eq!(
            render_markdown(root_html),
            "<p>before</p>\n<div class=\"x\">\nraw\n</div>\n<p>after</p>\n"
        );
    }

    #[test]
    fn tight_loose_and_nested_lists_match_goldmark_exactly() {
        let markdown =
            "7. seven\n8. eight\n\n- tight\n- list\n\n- loose\n\n  second paragraph\n  - nested\n";
        assert_eq!(
            render_markdown(markdown),
            "<ol start=\"7\">\n<li>seven</li>\n<li>eight</li>\n</ol>\n<ul>\n<li>\n<p>tight</p>\n</li>\n<li>\n<p>list</p>\n</li>\n<li>\n<p>loose</p>\n<p>second paragraph</p>\n<ul>\n<li>nested</li>\n</ul>\n</li>\n</ul>\n"
        );
    }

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
    fn heading_ids_match_goldmark_source_slug_rules_exactly() {
        let markdown = concat!(
            "## Café &amp; A_B!\n\n",
            "## Café & A_B!\n\n",
            "## Symbols !!!\n\n",
            "## Symbols !!!\n\n",
            "## 日本語\n\n",
            "First line\nSecond line\n===\n\n",
            "> Quoted first line\n> Quoted final line\n> ---\n\n",
            "- List first line\n  List final line\n  ---\n\n",
            "## {#custom}\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<h2 id=\"caf-amp-a-b\">Café &amp; A_B!</h2>\n",
                "<h2 id=\"caf--a-b\">Café &amp; A_B!</h2>\n",
                "<h2 id=\"symbols-\">Symbols !!!</h2>\n",
                "<h2 id=\"symbols--1\">Symbols !!!</h2>\n",
                "<h2 id=\"heading\">日本語</h2>\n",
                "<h1 id=\"second-line\">First line\nSecond line</h1>\n",
                "<blockquote>\n",
                "<h2 id=\"quoted-final-line\">Quoted first line\nQuoted final line</h2>\n",
                "</blockquote>\n",
                "<ul>\n<li>\n",
                "<h2 id=\"list-final-line\">List first line\nList final line</h2>\n",
                "</li>\n</ul>\n",
                "<h2 id=\"custom\">{#custom}</h2>\n",
            )
        );
    }

    #[test]
    fn url_and_title_attributes_match_goldmark_escaping_exactly() {
        let markdown = r###"[apostrophe](https://example.com/a'b) [percent](https://example.com/%2F/%zz/%A?/%) [unicode](https://example.com/café/✓) [entity](https://example.com/a&amp;b?a=&#38;b) [quoted](<https://example.com/a"b> "title \"quote\" &amp; 'apostrophe' café %2F %zz <tag>")

![image](<https://example.com/a'b"b/%2F/%zz?x=é&amp;y> "title 'apostrophe' \"quote\" &amp; café %2F %zz <tag>")

<a href="https://example.com/a&#39;b" title="it&#39;s">raw</a>

Visit https://github.com/sunday's
"###;
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p><a href=\"https://example.com/a'b\">apostrophe</a> ",
                "<a href=\"https://example.com/%2F/%25zz/%A?/%25\">percent</a> ",
                "<a href=\"https://example.com/caf%C3%A9/%E2%9C%93\">unicode</a> ",
                "<a href=\"https://example.com/a&amp;b?a=&amp;b\">entity</a> ",
                "<a href=\"https://example.com/a%22b\" title=\"title &quot;quote&quot; &amp; 'apostrophe' café %2F %zz &lt;tag&gt;\">quoted</a></p>\n",
                "<p><img src=\"https://example.com/a'b%22b/%2F/%25zz?x=%C3%A9&amp;y\" alt=\"image\" title=\"title 'apostrophe' &quot;quote&quot; &amp; café %2F %zz &lt;tag&gt;\"></p>\n",
                "<p><a href=\"https://example.com/a&#39;b\" title=\"it&#39;s\">raw</a></p>\n",
                "<p>Visit <a href=\"https://github.com/sunday's\">https://github.com/sunday's</a></p>\n",
            )
        );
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
    fn linkify_bracket_index_matches_reference_scan() {
        let inputs = [
            "[label] https://example.com\n",
            "[unfinished https://example.com\n\nhttps://next.example\n",
            "`[code]` https://example.com\n",
            "\\`[escaped] https://example.com\n",
            "``[code]` [still open]`` https://example.com\n",
            "https://example.com/[path] [label]\n",
            "- [x] https://example.com\n",
            "[url](https://example.com/a[b]) https://next.example\n",
            "[one\n\n[two] https://example.com\n",
            "日本語 [x] https://example.com\n",
            "\\\\[escaped opener] and [open https://example.com\n",
            "> [before] https://example.com/[path] [after\n",
            "[before]>https://example.com/[path] [after\n",
            "[https://localhost/[path] https://example.com/next\n",
            "[one `two] https://example.com/next\n",
            "[one \\\\``two] https://example.com/next\n",
            "\r\n[crlf] https://example.com\r\n\r\n[open https://next.example\n",
            "[one\n\n\n[two] https://example.com\n",
        ];
        for markdown in inputs {
            let index = LinkifySourceIndex::new(markdown);
            for source_end in 0..=markdown.len() {
                assert_eq!(
                    index.has_unmatched_bracket(source_end),
                    has_unmatched_linkify_bracket_slow(markdown, source_end),
                    "{markdown:?} at {source_end}"
                );
            }
        }

        let alphabet = *b"[]\\`x";
        for length in 0usize..=5 {
            for mut encoded in 0..alphabet.len().pow(length as u32) {
                let mut bytes = vec![b'x'; length];
                for byte in &mut bytes {
                    *byte = alphabet[encoded % alphabet.len()];
                    encoded /= alphabet.len();
                }
                let markdown = String::from_utf8(bytes).unwrap();
                let index = LinkifySourceIndex::new(&markdown);
                for source_end in 0..=markdown.len() {
                    assert_eq!(
                        index.has_unmatched_bracket(source_end),
                        has_unmatched_linkify_bracket_slow(&markdown, source_end),
                        "{markdown:?} at {source_end}"
                    );
                }
            }
        }

        let fragments = [
            "[",
            "]",
            "\\",
            "\\\\",
            "`",
            "x",
            " ",
            "\n",
            ">",
            "https://x.y/[a]",
            "www.x.y/[b]",
            "(",
            ")",
        ];
        let mut state = 0x6a09_e667_f3bc_c909u64;
        for _ in 0..512 {
            let mut markdown = String::new();
            for _ in 0..20 {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                markdown.push_str(fragments[state as usize % fragments.len()]);
            }
            let index = LinkifySourceIndex::new(&markdown);
            for source_end in 0..=markdown.len() {
                assert_eq!(
                    index.has_unmatched_bracket(source_end),
                    has_unmatched_linkify_bracket_slow(&markdown, source_end),
                    "{markdown:?} at {source_end}"
                );
            }
        }
    }

    #[test]
    fn linkify_tilde_url_ranges_match_pointwise_reference() {
        for markdown in [
            "https://x.y/a/~b and www.x.y/~c",
            "[open https://x.y/~a `code]` ftp://x.y/~b",
            "https://x.y/[a/~b] https://x.y/~c",
            "text > https://x.y/~a [label] http://x.y/~b",
            "\\\\~https://x.y/~a `https://x.y/~b` https://x.y/~c",
        ] {
            let range = 0..markdown.len();
            let events = vec![(
                Event::Text(CowStr::from(markdown.to_owned())),
                range.clone(),
            )];
            let index = LinkifySourceIndex::new(markdown);
            let url_ranges = goldmark_linkify_text_url_ranges(&events, markdown, &index);
            for (source_offset, byte) in markdown.bytes().enumerate() {
                if byte != b'~' {
                    continue;
                }
                let mut search_from = 0;
                let mut expected = false;
                while let Some((start, end, _, link_type)) =
                    find_link(markdown, search_from, &range, markdown, &index)
                {
                    if link_type == LinkType::Autolink
                        && start <= source_offset
                        && source_offset < end
                    {
                        expected = true;
                        break;
                    }
                    search_from = end.max(start + 1);
                }
                assert_eq!(
                    linkify_range_contains(&url_ranges, source_offset),
                    expected,
                    "{markdown:?} at {source_offset}"
                );
            }
        }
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
    fn linkify_trims_goldmark_url_punctuation_and_balances_parentheses() {
        let markdown = concat!(
            "www.google.com/search?q=Markup+(business)\n\n",
            "www.google.com/search?q=Markup+(business)))\n\n",
            "(www.google.com/search?q=Markup+(business))\n\n",
            "(www.google.com/search?q=Markup+(business)\n\n",
            "www.google.com/search?q=(business))+ok\n\n",
            "www.google.com/search?q=commonmark&hl=en\n\n",
            "www.google.com/search?q=commonmark&hl;\n\n",
            "ftp://foo.bar.baz http://server.intranet.acme.com:1313 https://g.page/foo\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p><a href=\"http://www.google.com/search?q=Markup+(business)\">www.google.com/search?q=Markup+(business)</a></p>\n",
                "<p><a href=\"http://www.google.com/search?q=Markup+(business)\">www.google.com/search?q=Markup+(business)</a>))</p>\n",
                "<p>(<a href=\"http://www.google.com/search?q=Markup+(business)\">www.google.com/search?q=Markup+(business)</a>)</p>\n",
                "<p>(<a href=\"http://www.google.com/search?q=Markup+(business)\">www.google.com/search?q=Markup+(business)</a></p>\n",
                "<p><a href=\"http://www.google.com/search?q=(business))+ok\">www.google.com/search?q=(business))+ok</a></p>\n",
                "<p><a href=\"http://www.google.com/search?q=commonmark&amp;hl=en\">www.google.com/search?q=commonmark&amp;hl=en</a></p>\n",
                "<p><a href=\"http://www.google.com/search?q=commonmark\">www.google.com/search?q=commonmark</a>&amp;hl;</p>\n",
                "<p><a href=\"ftp://foo.bar.baz\">ftp://foo.bar.baz</a> ",
                "<a href=\"http://server.intranet.acme.com:1313\">http://server.intranet.acme.com:1313</a> ",
                "<a href=\"https://g.page/foo\">https://g.page/foo</a></p>\n",
            )
        );
    }

    #[test]
    fn linkify_handles_bare_carriage_returns_with_lf_and_crlf() {
        let link = r#"<a href="https://x.io/a">https://x.io/a</a>"#;
        for (markdown, expected) in [
            ("|\r> https://x.io/a\n", format!("<p>|\r&gt; {link}</p>\n")),
            (
                "|\r> https://x.io/a\r\n",
                format!("<p>|\r&gt; {link}</p>\n"),
            ),
            (
                "|\n> https://x.io/a\n",
                format!("<p>|</p>\n<blockquote>\n<p>{link}</p>\n</blockquote>\n"),
            ),
            (
                "|\r\n> https://x.io/a\r\n",
                format!("<p>|</p>\n<blockquote>\n<p>{link}</p>\n</blockquote>\n"),
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkify_matches_goldmark_ascii_url_boundaries() {
        let markdown = concat!(
            "xhttps://example.com www.example.comx\n",
            "http://localhost www.foo HTTP://example.com https://EXAMPLE.COM https://example.COM\n",
            "text\thttps://example.com\n",
            "text\nhttps://example.com\n",
            "text\u{00a0}https://example.com\n",
            "text)https://example.com\n",
            "text_https://example.com\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p>xhttps://example.com <a href=\"http://www.example.comx\">www.example.comx</a>\n",
                "http://localhost www.foo HTTP://example.com https://EXAMPLE.COM https://example.COM\n",
                "text\thttps://example.com\n",
                "text\n<a href=\"https://example.com\">https://example.com</a>\n",
                "text https://example.com\n",
                "text)https://example.com\n",
                "text_<a href=\"https://example.com\">https://example.com</a></p>\n",
            )
        );
    }

    #[test]
    fn linkify_matches_goldmark_after_unmatched_backticks() {
        let markdown = concat!(
            "`https://example.com.\n\n",
            "`www.example.com,\n\n",
            "`me@example.com!\n\n",
            "`https://github.com/sunday's;\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p>`<a href=\"https://example.com\">https://example.com</a>.</p>\n",
                "<p>`<a href=\"http://www.example.com\">www.example.com</a>,</p>\n",
                "<p>`<a href=\"mailto:me@example.com\">me@example.com</a>!</p>\n",
                "<p>`<a href=\"https://github.com/sunday's;\">https://github.com/sunday's;</a></p>\n",
            )
        );
    }

    #[test]
    fn linkify_matches_goldmark_for_exact_unmatched_backtick_inputs() {
        for (markdown, expected) in [
            (
                "`https://example.com\n",
                "<p>`<a href=\\\"https://example.com\\\">https://example.com</a></p>\\n",
            ),
            (
                "`www.example.com\n",
                "<p>`<a href=\\\"http://www.example.com\\\">www.example.com</a></p>\\n",
            ),
            (
                "`me@example.com\n",
                "<p>`<a href=\\\"mailto:me@example.com\\\">me@example.com</a></p>\\n",
            ),
            (
                "`https://github.com/sunday's\n",
                "<p>`<a href=\\\"https://github.com/sunday's\\\">https://github.com/sunday's</a></p>\\n",
            ),
            (
                "`https://x.y/a_(a)\n",
                "<p>`<a href=\\\"https://x.y/a_(a)\\\">https://x.y/a_(a)</a></p>\\n",
            ),
            (
                "`a+b@example.com\n",
                "<p>`<a href=\\\"mailto:a+b@example.com\\\">a+b@example.com</a></p>\\n",
            ),
        ] {
            let expected = expected.replace("\\\"", "\"").replace("\\n", "\n");
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkify_matches_goldmark_unmatched_backtick_boundaries() {
        let suffixes = [
            ("", ""),
            (".", "."),
            (")", ")"),
            ("...", "..."),
            (",", ","),
            (";", ";"),
            ("!", "!"),
            ("?", "?"),
            ("</b>", "</b>"),
            ("é", "é"),
            ("\\*", "*"),
        ];
        for (label, href) in [
            ("https://example.com", "https://example.com"),
            ("www.example.com", "http://www.example.com"),
            ("me@example.com", "mailto:me@example.com"),
        ] {
            for (input_suffix, output_suffix) in suffixes {
                let markdown = format!("`{label}{input_suffix}\n");
                let expected = format!(
                    r#"<p>`<a href="{href}">{label}</a>{output_suffix}</p>
"#
                );
                assert_eq!(render_markdown(&markdown), expected, "{markdown:?}");
            }
        }

        for (markdown, expected) in [
            (
                "`https://github.com/sunday's;\n",
                r#"<p>`<a href="https://github.com/sunday's;">https://github.com/sunday's;</a></p>
"#,
            ),
            (
                "`https://x.y/a_(a);\n",
                r#"<p>`<a href="https://x.y/a_(a);">https://x.y/a_(a);</a></p>
"#,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkify_respects_unmatched_open_bracket_boundaries() {
        let suffixes = [
            ("", ""),
            (".", "."),
            ("))", "))"),
            ("...", "..."),
            (",", ","),
            (";", ";"),
            ("!", "!"),
            ("?", "?"),
            ("</b>", "</b>"),
            ("é", "é"),
            (r"\*", "*"),
        ];
        for (input_suffix, output_suffix) in suffixes {
            let markdown = format!("[https://x.y/a_(a){input_suffix}\n");
            let expected = format!("<p>[https://x.y/a_(a){output_suffix}</p>\n");
            assert_eq!(render_markdown(&markdown), expected, "{markdown:?}");
        }

        for (markdown, expected) in [
            (
                "[label] https://x.y/a\n",
                "<p>[label] <a href=\"https://x.y/a\">https://x.y/a</a></p>\n",
            ),
            (
                r#"[label\] https://x.y/a
"#,
                "<p>[label] https://x.y/a</p>\n",
            ),
            (
                r#"\[label\] https://x.y/a
"#,
                "<p>[label] <a href=\"https://x.y/a\">https://x.y/a</a></p>\n",
            ),
            (
                "[unfinished\n\nhttps://x.y/a\n",
                "<p>[unfinished</p>\n<p><a href=\"https://x.y/a\">https://x.y/a</a></p>\n",
            ),
            (
                "`[code` https://x.y/a\n",
                "<p><code>[code</code> <a href=\"https://x.y/a\">https://x.y/a</a></p>\n",
            ),
            (
                "https://x.y/[broken https://x.y/next\n",
                "<p><a href=\"https://x.y/%5Bbroken\">https://x.y/[broken</a> <a href=\"https://x.y/next\">https://x.y/next</a></p>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkify_matches_goldmark_when_emphasis_splits_a_url() {
        let markdown = concat!(
            "_https://x.y/a_(a)\n\n",
            "_https://x.y/a_(a).\n\n",
            "_https://x.y/a_(a);\n\n",
            "_https://x.y/a_(a)\\*\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p>_<a href=\"https://x.y/a_(a)\">https://x.y/a_(a)</a></p>\n",
                "<p>_<a href=\"https://x.y/a_(a)\">https://x.y/a_(a)</a>.</p>\n",
                "<p>_<a href=\"https://x.y/a_(a);\">https://x.y/a_(a);</a></p>\n",
                "<p>_<a href=\"https://x.y/a_(a)\">https://x.y/a_(a)</a>*</p>\n",
            )
        );
    }

    #[test]
    fn linkify_matches_goldmark_entity_and_escaped_tilde_boundaries() {
        for (markdown, expected) in [
            ("&amp;https://ex.am/~x\n", "<p>&amp;https://ex.am/~x</p>\n"),
            (
                "(&amp;https://ex.am/~x\n",
                "<p>(&amp;https://ex.am/~x</p>\n",
            ),
            ("x&amp;https://ex.am/~x", "<p>x&amp;https://ex.am/~x</p>\n"),
            (
                "https://ex.am/~x&amp;\n",
                r#"<p><a href="https://ex.am/~x">https://ex.am/~x</a>&amp;</p>
"#,
            ),
            (
                "https://ex.am/~x&amp;b\n",
                r#"<p><a href="https://ex.am/~x&amp;amp;b">https://ex.am/~x&amp;amp;b</a></p>
"#,
            ),
            ("\\~https://ex.am/~x/)\n", "<p>~https://ex.am/~x/)</p>\n"),
            ("b\\~https://ex.am/~x\n", "<p>b~https://ex.am/~x</p>\n"),
            (
                "~https://ex.am/~x",
                r#"<p>~<a href="https://ex.am/~x">https://ex.am/~x</a></p>
"#,
            ),
            (
                "b~https://ex.am/~x",
                r#"<p>b~<a href="https://ex.am/~x">https://ex.am/~x</a></p>
"#,
            ),
            (
                r"\\~https://ex.am/~x",
                r#"<p>\~<a href="https://ex.am/~x">https://ex.am/~x</a></p>
"#,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkify_matches_goldmark_when_urls_contain_markdown_syntax() {
        for (markdown, expected) in [
            (
                "https://ex.am/~x[x](y)\n",
                r#"<p><a href="https://ex.am/~x%5Bx%5D(y)">https://ex.am/~x[x](y)</a></p>
"#,
            ),
            (
                "https://ex.am/~x`~`\n",
                r#"<p><a href="https://ex.am/~x%60~%60">https://ex.am/~x`~`</a></p>
"#,
            ),
            (
                "https://ex.am/~x/[x](y)`~`\n",
                r#"<p><a href="https://ex.am/~x/%5Bx%5D(y)%60~%60">https://ex.am/~x/[x](y)`~`</a></p>
"#,
            ),
            (
                "https://ex.am/~x[x](y)~~~\n",
                r#"<p><a href="https://ex.am/~x%5Bx%5D(y)">https://ex.am/~x[x](y)</a>~~~</p>
"#,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
        assert_eq!(
            render_markdown("~~~\nhttps://ex.am/~x-é\n"),
            "<pre><code>https://ex.am/~x-é\n</code></pre>\n"
        );
    }

    #[test]
    fn linkify_precedence_and_bracket_boundaries_match_goldmark() {
        for (markdown, expected) in [
            (
                "https://x.io/a``<div>日本語> ``*\n",
                "<p><a href=\"https://x.io/a%60%60\">https://x.io/a``</a><div>日本語&gt; ``*</p>\n",
            ),
            (
                "https://x.io/a`# > ~ </div>`[^n]\n",
                "<p><a href=\"https://x.io/a%60#\">https://x.io/a`#</a> &gt; ~ </div>`[^n]</p>\n",
            ),
            (
                "`# <div># <div>[^n]https://x.io/a```</div>\n",
                "<p>`# <div># <div>[^n]https://x.io/a```</div></p>\n",
            ),
            (
                "***[^n]https://x.io/a`[^n]\n\r\n# \n",
                "<p>***[^n]https://x.io/a`[^n]</p>\n<h1 id=\"heading\"></h1>\n",
            ),
            (
                "&amp;``[^n][^n]https://x.io/a[^n]\t(url)  \n",
                "<p>&amp;``[^n][^n]https://x.io/a[^n]\t(url)</p>\n",
            ),
            (
                "``<div>***![alt](/img)\r---[^n]https://x.io/a[^n]\r\n</div>\n",
                "<p>``<div>***<img src=\"/img\" alt=\"alt\">\r---[^n]https://x.io/a[^n]</p>\n</div>\n",
            ),
            (
                "日本語   ~  ![alt](/img)[x]https://x.io/a(url)`---~\n",
                "<p>日本語   ~  <img src=\"/img\" alt=\"alt\">[x]https://x.io/a(url)`---~</p>\n",
            ),
            (
                "(url)__<div>https://x.io/a*** [x]https://x.io/a![alt](/img)\n",
                "<p>(url)__<div><a href=\"https://x.io/a\">https://x.io/a</a>*** [x]https://x.io/a<img src=\"/img\" alt=\"alt\"></p>\n",
            ),
            (
                "hello---|``  \r\n\r![alt](/img)\r\nhttps://x.io/a```</div>```\n",
                "<p>hello---|``<br>\n<img src=\"/img\" alt=\"alt\">\n<a href=\"https://x.io/a%60%60%60\">https://x.io/a```</a></div>```</p>\n",
            ),
            (
                "# https://x.io/a![alt](/img)``<div></div>[^n]| ``\n\t\n",
                "<h1 id=\"httpsxioaaltimgdivdivn-\"><a href=\"https://x.io/a!%5Balt%5D(/img)%60%60\">https://x.io/a![alt](/img)``</a><div></div>[^n]| ``</h1>\n",
            ),
            (
                "[^n][x]https://x.io/a[x]``[^n]![alt](/img)\n**---hello  \n",
                "<p>[^n][x]https://x.io/a[x]``[^n]<img src=\"/img\" alt=\"alt\">\n**---hello</p>\n",
            ),
            (
                "~[x]日本語https://x.io/a- # </div><div>[x]https://x.io/a[^n]<div>&amp;\n",
                "<p>~[x]日本語https://x.io/a- # </div><div>[x]https://x.io/a[^n]<div>&amp;</p>\n",
            ),
            (
                "_``` |\n`\nhttps://x.io/a(url)_[^n][^n]\n",
                "<p>_``` |\n`\n<a href=\"https://x.io/a(url)_%5B%5En%5D%5B%5En%5D\">https://x.io/a(url)_[^n][^n]</a></p>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkify_matches_goldmark_for_entity_and_markdown_syntax_suffixes() {
        for (markdown, expected) in [
            (
                "https://x.io/a[^n]\n",
                "<p><a href=\"https://x.io/a%5B%5En%5D\">https://x.io/a[^n]</a></p>\n",
            ),
            (
                "https://x.io/a~&amp;\n",
                "<p><a href=\"https://x.io/a\">https://x.io/a</a>~&amp;</p>\n",
            ),
            (
                "https://x.io/a![alt](/img)- https://x.io/a\n",
                "<p><a href=\"https://x.io/a!%5Balt%5D(/img)-\">https://x.io/a![alt](/img)-</a> <a href=\"https://x.io/a\">https://x.io/a</a></p>\n",
            ),
            (
                "~https://x.io/a- _(url)",
                "<p>~<a href=\"https://x.io/a-\">https://x.io/a-</a> _(url)</p>\n",
            ),
            (
                "~https://x.io/a- _(url)&amp;(url)\n",
                "<p>~<a href=\"https://x.io/a-\">https://x.io/a-</a> _(url)&amp;(url)</p>\n",
            ),
            (
                "https://x.io/a _|&amp;\n",
                "<p><a href=\"https://x.io/a\">https://x.io/a</a> _|&amp;</p>\n",
            ),
            (
                "https://x.io/a  &amp;\n",
                "<p><a href=\"https://x.io/a\">https://x.io/a</a>  &amp;</p>\n",
            ),
            (
                "https://x.io/a- \r&amp;https://x.io/a\n",
                "<p><a href=\"https://x.io/a-\">https://x.io/a-</a> \r&amp;https://x.io/a</p>\n",
            ),
            (
                "https://x.io/a# \r日本語\n",
                "<p><a href=\"https://x.io/a#\">https://x.io/a#</a> \r日本語</p>\n",
            ),
            (
                "https://x.io/a\rfoo\n",
                "<p><a href=\"https://x.io/a\">https://x.io/a</a>\rfoo</p>\n",
            ),
            (
                "- [x]https://x.io/a\n",
                "<ul>\n<li><input checked=\"\" disabled=\"\" type=\"checkbox\"> <a href=\"https://x.io/a\">https://x.io/a</a></li>\n</ul>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn linkify_matches_goldmark_email_rules() {
        let markdown = concat!(
            "+foo@example.com !foo@example.com foo!bar@example.com ",
            "hello@mail+xyz.example hello+xyz@mail.example\n\n",
            "a@b.c a@b..c a@-b.c a@b-.c a@b.c- a@b.c_ a@b.123\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p>+foo@example.com !foo@example.com ",
                "<a href=\"mailto:foo!bar@example.com\">foo!bar@example.com</a> ",
                "hello@mail+xyz.example ",
                "<a href=\"mailto:hello+xyz@mail.example\">hello+xyz@mail.example</a></p>\n",
                "<p><a href=\"mailto:a@b.c\">a@b.c</a> a@b..c a@-b.c a@b-.c a@b.c- a@b.c_ ",
                "<a href=\"mailto:a@b.123\">a@b.123</a></p>\n",
            )
        );
    }

    #[test]
    fn linkified_urls_absorb_adjacent_images_inside_list_emphasis() {
        let markdown = "- [^n]![alt](/img)\r\n***https://x.io/a[x]![alt](/img)*\n";
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<ul>\n<li>[^n]<img src=\"/img\" alt=\"alt\">\n",
                "**<em><a href=\"https://x.io/a%5Bx%5D!%5Balt%5D(/img)\">",
                "https://x.io/a[x]![alt](/img)</a></em></li>\n</ul>\n",
            )
        );
    }

    #[test]
    fn linkify_matches_goldmark_url_character_and_entity_rules() {
        let markdown = concat!(
            "https://x.co/a\"b>c https://x.co/a[b] https://x.co/a{b} ",
            "https://x.co/a\\b https://x.co/a$z\n\n",
            "<b>https://example.com</b> <https://example.net> ",
            "https&#58;//entity.example.com https://plain.example.com\n\n",
            "Before &amp; https://example.com/ok\n\n",
            "https://example.com/a&amp;b\n\n",
            "https://example.com/a&#38;b\n\n",
            "https://example.com/a&amp;b https://second.example.com\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<p><a href=\"https://x.co/a%22b%3Ec\">https://x.co/a&quot;b&gt;c</a> ",
                "<a href=\"https://x.co/a%5Bb%5D\">https://x.co/a[b]</a> ",
                "<a href=\"https://x.co/a%7Bb%7D\">https://x.co/a{b}</a> ",
                "<a href=\"https://x.co/a\">https://x.co/a</a>\\b ",
                "<a href=\"https://x.co/a$z\">https://x.co/a$z</a></p>\n",
                "<p><b><a href=\"https://example.com\">https://example.com</a></b> ",
                "<a href=\"https://example.net\">https://example.net</a> ",
                "https://entity.example.com ",
                "<a href=\"https://plain.example.com\">https://plain.example.com</a></p>\n",
                "<p>Before &amp; <a href=\"https://example.com/ok\">https://example.com/ok</a></p>\n",
                "<p><a href=\"https://example.com/a&amp;amp;b\">https://example.com/a&amp;amp;b</a></p>\n",
                "<p><a href=\"https://example.com/a&amp;#38;b\">https://example.com/a&amp;#38;b</a></p>\n",
                "<p><a href=\"https://example.com/a&amp;amp;b\">https://example.com/a&amp;amp;b</a> ",
                "<a href=\"https://second.example.com\">https://second.example.com</a></p>\n",
            )
        );
    }

    #[test]
    fn tables_inside_list_items_match_goldmark_exactly() {
        let contexts = [
            ("- ", "  ", "<ul>\n<li>\n", "</li>\n</ul>\n"),
            ("1. ", "   ", "<ol>\n<li>\n", "</li>\n</ol>\n"),
            (
                "> - ",
                ">   ",
                "<blockquote>\n<ul>\n<li>\n",
                "</li>\n</ul>\n</blockquote>\n",
            ),
        ];
        let rows = [
            ("", ""),
            (
                "x | y\n",
                "<tbody>\n<tr>\n<td>x</td>\n<td>y</td>\n<td></td>\n</tr>\n</tbody>\n",
            ),
            (
                "`abc\\|d` | <tr>\n",
                "<tbody>\n<tr>\n<td><code>abc|d</code></td>\n<td><tr></td>\n<td></td>\n</tr>\n</tbody>\n",
            ),
        ];
        let table_head =
            "<table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n<th></th>\n</tr>\n</thead>\n";

        for (list_prefix, continuation_prefix, html_prefix, html_suffix) in contexts {
            for (row_source, table_body) in rows {
                let row = if row_source.is_empty() {
                    String::new()
                } else {
                    format!("{continuation_prefix}{row_source}")
                };
                let markdown =
                    format!("{list_prefix}a | b\n{continuation_prefix}-- | -- | --\n{row}");
                let expected =
                    format!("{html_prefix}{table_head}{table_body}</table>\n{html_suffix}");
                assert_eq!(render_markdown(&markdown), expected, "{markdown:?}");
            }
        }

        let leading_pipe_contexts = [
            ("- ", "  ", "<ul>\n<li>\n", "</li>\n</ul>\n"),
            ("1. ", "   ", "<ol>\n<li>\n", "</li>\n</ol>\n"),
            (
                "> - ",
                ">   ",
                "<blockquote>\n<ul>\n<li>\n",
                "</li>\n</ul>\n</blockquote>\n",
            ),
        ];
        let leading_pipe_rows = [
            ("", ""),
            (
                "x | y\n",
                "<tbody>\n<tr>\n<td>x</td>\n<td>y</td>\n</tr>\n</tbody>\n",
            ),
            (
                "`abc\\|d` | <tr>\n",
                "<tbody>\n<tr>\n<td><code>abc|d</code></td>\n<td><tr></td>\n</tr>\n</tbody>\n",
            ),
        ];
        let leading_pipe_head = "<table>\n<thead>\n<tr>\n<th>a</th>\n<th></th>\n</tr>\n</thead>\n";
        for (list_prefix, continuation_prefix, html_prefix, html_suffix) in leading_pipe_contexts {
            for (row_source, table_body) in leading_pipe_rows {
                let row = if row_source.is_empty() {
                    String::new()
                } else {
                    format!("{continuation_prefix}{row_source}")
                };
                let markdown = format!("{list_prefix}| a |\n{continuation_prefix}|--|--|\n{row}");
                let expected =
                    format!("{html_prefix}{leading_pipe_head}{table_body}</table>\n{html_suffix}");
                assert_eq!(render_markdown(&markdown), expected, "{markdown:?}");
            }
        }
    }

    #[test]
    fn quoted_list_items_preserve_table_like_pipes_exactly() {
        for (markdown, expected) in [
            (
                "> - a | b\n>   - | :-:\n",
                "<blockquote>\n<ul>\n<li>a | b\n<ul>\n<li>| :-:</li>\n</ul>\n</li>\n</ul>\n</blockquote>\n",
            ),
            (
                "> - a | b\n>   - | :-:\n>   x | y\n",
                "<blockquote>\n<ul>\n<li>a | b\n<ul>\n<li>| :-:\nx | y</li>\n</ul>\n</li>\n</ul>\n</blockquote>\n",
            ),
            (
                "> - a | b\n>   - | :-:\n>   `abc\\|d` | <tr>\n",
                "<blockquote>\n<ul>\n<li>a | b\n<ul>\n<li>| :-:\n<code>abc\\|d</code> | <tr></li>\n</ul>\n</li>\n</ul>\n</blockquote>\n",
            ),
            (
                "> a | b\n> - | :-:\n",
                "<blockquote>\n<p>a | b</p>\n<ul>\n<li>| :-:</li>\n</ul>\n</blockquote>\n",
            ),
            (
                "> a | b\n> - | :-:\n> x | y\n",
                "<blockquote>\n<p>a | b</p>\n<ul>\n<li>| :-:\nx | y</li>\n</ul>\n</blockquote>\n",
            ),
            (
                "> a | b\n> - | :-:\n> `abc\\|d` | <tr>\n",
                "<blockquote>\n<p>a | b</p>\n<ul>\n<li>| :-:\n<code>abc\\|d</code> | <tr></li>\n</ul>\n</blockquote>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn list_items_with_table_like_pipes_match_goldmark_exactly() {
        for (markdown, expected) in [
            (
                r#"- | a | b |
- |--|--|
- |x|y|
"#,
                r#"<ul>
<li>| a | b |</li>
<li>|--|--|</li>
<li>|x|y|</li>
</ul>
"#,
            ),
            (
                r#"- | a | b |
- |--|--|--|
- |x|y|
"#,
                r#"<ul>
<li>| a | b |</li>
<li>|--|--|--|</li>
<li>|x|y|</li>
</ul>
"#,
            ),
            (
                r#"> - | a | b |
> - |--|--|
> - |x|y|
"#,
                r#"<blockquote>
<ul>
<li>| a | b |</li>
<li>|--|--|</li>
<li>|x|y|</li>
</ul>
</blockquote>
"#,
            ),
            (
                r#"> - | a | b |
> - |--|--|--|
> - |x|y|
"#,
                r#"<blockquote>
<ul>
<li>| a | b |</li>
<li>|--|--|--|</li>
<li>|x|y|</li>
</ul>
</blockquote>
"#,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn list_continuations_with_mismatched_table_columns_match_goldmark_exactly() {
        for (markdown, expected) in [
            (
                r#"- |a|b|c|
  |---|---|
"#,
                r#"<ul>
<li>|a|b|c|
|---|---|</li>
</ul>
"#,
            ),
            (
                r#"- |a|b|c|
  |---|---|
  x | y
"#,
                r#"<ul>
<li>|a|b|c|
|---|---|
x | y</li>
</ul>
"#,
            ),
            (
                r#"- |a|b|c|
  |---|---|
  `abc\|d` | <tr>
"#,
                r#"<ul>
<li>|a|b|c|
|---|---|
<code>abc\|d</code> | <tr></li>
</ul>
"#,
            ),
            (
                r#"1. |a|b|c|
   |---|---|
"#,
                r#"<ol>
<li>|a|b|c|
|---|---|</li>
</ol>
"#,
            ),
            (
                r#"1. |a|b|c|
   |---|---|
   x | y
"#,
                r#"<ol>
<li>|a|b|c|
|---|---|
x | y</li>
</ol>
"#,
            ),
            (
                r#"1. |a|b|c|
   |---|---|
   `abc\|d` | <tr>
"#,
                r#"<ol>
<li>|a|b|c|
|---|---|
<code>abc\|d</code> | <tr></li>
</ol>
"#,
            ),
            (
                r#"> - |a|b|c|
>   |---|---|
"#,
                r#"<blockquote>
<ul>
<li>|a|b|c|
|---|---|</li>
</ul>
</blockquote>
"#,
            ),
            (
                r#"> - |a|b|c|
>   |---|---|
>   x | y
"#,
                r#"<blockquote>
<ul>
<li>|a|b|c|
|---|---|
x | y</li>
</ul>
</blockquote>
"#,
            ),
            (
                r#"> - |a|b|c|
>   |---|---|
>   `abc\|d` | <tr>
"#,
                r#"<blockquote>
<ul>
<li>|a|b|c|
|---|---|
<code>abc\|d</code> | <tr></li>
</ul>
</blockquote>
"#,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn mixed_heading_with_single_pipe_row_matches_goldmark_exactly() {
        assert_eq!(
            render_markdown("# |<div>- ***\n|\n"),
            "<h1 id=\"div--\">|<div>- ***</h1>\n<p>|</p>\n"
        );
    }

    #[test]
    fn empty_table_cell_source_bounds_do_not_panic() {
        for markdown in [
            "|\n|\n",
            "- |  \n  ---\n",
            "- |   \n  | --- | --- |\n",
            "- |  \n  --- | ---\n",
            "- | \n  ---\n",
        ] {
            assert!(
                std::panic::catch_unwind(|| render_markdown(markdown)).is_ok(),
                "render_markdown panicked for {markdown:?}"
            );
        }
    }

    #[test]
    fn aligned_tables_use_goldmark_styles() {
        let markdown = "| a | b | c |\n| :--- | :---: | ---: |\n| **one** | *two* | `three` |\n";
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<table>\n<thead>\n<tr>\n",
                "<th style=\"text-align:left\">a</th>\n",
                "<th style=\"text-align:center\">b</th>\n",
                "<th style=\"text-align:right\">c</th>\n",
                "</tr>\n</thead>\n<tbody>\n<tr>\n",
                "<td style=\"text-align:left\"><strong>one</strong></td>\n",
                "<td style=\"text-align:center\"><em>two</em></td>\n",
                "<td style=\"text-align:right\"><code>three</code></td>\n",
                "</tr>\n</tbody>\n</table>\n",
            )
        );
    }

    #[test]
    fn tables_match_goldmark_cell_counts_and_omit_empty_bodies() {
        let markdown = concat!(
            "| a | b |\n| --- | --- |\n| one |\n| two | extra | ignored |\n\n",
            "| only | header |\n| --- | --- |\n",
        );
        assert_eq!(
            render_markdown(markdown),
            concat!(
                "<table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n</tr>\n</thead>\n",
                "<tbody>\n<tr>\n<td>one</td>\n<td></td>\n</tr>\n",
                "<tr>\n<td>two</td>\n<td>extra</td>\n</tr>\n</tbody>\n</table>\n",
                "<table>\n<thead>\n<tr>\n<th>only</th>\n<th>header</th>\n</tr>\n</thead>\n</table>\n",
            )
        );
    }

    #[test]
    fn mismatched_goldmark_tables_keep_raw_html_and_source_offsets() {
        let markdown = concat!(
            r#"a | b
-- | --
| <tr> | x |

"#,
            r#"a
| --- | --- | --- |
x | y

"#,
            r#"a | b
- | :-:
x | y

"#,
            "# after\n",
        );
        assert_eq!(
            render_markdown(markdown),
            r###"<table>
<thead>
<tr>
<th>a</th>
<th>b</th>
</tr>
</thead>
<tbody>
<tr>
<td><tr></td>
<td>x</td>
</tr>
</tbody>
</table>
<table>
<thead>
<tr>
<th>a</th>
<th></th>
<th></th>
</tr>
</thead>
<tbody>
<tr>
<td>x</td>
<td>y</td>
<td></td>
</tr>
</tbody>
</table>
<p>a | b</p>
<ul>
<li>| :-:
x | y</li>
</ul>
<h1 id="after">after</h1>
"###
        );
    }

    #[test]
    fn quoted_tables_match_goldmark_column_counts_exactly() {
        let markdown = "> | a | b |\n> |--|--|--|\n> |x|y|\n";
        assert_eq!(
            render_markdown(markdown),
            "<blockquote>\n<table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n<th></th>\n</tr>\n</thead>\n<tbody>\n<tr>\n<td>x</td>\n<td>y</td>\n<td></td>\n</tr>\n</tbody>\n</table>\n</blockquote>\n"
        );
    }

    #[test]
    fn raw_html_blocks_do_not_become_markdown_tables() {
        let markdown = "<div>\na\n| --- | --- |\n</div>\n";
        assert_eq!(render_markdown(markdown), markdown);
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
    fn footnotes_match_the_goldmark_audit_example_exactly() {
        let markdown = "Text[^b] and[^a] and again[^b].\n\n[^a]: alpha\n[^b]: beta\n    second\n\n[^unused]: nope\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p>Text<sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup> and<sup id="fnref:2"><a href="#fn:2" class="footnote-ref" role="doc-noteref">2</a></sup> and again<sup id="fnref1:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup>.</p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>beta
second&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a>&#160;<a href="#fnref1:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
<li id="fn:2">
<p>alpha&#160;<a href="#fnref:2" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn footnote_numbers_follow_goldmarks_footnote_list_parse_order() {
        let markdown = "[^unused]: Refers to [^target].\n\nBody[^body].\n\n[^target]: Target note.\n[^body]: Body note.\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p>Body<sup id="fnref:2"><a href="#fn:2" class="footnote-ref" role="doc-noteref">2</a></sup>.</p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>Target note.&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
<li id="fn:2">
<p>Body note.&#160;<a href="#fnref:2" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn footnote_backlinks_follow_goldmarks_last_paragraph() {
        let markdown = "Body[^n].\n\n[^n]: First paragraph.\n\n    Second paragraph.\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p>Body<sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup>.</p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>First paragraph.</p>
<p>Second paragraph.&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn footnote_backlinks_follow_goldmarks_non_paragraph_child() {
        let markdown = "Body[^n].\n\n[^n]:\n    ```go\n    code\n    ```\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p>Body<sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup>.</p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<pre><code class="language-go">code
</code></pre>
&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn undefined_footnote_references_render_as_plain_text() {
        assert_eq!(render_markdown("[^missing]\n"), "<p>[^missing]</p>\n");
    }

    #[test]
    fn case_mismatched_footnote_references_render_as_plain_text() {
        for definition in [
            "hi",
            "",
            "one\n\n    two",
            "- item",
            "> quote",
            "```\n    hi\n    ```",
        ] {
            let markdown = format!("[^X]\n\n[^x]: {definition}\n");
            assert_eq!(render_markdown(&markdown), "<p>[^X]</p>\n", "{markdown:?}");
        }

        for (markdown, expected) in [
            ("[^A B]\n\n[^a b]: hi\n", "<p>[^A B]</p>\n"),
            ("[^A-B]\n\n[^a-b]: hi\n", "<p>[^A-B]</p>\n"),
            ("[^É]\n\n[^é]: hi\n", "<p>[^É]</p>\n"),
            ("[^A\\]B]\n\n[^a\\]b]: hi\n", "<p>[^A]B]</p>\n"),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn case_mismatched_references_do_not_hide_valid_definition_references() {
        let markdown = "[^X]\n\n[^x]: note[^x]\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p>[^X]</p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>note<sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup>&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn footnote_labels_preserve_source_whitespace() {
        let markdown = "[^a b] [^a  b]\n\n[^a b]: Note\n\n[^a  b]: Other\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p><sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup> <sup id="fnref:2"><a href="#fn:2" class="footnote-ref" role="doc-noteref">2</a></sup></p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>Note&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
<li id="fn:2">
<p>Other&#160;<a href="#fnref:2" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );

        let markdown = "[^a  b] [^a b]\n\n[^a  b]: Note\n\n[^a b]: Other\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p><sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup> <sup id="fnref:2"><a href="#fn:2" class="footnote-ref" role="doc-noteref">2</a></sup></p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>Note&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
<li id="fn:2">
<p>Other&#160;<a href="#fnref:2" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn case_matched_footnote_references_still_resolve() {
        assert_eq!(
            render_markdown("[^X]\n\n[^X]: note\n"),
            r###"<p><sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup></p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>note&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn unresolved_footnote_references_inside_definitions_render_as_text() {
        let markdown = "[^X]\n\n[^X]: note[^x]\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p><sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup></p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>note[^x]&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
        );
    }

    #[test]
    fn duplicate_footnote_labels_keep_the_first_definition() {
        let markdown =
            "Text[^same].\n\n[^same]: First definition.\n[^same]: Duplicate definition.\n";
        assert_eq!(
            render_markdown(markdown),
            r###"<p>Text<sup id="fnref:1"><a href="#fn:1" class="footnote-ref" role="doc-noteref">1</a></sup>.</p>
<div class="footnotes" role="doc-endnotes">
<hr>
<ol>
<li id="fn:1">
<p>First definition.&#160;<a href="#fnref:1" class="footnote-backref" role="doc-backlink">&#x21a9;&#xfe0e;</a></p>
</li>
</ol>
</div>
"###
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

    #[test]
    fn isolated_pipe_delimiters_do_not_create_empty_table_headers() {
        for (markdown, expected) in [
            ("\n\r\n|- \n", "<p>|-</p>\n"),
            (
                "\r\n---|  \n```\n",
                "<p>---|</p>\n<pre><code></code></pre>\n",
            ),
            ("\n|- \r\n</div>\n", "<p>|-</p>\n</div>\n"),
            (
                "|_\n\r---\n",
                "<table>\n<thead>\n<tr>\n<th>_</th>\n</tr>\n</thead>\n</table>\n",
            ),
            (
                "\r[^n]~_\n  \r---\n",
                "<table>\n<thead>\n<tr>\n<th>[^n]~_</th>\n</tr>\n</thead>\n</table>\n",
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn bare_cr_table_delimiters_match_goldmark() {
        for (markdown, expected) in [
            (
                "![alt](/img)(url)日本語&amp;*[x]![alt](/img)日本語\n---\r|- \n",
                r###"<table>
<thead>
<tr>
<th><img src="/img" alt="alt">(url)日本語&amp;*[x]<img src="/img" alt="alt">日本語</th>
<th></th>
</tr>
</thead>
</table>
"###,
            ),
            (
                "- ![alt](/img)[^n]https://x.io/a![alt](/img)\n\r---\r\n",
                r###"<ul>
<li>
<table>
<thead>
<tr>
<th><img src="/img" alt="alt">[^n]https://x.io/a<img src="/img" alt="alt"></th>
</tr>
</thead>
</table>
</li>
</ul>
"###,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    #[test]
    fn bare_cr_before_a_list_task_marker_matches_goldmark() {
        let markdown = "- \r  [x]hello---[x]&amp;https://x.io/a\r\n# *\n";
        assert_eq!(
            render_markdown(markdown),
            "<ul>\n<li><input checked=\"\" disabled=\"\" type=\"checkbox\"> hello---[x]&amp;https://x.io/a</li>\n</ul>\n<h1 id=\"heading\">*</h1>\n"
        );
    }

    #[test]
    fn list_heading_task_markers_match_goldmark_with_adjacent_inline_content() {
        for (markdown, expected) in [
            (
                "- # [x]|hello_``![alt](/img)hello![alt](/img) # &amp;\n",
                r###"<ul>
<li>
<h1 id="xhello-altimghelloaltimg--amp"><input checked="" disabled="" type="checkbox"> |hello_``<img src="/img" alt="alt">hello<img src="/img" alt="alt"> # &amp;</h1>
</li>
</ul>
"###,
            ),
            (
                "-  # [x]***[^n]&amp;****\n",
                r###"<ul>
<li>
<h1 id="xnamp"><input checked="" disabled="" type="checkbox"> <em><strong>[^n]&amp;</strong></em>*</h1>
</li>
</ul>
"###,
            ),
            (
                " > - # [x]![alt](/img)![alt](/img)</div>日本語|\n",
                r###"<blockquote>
<ul>
<li>
<h1 id="xaltimgaltimgdiv"><input checked="" disabled="" type="checkbox"> <img src="/img" alt="alt"><img src="/img" alt="alt"></div>日本語|</h1>
</li>
</ul>
</blockquote>
"###,
            ),
        ] {
            assert_eq!(render_markdown(markdown), expected, "{markdown:?}");
        }
    }

    fn fixture_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/site-fixture")
    }

    fn fixture_article_body(path: &Path) -> String {
        let html = fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read fixture output {}: {error}", path.display()));
        let header = "        </header>\n        ";
        let body_start = html
            .find(header)
            .unwrap_or_else(|| panic!("article header missing from {}", path.display()))
            + header.len();
        let body_end = html[body_start..]
            .find("\n\n      </article>")
            .map(|relative| body_start + relative + 1)
            .unwrap_or_else(|| panic!("article end missing from {}", path.display()));
        strip_fixture_external_link_enhancements(&html[body_start..body_end])
    }

    // Go adds external-link attributes and icons after it renders each fixture page.
    fn strip_fixture_external_link_enhancements(body: &str) -> String {
        const ICON: &str = "<svg class=\"external-link-icon\" viewBox=\"0 0 16 16\" aria-hidden=\"true\"><path d=\"M9 3h4v4M13 3 7 9M13 9v4H3V3h4\"/></svg>";
        let mut body = body.replace(ICON, "");
        while let Some(start) = body.find("<span class=\"visually-hidden\"> (") {
            let end = body[start..]
                .find("</span>")
                .map(|relative| start + relative + "</span>".len())
                .expect("external-link description must close");
            body.replace_range(start..end, "");
        }
        body.replace(
            " target=\"_blank\" rel=\"noopener noreferrer\" data-external-link-icon=\"\"",
            "",
        )
    }

    #[test]
    fn fixture_article_bodies_match_go_outputs() {
        let fixtures = fixture_root();
        let mut compared = 0;
        let mut differences = Vec::new();

        for fixture in ["markdown", "comments", "baseline", "metadata-links"] {
            let content_root = fixtures.join("inputs").join(fixture).join("content");
            let output_root = fixtures.join("outputs").join(fixture).join("writing");
            for kind in ["posts", "newsletter"] {
                let directory = content_root.join("writing").join(kind);
                let Ok(entries) = fs::read_dir(&directory) else {
                    continue;
                };
                let mut sources = entries
                    .map(|entry| entry.expect("read article directory entry").path())
                    .filter(|path| path.extension().is_some_and(|extension| extension == "md"))
                    .collect::<Vec<_>>();
                sources.sort();

                for source in sources {
                    let article = read_article(&source, "", "article").unwrap_or_else(|error| {
                        panic!("read article {}: {error}", source.display())
                    });
                    if article.published == Some(false) {
                        continue;
                    }
                    let route = if article.permalink.is_empty() {
                        source.file_stem().unwrap().to_string_lossy().into_owned()
                    } else {
                        article
                            .permalink
                            .trim_start_matches('/')
                            .trim_end_matches('/')
                            .to_owned()
                    };
                    let output = output_root.join(route).join("index.html");
                    let expected = fixture_article_body(&output);
                    compared += 1;
                    if article.body != expected {
                        let relative_output = output
                            .strip_prefix(fixtures.join("outputs"))
                            .unwrap_or(&output)
                            .display()
                            .to_string();
                        differences.push(format!("{relative_output}: body bytes differ"));
                    }
                }
            }
        }

        assert!(
            differences.is_empty(),
            "{}/{} fixture article bodies differ:\n{}",
            differences.len(),
            compared,
            differences.join("\n")
        );
        assert_eq!(compared, 81, "fixture article count changed");
    }
}
