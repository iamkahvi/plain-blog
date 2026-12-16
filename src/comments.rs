//! Remove Obsidian comments while preserving Markdown code examples.
//!
//! Parent crates must declare `pulldown-cmark = "0.13"`.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// Remove `%% ... %%` comments from Markdown source.
///
/// Code spans, code blocks, and fenced-code info strings remain literal. Each
/// removal triggers a fresh Markdown parse because comment text can change syntax.
pub fn strip_comments(source: &str) -> Result<String, String> {
    let mut source = source.to_owned();

    loop {
        let bytes = source.as_bytes();
        if !bytes.windows(2).any(|pair| pair == b"%%") {
            return Ok(source);
        }

        let literal = literal_mask(&source);
        let mut offset = 0;
        let mut start = None;

        while offset + 1 < bytes.len() {
            let Some(relative) = bytes[offset..].windows(2).position(|pair| pair == b"%%") else {
                break;
            };
            let at = offset + relative;
            if !literal[at] && !literal[at + 1] {
                start = Some(at);
                break;
            }
            offset = at + 2;
        }

        let Some(start) = start else {
            return Ok(source);
        };
        let Some(relative_end) = bytes[start + 2..].windows(2).position(|pair| pair == b"%%")
        else {
            let line = bytes[..start].iter().filter(|&&byte| byte == b'\n').count() + 1;
            return Err(format!("unclosed %% comment at body line {line}"));
        };
        let end = start + 2 + relative_end + 2;

        // Keep line breaks so comments do not join unrelated Markdown blocks.
        let mut clean = String::with_capacity(source.len() - (end - start));
        clean.push_str(&source[..start]);
        for &byte in &bytes[start..end] {
            if byte == b'\r' || byte == b'\n' {
                clean.push(byte as char);
            }
        }
        clean.push_str(&source[end..]);
        source = clean;
    }
}

fn literal_mask(source: &str) -> Vec<bool> {
    let mut literal = vec![false; source.len()];
    let mut block = vec![false; source.len()];
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let mut in_code_block = false;
    let mut in_html_block = false;
    let mut code_ranges = Vec::new();

    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                in_code_block = true;
                mark_range(&mut block, range.clone());
                if let CodeBlockKind::Fenced(_) = kind {
                    mark_fence_info(source, range.start, &mut literal);
                    mark_fence_info(source, range.start, &mut block);
                }
            }
            Event::End(TagEnd::CodeBlock) => in_code_block = false,
            Event::Start(Tag::HtmlBlock) => {
                in_html_block = true;
                mark_range(&mut block, range.clone());
            }
            Event::End(TagEnd::HtmlBlock) => in_html_block = false,
            Event::Text(_) if in_code_block => {
                mark_range(&mut literal, range.clone());
                mark_range(&mut block, range);
            }
            Event::Html(_) if in_html_block => mark_range(&mut block, range),
            Event::Code(_) => code_ranges.push(range),
            _ => {}
        }
    }

    let parser_source = goldmark_compatible_parser_source(source, &block);
    if parser_source == source {
        for range in code_ranges {
            mark_code_span(source, range, &mut literal);
        }
    } else {
        for (event, range) in Parser::new_ext(&parser_source, options).into_offset_iter() {
            if matches!(event, Event::Code(_)) {
                mark_code_span(source, range, &mut literal);
            }
        }
    }
    mark_goldmark_table_code_spans(source, &mut literal, &block, options);
    literal
}

fn goldmark_compatible_parser_source(source: &str, block: &[bool]) -> String {
    let lines = source
        .split_inclusive('\n')
        .scan(0, |offset, line| {
            let range = *offset..*offset + line.len();
            *offset += line.len();
            Some((range, line.trim_end_matches(['\r', '\n'])))
        })
        .collect::<Vec<_>>();
    let mut parser_source = source.as_bytes().to_vec();

    for index in 0..lines.len().saturating_sub(1) {
        if line_is_block(&lines[index].0, block) || line_is_block(&lines[index + 1].0, block) {
            continue;
        }
        let (header, _) = strip_table_container_prefix(lines[index].1);
        let (delimiter, prefix) = strip_table_container_prefix(lines[index + 1].1);
        if header.trim().is_empty() || starts_list_item(lines[index + 1].1) {
            continue;
        }
        let goldmark_columns = goldmark_table_delimiter_columns(delimiter);
        let goldmark_accepts = goldmark_columns
            .is_some_and(|columns| goldmark_table_cell_ranges(header).len() <= columns);
        if goldmark_accepts || !looks_like_table_delimiter(delimiter) {
            continue;
        }

        let delimiter_offset = lines[index + 1].0.start + prefix;
        for pipe in unescaped_table_pipes(delimiter) {
            parser_source[delimiter_offset + pipe] = b'x';
        }
    }

    String::from_utf8(parser_source).expect("ASCII replacements preserve UTF-8")
}

