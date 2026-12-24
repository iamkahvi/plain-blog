//! Mark external web links in rendered HTML.

use html_escape::decode_html_entities;
use lol_html::html_content::ContentType;
use lol_html::{element, end_tag, rewrite_str, RewriteStrSettings};
use url::Url;

const EXTERNAL_LINK_ICON: &str = "<svg class=\"external-link-icon\" viewBox=\"0 0 16 16\" aria-hidden=\"true\"><path d=\"M9 3h4v4M13 3 7 9M13 9v4H3V3h4\"/></svg>";

/// Mark external HTTP links and add safe new-tab attributes by default.
pub fn external_links(input: &str) -> Result<String, String> {
    if !input.contains('<') {
        return Ok(input.to_owned());
    }

    rewrite_str(
        input,
        RewriteStrSettings {
            element_content_handlers: vec![element!("a", |anchor| {
                let Some(href) = anchor.get_attribute("href") else {
                    return Ok(());
                };
                if !external_web_link(&decode_attribute_value(&href)) {
                    return Ok(());
                }

                let mut changed = false;
                let new_tab = anchor.get_attribute("target").is_none_or(|target| {
                    decode_attribute_value(&target).eq_ignore_ascii_case("_blank")
                });
                if new_tab {
                    if !anchor.has_attribute("target") {
                        anchor.set_attribute("target", "_blank")?;
                        changed = true;
                    }
                    let rel = anchor
                        .get_attribute("rel")
                        .map(|rel| decode_attribute_value(&rel))
                        .unwrap_or_default();
                    let mut rel_tokens = rel
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>();
                    let mut rel_changed = false;
                    for required in ["noopener", "noreferrer"] {
                        if !rel_tokens
                            .iter()
                            .any(|token| token.eq_ignore_ascii_case(required))
                        {
                            rel_tokens.push(required.to_owned());
                            rel_changed = true;
                        }
                    }
                    if rel_changed || !anchor.has_attribute("rel") {
                        anchor.set_attribute("rel", &rel_tokens.join(" "))?;
                        changed = true;
                    }
                }

                let add_icon = !anchor.has_attribute("data-external-link-icon");
                if add_icon {
                    anchor.set_attribute("data-external-link-icon", "")?;
                    changed = true;
                }
                if changed {
                    let start_tag = serialize_start_tag(anchor);
                    anchor.start_tag().replace(&start_tag, ContentType::Html);
                }

                if add_icon && !anchor.is_self_closing() {
                    let description = if new_tab {
                        "external link, opens in a new tab"
                    } else {
                        "external link"
                    };
                    let suffix = format!(
                    "{EXTERNAL_LINK_ICON}<span class=\"visually-hidden\"> ({description})</span>"
                );
                    anchor.on_end_tag(end_tag!(move |end| {
                        end.before(&suffix, ContentType::Html);
                        Ok(())
                    }))?;
                }
                Ok(())
            })],
            ..RewriteStrSettings::new()
        },
    )
    .map_err(|error| error.to_string())
}

fn serialize_start_tag(anchor: &lol_html::html_content::Element) -> String {
    let mut tag = format!("<{}", anchor.tag_name().to_ascii_lowercase());
    for attribute in anchor.attributes() {
        tag.push(' ');
        tag.push_str(&attribute.name());
        tag.push_str("=\"");
        tag.push_str(&escape_attribute_value(&decode_attribute_value(
            &attribute.value(),
        )));
        tag.push('"');
    }
    tag.push_str(if anchor.is_self_closing() { "/>" } else { ">" });
    tag
}

fn decode_attribute_value(value: &str) -> String {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    decode_html_entities(&normalized).into_owned()
}

fn escape_attribute_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '\'' => escaped.push_str("&#39;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&#34;"),
            '\r' => escaped.push_str("&#13;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn external_web_link(value: &str) -> bool {
    let value = value.trim();
    if value.is_empty()
        || value.bytes().any(|byte| byte <= 0x1f || byte == 0x7f)
        || !valid_percent_escapes(value)
    {
        return false;
    }

    let candidate = if value.starts_with("//") {
        format!("https:{value}")
    } else {
        value.to_owned()
    };
    Url::parse(&candidate).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some_and(|host| !host.is_empty())
    })
}

fn valid_percent_escapes(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return false;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::external_links;

    const ICON: &str = "<svg class=\"external-link-icon\" viewBox=\"0 0 16 16\" aria-hidden=\"true\"><path d=\"M9 3h4v4M13 3 7 9M13 9v4H3V3h4\"/></svg>";

    #[test]
    fn marks_external_http_and_protocol_relative_links_once() {
        let input = r#"<a href="https://example.com">web</a><a href="//example.org" target="_self">self</a><a href="/local">local</a>"#;
        let output = external_links(input).unwrap();
        assert!(output.contains(&format!(
            r#"<a href="https://example.com" target="_blank" rel="noopener noreferrer" data-external-link-icon="">web{ICON}<span class="visually-hidden"> (external link, opens in a new tab)</span></a>"#
        )));
        assert!(output.contains(&format!(
            r#"<a href="//example.org" target="_self" data-external-link-icon="">self{ICON}<span class="visually-hidden"> (external link)</span></a>"#
        )));
        assert!(output.contains(r#"<a href="/local">local</a>"#));
        assert_eq!(external_links(&output).unwrap(), output);
    }

    #[test]
    fn decodes_and_reserializes_attribute_entities_once() {
        let input = r#"<a href="https&colon;&sol;&sol;example.com/?a=1&amp;b=2">link</a>"#;
        let output = external_links(input).unwrap();
        assert!(output.contains(
            r#"<a href="https://example.com/?a=1&amp;b=2" target="_blank" rel="noopener noreferrer" data-external-link-icon="">"#
        ));
    }

    #[test]
    fn preserves_script_text_and_existing_markers() {
        let input = r#"<script>"<a href='https://hidden.example'>"</script><a href="https://example.com" data-external-link-icon="custom">link</a>"#;
        let output = external_links(input).unwrap();
        assert!(output.contains("<script>\"<a href='https://hidden.example'>\"</script>"));
        assert!(output.ends_with(
            r#"<a href="https://example.com" data-external-link-icon="custom" target="_blank" rel="noopener noreferrer">link</a>"#
        ));
    }

    #[test]
    fn rejects_invalid_and_non_http_urls() {
        let input = r#"<a href="mailto:a@example.com">mail</a><a href="https://example.com/%zz">bad</a><a href="https://[broken">ip</a>"#;
        assert_eq!(external_links(input).unwrap(), input);
    }

    #[test]
    fn leaves_plain_text_unchanged() {
        let input = "plain text &amp; Unicode: café";
        assert_eq!(external_links(input).unwrap(), input);
    }
}
