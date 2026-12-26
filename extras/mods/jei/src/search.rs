//! JEI 26.3 search syntax parser and ingredient matcher.
//!
//! Supports JEI's prefix filters, negation (`-`), OR branches (`|`), and `"quoted phrases"`:
//! - `@mod` — mod ID or mod display name
//! - `#text` — tooltip lines
//! - `$tag` — item/fluid tag ID
//! - `%tab` — creative tab name
//! - `^color` — dominant color name
//! - `&id` — canonical resource identifier (`namespace:path`)
//! - plain text — display name or search aliases

/// Prefix selector on a single search token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchPrefix {
    /// Match display name or search aliases.
    Name,
    /// `@` — match owning mod ID or mod display name.
    ModName,
    /// `#` — match tooltip text.
    Tooltip,
    /// `$` — match tag names.
    Tag,
    /// `%` — match creative tab name.
    CreativeTab,
    /// `^` — match color name.
    Color,
    /// `&` — match resource identifier (`namespace:path`).
    ResourceId,
}

/// One parsed term inside an AND branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchTerm {
    pub prefix: SearchPrefix,
    pub negated: bool,
    pub needle: String,
}

/// Parsed JEI search query: a disjunction (`|`) of conjunctions (space-separated terms).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    /// Non-empty OR branches; an empty `branches` list matches everything.
    pub branches: Vec<Vec<SearchTerm>>,
}

/// Pre-indexed lowercase searchable text for one ingredient in JEI's list.
#[derive(Clone, Debug, Default)]
pub struct SearchEntry {
    pub display_name: String,
    pub aliases: Vec<String>,
    pub mod_id: String,
    pub mod_name: String,
    pub resource_id: String,
    pub tooltip: String,
    pub tags: Vec<String>,
    pub creative_tabs: Vec<String>,
    pub colors: Vec<String>,
}

impl SearchQuery {
    /// Parse a JEI search bar string into OR branches of AND terms.
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::default();
        }
        let mut branches = Vec::new();
        for branch_str in split_or_branches(trimmed) {
            let terms = parse_branch(branch_str);
            if !terms.is_empty() {
                branches.push(terms);
            }
        }
        Self { branches }
    }

    /// True if this query matches every ingredient.
    pub fn is_empty(&self) -> bool {
        self.branches.is_empty()
    }

    /// Test whether `entry` matches at least one OR branch (where all terms in that branch hold).
    pub fn matches(&self, entry: &SearchEntry) -> bool {
        if self.branches.is_empty() {
            return true;
        }
        self.branches
            .iter()
            .any(|branch| branch.iter().all(|term| term.matches(entry)))
    }
}

impl SearchTerm {
    fn matches(&self, entry: &SearchEntry) -> bool {
        let raw_match = match self.prefix {
            SearchPrefix::Name => {
                entry.display_name.contains(&self.needle)
                    || entry.aliases.iter().any(|a| a.contains(&self.needle))
            }
            SearchPrefix::ModName => {
                entry.mod_id.contains(&self.needle) || entry.mod_name.contains(&self.needle)
            }
            SearchPrefix::Tooltip => entry.tooltip.contains(&self.needle),
            SearchPrefix::Tag => entry.tags.iter().any(|t| t.contains(&self.needle)),
            SearchPrefix::CreativeTab => {
                entry.creative_tabs.iter().any(|c| c.contains(&self.needle))
            }
            SearchPrefix::Color => entry.colors.iter().any(|c| c.contains(&self.needle)),
            SearchPrefix::ResourceId => entry.resource_id.contains(&self.needle),
        };
        if self.negated { !raw_match } else { raw_match }
    }
}

fn split_or_branches(input: &str) -> Vec<&str> {
    let mut branches = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    for (idx, ch) in input.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '|' if !in_quotes => {
                branches.push(&input[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    branches.push(&input[start..]);
    branches
}

fn parse_branch(branch: &str) -> Vec<SearchTerm> {
    let mut terms = Vec::new();
    let mut chars = branch.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut negated = false;
        if c == '-' {
            chars.next();
            negated = true;
        }
        let prefix = match chars.peek().copied() {
            Some('@') => {
                chars.next();
                SearchPrefix::ModName
            }
            Some('#') => {
                chars.next();
                SearchPrefix::Tooltip
            }
            Some('$') => {
                chars.next();
                SearchPrefix::Tag
            }
            Some('%') => {
                chars.next();
                SearchPrefix::CreativeTab
            }
            Some('^') => {
                chars.next();
                SearchPrefix::Color
            }
            Some('&') => {
                chars.next();
                SearchPrefix::ResourceId
            }
            _ => SearchPrefix::Name,
        };
        let mut needle = String::new();
        if chars.peek() == Some(&'"') {
            chars.next();
            for ch in chars.by_ref() {
                if ch == '"' {
                    break;
                }
                needle.push(ch);
            }
        } else {
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                chars.next();
                if ch != '"' {
                    needle.push(ch);
                }
            }
        }
        let needle = needle.to_lowercase();
        if !needle.is_empty() {
            terms.push(SearchTerm {
                prefix,
                negated,
                needle,
            });
        }
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry() -> SearchEntry {
        SearchEntry {
            display_name: "oak planks".to_owned(),
            aliases: vec!["wood board".to_owned()],
            mod_id: "minecraft".to_owned(),
            mod_name: "minecraft".to_owned(),
            resource_id: "minecraft:oak_planks".to_owned(),
            tooltip: "oak planks\nbuilding block".to_owned(),
            tags: vec!["minecraft:planks".to_owned(), "c:planks".to_owned()],
            creative_tabs: vec!["building blocks".to_owned()],
            colors: vec!["brown".to_owned(), "tan".to_owned()],
        }
    }

    #[test]
    fn parses_all_prefixes_negation_quotes_and_or() {
        let entry = sample_entry();
        assert!(SearchQuery::parse("").matches(&entry));
        assert!(SearchQuery::parse("oak").matches(&entry));
        assert!(SearchQuery::parse("\"oak planks\"").matches(&entry));
        assert!(SearchQuery::parse("wood").matches(&entry)); // alias
        assert!(SearchQuery::parse("@minecraft").matches(&entry));
        assert!(!SearchQuery::parse("@create").matches(&entry));
        assert!(SearchQuery::parse("$planks").matches(&entry));
        assert!(SearchQuery::parse("#building").matches(&entry));
        assert!(SearchQuery::parse("%\"building blocks\"").matches(&entry));
        assert!(SearchQuery::parse("^brown").matches(&entry));
        assert!(SearchQuery::parse("&oak_planks").matches(&entry));
        assert!(!SearchQuery::parse("oak -planks").matches(&entry));
        assert!(SearchQuery::parse("spruce | oak").matches(&entry));
        assert!(!SearchQuery::parse("spruce | birch").matches(&entry));
    }
}