fn starts_list_item(line: &str) -> bool {
    let (_, line) = goldmark_blockquote_content(line);
    goldmark_list_item_content_start(line).is_some()
}

fn looks_like_table_delimiter(line: &str) -> bool {
    let line = line.trim();
    line.contains('|')
        && line.bytes().any(|byte| byte == b'-')
        && line
            .bytes()
            .all(|byte| byte.is_ascii_whitespace() || matches!(byte, b'-' | b'|' | b':'))
}

// Goldmark parses table cells as separate inline blocks. A multiline code span
// from pulldown-cmark can cross a table row and hide comments Goldmark exposes.
fn mark_goldmark_table_code_spans(
    source: &str,
    literal: &mut [bool],
    block: &[bool],
    options: Options,
) {
    let mut lines = Vec::new();
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let end = offset + line.len();
        lines.push((offset..end, line.trim_end_matches(['\r', '\n'])));
        offset = end;
    }

    let mut index = 0;
    while index + 1 < lines.len() {
        let (header, _) = strip_table_container_prefix(lines[index].1);
        let (delimiter, _) = strip_table_container_prefix(lines[index + 1].1);
        if starts_list_item(lines[index + 1].1) {
            index += 1;
            continue;
        }
        let Some(columns) = goldmark_table_delimiter_columns(delimiter) else {
            index += 1;
            continue;
        };
        if header.trim().is_empty()
            || goldmark_table_cell_ranges(header).len() > columns
            || line_is_block(&lines[index].0, block)
            || line_is_block(&lines[index + 1].0, block)
        {
            index += 1;
            continue;
        }

        let table_start = index;
        let mut table_end = index + 2;
        while table_end < lines.len()
            && !strip_table_container_prefix(lines[table_end].1)
                .0
                .trim()
                .is_empty()
            && !line_is_block(&lines[table_end].0, block)
            && !table_row_starts_block(lines[table_end].1)
        {
            table_end += 1;
        }

        for row in table_start..table_end {
            literal[lines[row].0.clone()].fill(false);
        }
        for row in (table_start..table_end).filter(|&row| row != table_start + 1) {
            let (content, prefix) = strip_table_container_prefix(lines[row].1);
            let cells = goldmark_table_cell_ranges(content);
            let cell_limit = if row == table_start {
                cells.len()
            } else {
                columns
            };
            for cell in cells.into_iter().take(cell_limit) {
                let cell_start = lines[row].0.start + prefix + cell.start;
                mark_table_cell_code_spans(
                    &source[cell_start..cell_start + cell.len()],
                    cell_start,
                    literal,
                    options,
                );
            }
        }
        index = table_end.max(table_start + 2);
    }
}

fn table_row_starts_block(line: &str) -> bool {
    let (_, content) = goldmark_blockquote_content(line);
    let content = content.trim_start();
    starts_list_item(line)
        || content.starts_with("```")
        || content.starts_with("~~~")
        || starts_atx_heading(content)
        || is_thematic_break(content)
        || content.starts_with("<!--")
        || content.starts_with("<?")
        || content.starts_with("<![CDATA[")
}

fn starts_atx_heading(line: &str) -> bool {
    let hashes = line.bytes().take_while(|&byte| byte == b'#').count();
    (1..=6).contains(&hashes)
        && line
            .as_bytes()
            .get(hashes)
            .is_none_or(|byte| byte.is_ascii_whitespace())
}

fn is_thematic_break(line: &str) -> bool {
    let mut marker = None;
    let mut count = 0;
    for byte in line.bytes() {
        match byte {
            b' ' | b'\t' => {}
            b'-' | b'*' | b'_' if marker.is_none_or(|previous| previous == byte) => {
                marker = Some(byte);
                count += 1;
            }
            _ => return false,
        }
    }
    count >= 3
}

fn line_is_block(line: &std::ops::Range<usize>, block: &[bool]) -> bool {
    block[line.clone()].iter().any(|&is_block| is_block)
}

