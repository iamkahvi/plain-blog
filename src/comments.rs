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
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let mut in_code_block = false;

    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                if let CodeBlockKind::Fenced(_) = kind {
                    mark_fence_info(source, range.start, &mut literal);
                }
                in_code_block = true;
            }
            Event::End(TagEnd::CodeBlock) => in_code_block = false,
            Event::Text(_) if in_code_block => mark_range(&mut literal, range),
            Event::Code(_) => mark_code_span(source, range, &mut literal),
            _ => {}
        }
    }

    literal
}

fn mark_code_span(source: &str, range: std::ops::Range<usize>, literal: &mut [bool]) {
    let start = range.start.min(source.len());
    let end = range.end.min(source.len());
    if start >= end {
        return;
    }

    let raw = &source.as_bytes()[start..end];
    let opening_ticks = raw.iter().take_while(|&&byte| byte == b'`').count();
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
