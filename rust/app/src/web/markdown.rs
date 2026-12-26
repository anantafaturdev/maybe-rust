//! Turns the text of a chat message into HTML. The text comes from a model, which reads names of transactions that
//! somebody else chose, so nothing in it is trusted: HTML is shown as text, only web and mail links work, and
//! pictures are not loaded from anywhere.

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

pub fn to_html(text: &str) -> String {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES;
    // Whether the open link is one that works.
    let mut links = Vec::new();
    let events = Parser::new_ext(text, options).filter_map(|event| {
        Some(match event {
            Event::Html(text) | Event::InlineHtml(text) => Event::Text(text),
            // Like in the Rails app, a new line is a new line.
            Event::SoftBreak => Event::HardBreak,
            Event::Start(Tag::Link { dest_url, .. }) => {
                let scheme = dest_url
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let works = dest_url.contains(':')
                    && matches!(scheme.as_str(), "http" | "https" | "mailto");
                links.push(works);
                if !works {
                    return None;
                }
                let mut href = String::new();
                let _ = pulldown_cmark_escape::escape_href(&mut href, &dest_url);
                Event::Html(CowStr::from(format!(
                    r#"<a href="{href}" target="_blank" rel="noopener noreferrer">"#
                )))
            }
            Event::End(TagEnd::Link) => {
                if !links.pop().unwrap_or(false) {
                    return None;
                }
                Event::Html(CowStr::from("</a>"))
            }
            // The text inside stays.
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => return None,
            other => other,
        })
    });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_from_a_model_runs() {
        let html = to_html("Hi <script>alert(1)</script> <img src=x onerror=alert(1)>");
        assert!(
            !html.contains("<script") && !html.contains("<img"),
            "{html}"
        );
        let html =
            to_html("[a](javascript:alert(1)) [b](data:text/html,x) ![c](https://evil.test/?d=1)");
        assert!(!html.contains("href") && !html.contains("evil"), "{html}");
        assert!(html.contains('a') && html.contains('c'));
    }

    #[test]
    fn usual_text() {
        assert_eq!(
            to_html("**Total**\nnext"),
            "<p><strong>Total</strong><br />\nnext</p>\n"
        );
        let html = to_html("[site](https://example.com/?a=1&b=\"2\")\n\n| a |\n|---|\n| 1 |");
        assert!(
            html.contains(r#"target="_blank" rel="noopener noreferrer">site</a>"#),
            "{html}"
        );
        assert!(
            html.contains("&amp;b=%222%22") && html.contains("<table>"),
            "{html}"
        );
    }
}