fn mark_table_cell_code_spans(
    cell: &str,
    source_offset: usize,
    literal: &mut [bool],
    options: Options,
) {
    // Keep table-cell syntax inline, even when the cell starts with a block marker.
    let wrapped = format!("x{cell} x");
    let mut local_literal = vec![false; wrapped.len()];
    for (event, range) in Parser::new_ext(&wrapped, options).into_offset_iter() {
        if matches!(event, Event::Code(_)) {
            mark_code_span(&wrapped, range, &mut local_literal);
        }
    }
    for (offset, &is_literal) in local_literal[1..cell.len() + 1].iter().enumerate() {
        if is_literal {
            literal[source_offset + offset] = true;
        }
    }
}

fn strip_table_container_prefix(mut line: &str) -> (&str, usize) {
    let original = line;
    let mut position = 0;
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
            continue;
        }
        if let Some(content_start) = goldmark_list_item_content_start(remaining) {
            position += content_start;
            continue;
        }
        break;
    }
    line = &line[position..];
    (line, original.len() - line.len())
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
        if line.as_bytes().get(marker) != Some(&b'>')
            || line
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

fn goldmark_table_delimiter_columns(line: &str) -> Option<usize> {
    if !line.contains('|') {
        return None;
    }
    let cells = goldmark_table_cell_ranges(line);
    (!cells.is_empty()
        && cells
            .iter()
            .all(|cell| valid_goldmark_table_delimiter(&line[cell.clone()])))
    .then_some(cells.len())
}

fn valid_goldmark_table_delimiter(cell: &str) -> bool {
    let cell = cell.trim();
    let core = cell.strip_prefix(':').unwrap_or(cell);
    let core = core.strip_suffix(':').unwrap_or(core);
    !core.is_empty()
        && core.bytes().all(|byte| byte == b'-')
        && cell.bytes().all(|byte| matches!(byte, b'-' | b':'))
}

