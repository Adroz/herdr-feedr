//! The human's priorities list (SPEC §10.11): a markdown checklist where an
//! item may name its slug, `- [ ] {ship-v2} Ship v2`. A thread links to one
//! slug. Threads only read the list; nothing here writes it.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// One item of the list that has a slug.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Priority {
    pub slug: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Priorities {
    pub items: Vec<Priority>,
}

impl Priorities {
    /// The items with a slug, in list order. A slug is the `{slug}` token
    /// right after an item's checkbox; other lines give none.
    pub fn parse(text: &str) -> Self {
        Priorities {
            items: text.lines().filter_map(item).collect(),
        }
    }

    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("cannot read priorities list {}", path.display()))?;
        Ok(Self::parse(&text))
    }

    /// The list at `path`, or no items when there is no path or it doesn't
    /// read: the view then shows every slug as unknown, never an error.
    pub fn read_or_empty(path: Option<&Path>) -> Self {
        path.and_then(|p| Self::read(p).ok()).unwrap_or_default()
    }

    /// How a thread's link reads: `slug — text`, just `slug` for an item
    /// with no text, or `slug — unknown priority` when the list has no such
    /// item (any more).
    pub fn describe(&self, slug: &str) -> String {
        match self.text(slug) {
            Some("") => slug.to_string(),
            Some(text) => format!("{slug} — {text}"),
            None => format!("{slug} — unknown priority"),
        }
    }

    /// The text of the first item with `slug`.
    pub fn text(&self, slug: &str) -> Option<&str> {
        self.items
            .iter()
            .find(|p| p.slug == slug)
            .map(|p| p.text.as_str())
    }
}

/// `[threads] priorities_path` in config.toml.
pub fn configured_path() -> Option<PathBuf> {
    crate::config::load_threads_config(&crate::config::default_config_dir()).priorities_path
}

/// Check that `slug` is in the configured list, before a thread links to
/// it, so a thread never names a priority the list doesn't have.
pub fn check(slug: &str) -> Result<()> {
    let Some(path) = configured_path() else {
        bail!("no priorities list: set [threads] priorities_path in config.toml");
    };
    let list = Priorities::read(&path)?;
    if list.text(slug).is_none() {
        let known: Vec<&str> = list.items.iter().map(|p| p.slug.as_str()).collect();
        bail!(
            "{slug} is not a priority in {} (slugs: {})",
            path.display(),
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        );
    }
    Ok(())
}

/// `- [ ] {slug} text` → the item; anything else → None. The list marker
/// is `-`, `*`, `+` or `1.`; the box is `[ ]`, `[x]` or `[X]`.
fn item(line: &str) -> Option<Priority> {
    let rest = line.trim_start();
    let rest = match rest.split_once(' ') {
        Some((m, r)) if is_marker(m) => r.trim_start(),
        _ => return None,
    };
    let rest = ["[ ]", "[x]", "[X]"]
        .iter()
        .find_map(|b| rest.strip_prefix(b))?;
    let rest = rest.strip_prefix(char::is_whitespace)?.trim_start();
    let (slug, text) = rest.strip_prefix('{')?.split_once('}')?;
    if slug.is_empty() || slug.contains(|c: char| c.is_whitespace() || c == '{') {
        return None;
    }
    Some(Priority {
        slug: slug.to_string(),
        text: text.trim().to_string(),
    })
}

fn is_marker(m: &str) -> bool {
    matches!(m, "-" | "*" | "+")
        || m.strip_suffix('.')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slugs(text: &str) -> Vec<(String, String)> {
        Priorities::parse(text)
            .items
            .into_iter()
            .map(|p| (p.slug, p.text))
            .collect()
    }

    #[test]
    fn a_slug_is_the_brace_token_after_an_items_checkbox() {
        let list = "\
# Q1
- [ ] {ship-v2} Ship v2
  * [x] {hire}   Hire a reviewer
3. [X] {docs}
- [ ] No slug here {late}
- {no-box} Not a task
Prose {not-an-item}.
-[ ] {no-space} Squashed
- [ ] {} Empty
- [ ] {two words} Spaced
";
        assert_eq!(
            slugs(list),
            [
                ("ship-v2".into(), "Ship v2".into()),
                ("hire".into(), "Hire a reviewer".into()),
                ("docs".into(), String::new()),
            ]
        );
    }

    #[test]
    fn the_first_item_with_a_slug_gives_its_text() {
        let p = Priorities::parse("- [ ] {a} First\n- [ ] {a} Second\n");
        assert_eq!(p.text("a"), Some("First"));
        assert_eq!(p.text("b"), None);
        assert_eq!(p.describe("a"), "a — First");
        assert_eq!(p.describe("b"), "b — unknown priority");
        assert_eq!(Priorities::parse("- [ ] {c}\n").describe("c"), "c");
    }
}
