//! Remove Obsidian comments while preserving Markdown code examples.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

/// Remove `%% ... %%` comments from Markdown source.
///
/// Code spans, code blocks, and fenced-code info strings remain literal.
pub fn strip_comments(source: &str) -> Result<String, String> {
    let mut source = source.to_owned();
    loop {
        if !source.as_bytes().windows(2).any(|pair| pair == b"%%") {
            return Ok(source);
        }
        let literal = literal_mask(&source);
        let bytes = source.as_bytes();
        let start = bytes.windows(2).enumerate().find_map(|(index, pair)| {
            (pair == b"%%" && !literal[index] && !literal[index + 1]).then_some(index)
        });
        let Some(start) = start else {
            return Ok(source);
        };
        let Some(relative_end) = bytes[start + 2..].windows(2).position(|pair| pair == b"%%")
        else {
            let line = bytes[..start].iter().filter(|&&byte| byte == b'\n').count() + 1;
            return Err(format!("unclosed %% comment at body line {line}"));
        };
        let end = start + 2 + relative_end + 2;
        let mut clean = String::with_capacity(source.len() - (end - start));
        clean.push_str(&source[..start]);
        for character in source[start..end].chars() {
            if matches!(character, '\r' | '\n') {
                clean.push(character);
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
                in_code_block = true;
                if matches!(kind, CodeBlockKind::Fenced(_)) {
                    let line_end = source[range.start..]
                        .find('\n')
                        .map_or(source.len(), |offset| range.start + offset);
                    mark_range(&mut literal, range.start..line_end);
                }
            }
            Event::End(TagEnd::CodeBlock) => in_code_block = false,
            Event::Text(_) if in_code_block => mark_range(&mut literal, range),
            Event::Code(_) => mark_range(&mut literal, range),
            _ => {}
        }
    }
    literal
}

fn mark_range(mask: &mut [bool], range: std::ops::Range<usize>) {
    let start = range.start.min(mask.len());
    let end = range.end.min(mask.len());
    if start < end {
        mask[start..end].fill(true);
    }
}

#[cfg(test)]
mod tests {
    use super::strip_comments;

    #[test]
    fn strips_comments_and_keeps_code_examples() {
        let cases = [
            ("Before %%private%% after.", "Before  after."),
            ("%%one%%Visible%%two%%", "Visible"),
            ("Before\n%%private\n\ntext%%\nAfter", "Before\n\n\n\nAfter"),
            (
                "`%%literal%%` and %%private%%\n\n```go\n%%also literal%%\n```\n",
                "`%%literal%%` and \n\n```go\n%%also literal%%\n```\n",
            ),
            (
                "```%%\n%%literal%%\n```\n%%private%%",
                "```%%\n%%literal%%\n```\n",
            ),
            ("    %%literal%%\n\n%%private%%", "    %%literal%%\n\n"),
            ("A%%secret\r\ntext%%B", "A\r\nB"),
            ("é %%secret%% café", "é  café"),
        ];
        for (input, expected) in cases {
            assert_eq!(strip_comments(input).unwrap(), expected, "{input:?}");
        }
    }

    #[test]
    fn reparses_after_each_removal_and_reports_unclosed_comments() {
        assert_eq!(
            strip_comments("%%first%%\n```\n%%literal%%\n```\n%%second%%").unwrap(),
            "\n```\n%%literal%%\n```\n"
        );
        assert_eq!(
            strip_comments("First\n%%private").unwrap_err(),
            "unclosed %% comment at body line 2"
        );
    }
}
