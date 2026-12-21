//! HTML building blocks shared by every page: escaping, the page shell, help terms and the
//! three-part error page (research D2, FR-020, FR-026). Every dynamic value goes through
//! [`esc`] or [`PlainText`]; nothing here builds markup from stored text.

use std::fmt;

use super::{assets, glossary};

/// `text` with `& < > " '` escaped, safe in element content and in quoted attribute values.
pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Text that renders only escaped, however it looks: markup, `javascript:` and `<script>` stay
/// literal. Use for every operator- or agent-supplied string.
#[derive(Debug, Clone, Copy)]
pub struct PlainText<'a>(pub &'a str);

impl fmt::Display for PlainText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&esc(self.0))
    }
}

/// What the shell needs to know about the page it wraps.
#[derive(Debug, Clone, Copy)]
pub struct Shell<'a> {
    pub title: &'a str,
    /// `live` or `final`.
    pub mode: &'a str,
    pub version: u64,
    /// The session secret as 64 hex characters (the only place it appears, FR-028).
    pub session: &'a str,
}

/// The whole document around `body` (already-built, already-escaped markup).
pub fn page(shell: &Shell<'_>, body: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\" data-mode=\"{mode}\" data-version=\"{version}\">\n\
         <head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"actrader-session\" content=\"{session}\">\n\
         <title>{title}</title>\n\
         <link rel=\"stylesheet\" href=\"{css}\">\n\
         <script src=\"{js}\" defer></script>\n\
         </head>\n<body>\n{body}</body>\n</html>\n",
        mode = esc(shell.mode),
        version = shell.version,
        session = esc(shell.session),
        title = esc(shell.title),
        css = assets::css_path(),
        js = assets::js_path(),
    )
}

/// A term with its plain-language help: focusable, described by a tooltip, readable without
/// scripts. `label` is what the page shows; `term` must exist in the glossary.
pub fn help_term(term: &str, label: &str) -> String {
    let Some(text) = glossary::lookup(term) else {
        debug_assert!(false, "no glossary entry for {term}");
        return esc(label);
    };
    format!(
        "<span class=\"term\" tabindex=\"0\" aria-describedby=\"help-{id}\">{label}</span>\
         <span role=\"tooltip\" id=\"help-{id}\" class=\"help\">{text}</span>",
        id = esc(term),
        label = esc(label),
        text = esc(text),
    )
}

/// An error page that says what happened, that nothing was changed, what to do, and links home
/// (FR-026).
pub fn error_page(shell: &Shell<'_>, what_happened: &str, what_to_do: &str) -> String {
    let body = format!(
        "<main class=\"error\">\n<h1>{title}</h1>\n\
         <p data-field=\"what-happened\">{what}</p>\n\
         <p data-field=\"nothing-changed\">Nothing was changed.</p>\n\
         <p data-field=\"what-to-do\">{todo}</p>\n\
         <p><a href=\"/\">Back to the Instance</a></p>\n</main>\n",
        title = esc(shell.title),
        what = esc(what_happened),
        todo = esc(what_to_do),
    );
    page(shell, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "ab12";

    fn shell() -> Shell<'static> {
        Shell {
            title: "actrader — BTC/USDT 1h",
            mode: "live",
            version: 7,
            session: SECRET,
        }
    }

    #[test]
    fn esc_escapes_the_five_characters() {
        assert_eq!(esc("a&b<c>d\"e'f"), "a&amp;b&lt;c&gt;d&quot;e&#39;f");
        assert_eq!(esc("plain"), "plain");
    }

    #[test]
    fn plain_text_stays_literal() {
        for hostile in [
            "<script>alert(1)</script>",
            "javascript:alert(1)",
            "<img src=x onerror=alert(1)>",
            "\"><b>",
        ] {
            let rendered = PlainText(hostile).to_string();
            assert!(!rendered.contains('<'), "{rendered}");
            assert!(!rendered.contains('"'), "{rendered}");
            assert_eq!(rendered, esc(hostile));
        }
        assert_eq!(
            PlainText("javascript:alert(1)").to_string(),
            "javascript:alert(1)"
        );
    }

    #[test]
    fn the_shell_carries_session_mode_version_and_only_own_assets() {
        let html = page(&shell(), "<main></main>\n");
        assert!(html.contains("<meta name=\"actrader-session\" content=\"ab12\">"));
        assert!(html.contains("<html lang=\"en\" data-mode=\"live\" data-version=\"7\">"));
        assert!(html.contains(&format!("href=\"{}\"", assets::css_path())));
        assert!(html.contains(&format!("src=\"{}\"", assets::js_path())));
        assert!(!html.contains("http://") && !html.contains("https://"));
        assert!(!html.contains("//cdn"));
        assert!(!html.contains("<style") && !html.contains(" onclick="));
    }

    #[test]
    fn the_title_is_escaped_in_the_shell() {
        let mut s = shell();
        s.title = "<script>x</script>";
        let html = page(&s, "");
        assert!(!html.contains("<script>x"));
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt;"));
    }

    #[test]
    fn help_terms_are_focusable_and_described() {
        let html = help_term("stop", "stop");
        assert!(html.contains("tabindex=\"0\""));
        assert!(html.contains("aria-describedby=\"help-stop\""));
        assert!(html.contains("role=\"tooltip\" id=\"help-stop\""));
        assert!(html.contains(&esc(glossary::lookup("stop").unwrap())));
    }

    #[test]
    fn the_error_page_has_the_three_parts_and_a_link_home() {
        let html = error_page(&shell(), "<b>No such record</b>", "Pick one from the list.");
        assert!(html.contains("&lt;b&gt;No such record&lt;/b&gt;"));
        assert!(html.contains("Nothing was changed."));
        assert!(html.contains("Pick one from the list."));
        assert!(html.contains("<a href=\"/\">"));
    }
}
