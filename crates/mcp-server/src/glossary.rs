//! The /glossary page: `docs/glossary.md` turned into HTML by a tiny converter
//! that understands only what that file uses (headings, paragraphs, a bold term
//! line followed by text, `code` and **bold**).

const SOURCE: &str = include_str!("../../../docs/glossary.md");

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Escape, then turn `code` and **bold** spans into tags.
fn inline(text: &str) -> String {
    let escaped = escape(text);
    let mut out = String::new();
    for (index, part) in escaped.split('`').enumerate() {
        if index % 2 == 1 {
            out.push_str(&format!("<code>{part}</code>"));
        } else {
            for (bold, piece) in part.split("**").enumerate() {
                if bold % 2 == 1 {
                    out.push_str(&format!("<strong>{piece}</strong>"));
                } else {
                    out.push_str(piece);
                }
            }
        }
    }
    out
}

pub fn to_html(markdown: &str) -> String {
    let mut out = String::new();
    let mut section_open = false;
    for block in markdown.split("\n\n") {
        let block = block.trim();
        if block.is_empty() {
            continue;
        }
        if let Some(title) = block.strip_prefix("# ") {
            out.push_str(&format!("<h1>{}</h1>\n", inline(title)));
        } else if let Some(title) = block.strip_prefix("## ") {
            if section_open {
                out.push_str("</section>\n");
            }
            section_open = true;
            out.push_str(&format!(
                "<section class=\"card\">\n<h2>{}</h2>\n",
                inline(title)
            ));
        } else if block.starts_with("**") {
            let mut lines = block.lines();
            let term = lines.next().unwrap_or_default().trim_matches('*');
            out.push_str(&format!("<h3>{}</h3>\n", inline(term)));
            for line in lines {
                let class = if line.starts_with("Where you see it:") {
                    " class=\"where\""
                } else {
                    ""
                };
                out.push_str(&format!("<p{class}>{}</p>\n", inline(line)));
            }
        } else {
            out.push_str(&format!(
                "<p class=\"subtle\">{}</p>\n",
                inline(&block.replace('\n', " "))
            ));
        }
    }
    if section_open {
        out.push_str("</section>\n");
    }
    out
}

/// The page template with `{{CONTENT}}` replaced by the rendered glossary.
pub fn page(template: &str) -> String {
    template.replace("{{CONTENT}}", &to_html(SOURCE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_terms_escapes_html_and_keeps_every_term() {
        let html = to_html(
            "# Title\n\nIntro `a<b`.\n\n## Group\n\n**Term**\nPlain **bold** & more.\nWhere you see it: Here.\n",
        );
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<code>a&lt;b</code>"));
        assert!(html.contains("<h3>Term</h3>"));
        assert!(html.contains("<strong>bold</strong> &amp; more."));
        assert!(html.contains("<p class=\"where\">Where you see it: Here.</p>"));
        assert!(html.ends_with("</section>\n"));
        let page = page("<main>{{CONTENT}}</main>");
        assert!(page.contains("<h3>Time report</h3>") && !page.contains("{{CONTENT}}"));
        assert!(!page.contains("DRAFT"));
    }
}