fn goldmark_table_cell_ranges(line: &str) -> Vec<std::ops::Range<usize>> {
    let left = line.len() - line.trim_start().len();
    let right = line.trim_end().len();
    if left >= right {
        return Vec::new();
    }
    let line = &line[left..right];
    let pipes = unescaped_table_pipes(line);
    let starts_with_pipe = pipes.first() == Some(&0);
    let ends_with_pipe = pipes.last() == Some(&(line.len() - 1));
    let start = usize::from(starts_with_pipe);
    let end = line.len() - usize::from(ends_with_pipe);
    if start > end {
        return Vec::new();
    }
    let pipes = pipes
        .into_iter()
        .filter(|&pipe| pipe >= start && pipe < end)
        .collect::<Vec<_>>();
    let mut cells = Vec::with_capacity(pipes.len() + 1);
    let mut cell_start = start;
    for pipe in pipes {
        cells.push(left + cell_start..left + pipe);
        cell_start = pipe + 1;
    }
    cells.push(left + cell_start..left + end);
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

fn mark_code_span(source: &str, range: std::ops::Range<usize>, literal: &mut [bool]) {
    let start = range.start.min(source.len());
    let end = range.end.min(source.len());
    if start >= end {
        return;
    }

    let raw = &source.as_bytes()[start..end];
    let opening_ticks = raw.iter().take_while(|&&byte| byte == b'`').count();
    let mut cursor = opening_ticks;
    while opening_ticks > 0 && cursor < raw.len() {
        if raw[cursor] != b'`' {
            cursor += 1;
            continue;
        }
        let run_start = cursor;
        while cursor < raw.len() && raw[cursor] == b'`' {
            cursor += 1;
        }
        if cursor - run_start == opening_ticks {
            mark_range(literal, start + opening_ticks..start + run_start);
            return;
        }
    }

    let closing_ticks = raw.iter().rev().take_while(|&&byte| byte == b'`').count();
    if opening_ticks > 0 && closing_ticks > 0 && opening_ticks + closing_ticks <= raw.len() {
        mark_range(literal, start + opening_ticks..end - closing_ticks);
    } else {
        // Some parser ranges omit delimiters. The full range is still literal.
        mark_range(literal, start..end);
    }
}

fn mark_fence_info(source: &str, offset: usize, literal: &mut [bool]) {
    // Parser info strings can unescape characters or decode entities, so they
    // do not always map back to a contiguous source substring. The event starts
    // on the fence opener; mark its raw source line instead.
    let offset = offset.min(source.len());
    let line_end = source[offset..]
        .find('\n')
        .map_or(source.len(), |relative| offset + relative);
    mark_range(literal, offset..line_end);
}

fn mark_range(literal: &mut [bool], range: std::ops::Range<usize>) {
    let start = range.start.min(literal.len());
    let end = range.end.min(literal.len());
    if start < end {
        literal[start..end].fill(true);
    }
}

#[cfg(test)]
mod tests {
    use super::strip_comments;

    #[test]
    fn removes_comments_and_preserves_code() {
        let cases = [
            ("inline", "Before %%private%% after.", "Before  after."),
            ("multiple", "%%one%%Visible%%two%%", "Visible"),
            ("empty", "A%%%%B", "AB"),
            (
                "multiline",
                "Before\n%%private\n\ntext%%\nAfter",
                "Before\n\n\n\nAfter",
            ),
            ("CRLF", "A%%one\r\ntwo%%B", "A\r\nB"),
            (
                "inline code",
                "`%%literal%%` and %%private%%",
                "`%%literal%%` and ",
            ),
            (
                "multiline code span",
                "``one\n%%literal%%\ntwo`` %%private%%",
                "``one\n%%literal%%\ntwo`` ",
            ),
            (
                "unclosed marker in code",
                "`%%` and %%private%%",
                "`%%` and ",
            ),
            (
                "fenced code",
                "```go\n%%literal%%\n```\n%%private%%",
                "```go\n%%literal%%\n```\n",
            ),
            (
                "fence info",
                "```%%\ncode\n```\n%%private%%",
                "```%%\ncode\n```\n",
            ),
            (
                "indented code",
                "    %%literal%%\n\n%%private%%",
                "    %%literal%%\n\n",
            ),
            (
                "nested code",
                "> ```\n> %%literal%%\n> ```\n\n- ```\n  %%also literal%%\n  ```\n\n%%private%%",
                "> ```\n> %%literal%%\n> ```\n\n- ```\n  %%also literal%%\n  ```\n\n",
            ),
            (
                "code fence inside comment",
                "%%private\n```\nstill private\n%%\n`%%literal%%`",
                "\n\n\n\n`%%literal%%`",
            ),
            (
                "comments around code",
                "%%first%%\n```\n%%literal%%\n```\n%%second%%",
                "\n```\n%%literal%%\n```\n",
            ),
        ];

        for (name, input, expected) in cases {
            assert_eq!(strip_comments(input).unwrap(), expected, "{name}");
        }
    }

    #[test]
    fn preserves_raw_fence_info_and_nested_code() {
        let cases = [
            (
                "escaped info with CRLF",
                "```lang\\%%x\r\nbody\r\n```",
                "```lang\\%%x\r\nbody\r\n```",
            ),
            (
                "escaped backtick in tilde info",
                "~~~lang\\`%%x\n%%literal%%\n~~~\n%%private%%",
                "~~~lang\\`%%x\n%%literal%%\n~~~\n",
            ),
            (
                "blockquote fence",
                "> ```lang\\%%x\r\n> %%literal%%\r\n> ```\r\n\r\n%%private%%",
                "> ```lang\\%%x\r\n> %%literal%%\r\n> ```\r\n\r\n",
            ),
            (
                "list fence with entity info",
                "- ~~~lang&#37;%%x\r\n  %%literal%%\r\n  ~~~\r\n\r\n%%private%%",
                "- ~~~lang&#37;%%x\r\n  %%literal%%\r\n  ~~~\r\n\r\n",
            ),
        ];

        for (name, input, expected) in cases {
            assert_eq!(strip_comments(input).unwrap(), expected, "{name}");
        }
    }

    #[test]
    fn preserves_multiline_code_spans_with_crlf() {
        assert_eq!(
            strip_comments("`before\r\n%%literal%%\r\nafter` %%private%%").unwrap(),
            "`before\r\n%%literal%%\r\nafter` "
        );
    }

    #[test]
    fn strips_html_comments_and_keeps_table_code() {
        let source = "<span>%%private%%</span>\n\n| sample |\n| --- |\n| `%%literal%%` |\n\n%%also private%%";
        let expected = "<span></span>\n\n| sample |\n| --- |\n| `%%literal%%` |\n\n";
        assert_eq!(strip_comments(source).unwrap(), expected);
    }

    #[test]
    fn strips_comments_in_table_links_and_nested_lists() {
        let source = "| link | code |\n| --- | --- |\n| [%%private%%](url) | `%%literal%%` |\n\n- outer [%%private%%](url)\n  - `%%literal%%` and %%secret%%";
        let expected = "| link | code |\n| --- | --- |\n| [](url) | `%%literal%%` |\n\n- outer [](url)\n  - `%%literal%%` and ";
        assert_eq!(strip_comments(source).unwrap(), expected);
    }

    #[test]
    fn goldmark_tables_split_spanning_code_spans() {
        for source in [
            "`heading\n| --- |\n%%`",
            "`heading\n-|\n%%`",
            "  `heading\n  | --- |\n  %%`",
            "> `heading\n> | --- |\n> %%`",
            "- `heading\n  | --- |\n  %%`",
            "x `heading\n| --- |\n%%`",
            "`heading\n| :---: |\n%%`",
        ] {
            let error = strip_comments(source).unwrap_err();
            assert_eq!(error, "unclosed %% comment at body line 3", "{source:?}");
        }

        for source in ["`%%\n-|\n`x", "`%%\n-|\n|`x"] {
            let error = strip_comments(source).unwrap_err();
            assert_eq!(error, "unclosed %% comment at body line 1", "{source:?}");
        }
    }

    #[test]
    fn matches_goldmark_table_cell_code_spans() {
        let cases = [
            ("x\n-|\n`\n`%%`", Ok("x\n-|\n`\n`%%`".to_owned())),
            (
                "`heading\n-|\n%%`",
                Err("unclosed %% comment at body line 3".to_owned()),
            ),
            (
                "a|b\n-|:\n`\n`%%`",
                Err("unclosed %% comment at body line 4".to_owned()),
            ),
            (
                "a|b\n-|\n`\n`%%`",
                Err("unclosed %% comment at body line 4".to_owned()),
            ),
            (
                "| heading |\n| - |\n| `%%literal%%` |",
                Ok("| heading |\n| - |\n| `%%literal%%` |".to_owned()),
            ),
            (
                "- > x\n  > |-\n  > %%secret%%\n  > `%%literal%%`\n  > x|`%%`\n\nplain %%x%%",
                Ok("- > x\n  > |-\n  > \n  > `%%literal%%`\n  > x|`%%`\n\nplain ".to_owned()),
            ),
            (
                "> `x\r\n> -|-\r\n> %%secret%%\r\n> `\r\n> | `%%` |\r\n",
                Err("unclosed %% comment at body line 5".to_owned()),
            ),
        ];

        for (source, expected) in cases {
            assert_eq!(strip_comments(source), expected, "{source:?}");
        }
    }

    #[test]
    fn leaves_sources_without_removable_markers_unchanged() {
        for source in [
            "Plain text with é and 😀.",
            "`%%literal%%`\n\n```text\n%%also literal%%\n```",
        ] {
            assert_eq!(strip_comments(source).unwrap(), source);
        }
    }

    #[test]
    fn reports_unclosed_comments_at_the_body_line() {
        for input in [
            "First\n%%private",
            "%%first%%\n%%private",
            "`%%`\n%%private",
        ] {
            let error = strip_comments(input).unwrap_err();
            assert!(
                error.contains("unclosed %% comment at body line 2"),
                "input {input:?}: {error}"
            );
        }
    }

    #[test]
    fn handles_utf8_and_reparses_after_each_removal() {
        assert_eq!(strip_comments("é %%secret%% café").unwrap(), "é  café");
        assert_eq!(
            strip_comments("%%first%%\n```\n%%literal%%\n```\n%%second%%").unwrap(),
            "\n```\n%%literal%%\n```\n"
        );
    }

    #[test]
    fn leaves_unclosed_markers_inside_code_untouched() {
        assert_eq!(
            strip_comments("`%%literal` and\n\n```\n%%also literal\n```").unwrap(),
            "`%%literal` and\n\n```\n%%also literal\n```"
        );
    }

    #[test]
    fn the_closing_marker_is_the_next_raw_marker() {
        assert_eq!(strip_comments("%%hidden `%%` %%later%%").unwrap(), "` ");
    }

    #[test]
    fn retained_line_breaks_set_later_error_lines() {
        let error = strip_comments("%%removed\n%%\n%%unclosed").unwrap_err();
        assert!(error.contains("unclosed %% comment at body line 3"));
    }
}
