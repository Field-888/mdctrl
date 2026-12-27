//! Titles, tags and life cycle.

use std::collections::BTreeMap;

use mdctrl_protocol::{Timestamp, Value};

/// Metadata extracted from a document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentMetadata {
    /// Normalized title.
    pub title: Option<String>,
    /// Classified tags.
    pub tags: TagSet,
    /// Editorial life cycle.
    pub lifecycle: DocumentLifecycle,
    /// Original front matter.
    pub frontmatter: BTreeMap<String, Value>,
}

/// Editorial life cycle.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DocumentLifecycle {
    /// Declared state.
    pub state: DocumentLifecycleState,
    /// Last review.
    pub reviewed_at: Option<Timestamp>,
    /// Responsible person or group.
    pub owner: Option<String>,
}

/// Editorial state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DocumentLifecycleState {
    /// Work in progress.
    Draft,
    /// Under review.
    Review,
    /// Confirmed.
    Confirmed,
    /// No longer maintained.
    Archived,
    /// Missing or not recognized.
    #[default]
    Unknown,
}

impl DocumentLifecycle {
    /// Recognizes the declared state and keeps the other values unchanged.
    pub fn normalize(
        state: Option<&str>,
        reviewed_at: Option<Timestamp>,
        owner: Option<String>,
    ) -> Self {
        let state = match state
            .map(|state| state.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("draft") => DocumentLifecycleState::Draft,
            Some("review") => DocumentLifecycleState::Review,
            Some("confirmed") => DocumentLifecycleState::Confirmed,
            Some("archived") => DocumentLifecycleState::Archived,
            _ => DocumentLifecycleState::Unknown,
        };
        Self {
            state,
            reviewed_at,
            owner,
        }
    }
}

/// At most one built-in tag and any number of custom tags.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TagSet {
    /// Built-in tag.
    pub builtin: Option<BuiltinTag>,
    /// Custom tags in lowercase kebab case, without duplicates.
    pub custom: Vec<String>,
}

/// Built-in document tag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuiltinTag {
    /// `overview`
    Overview,
    /// `design`
    Design,
    /// `guide`
    Guide,
    /// `reference`
    Reference,
    /// `operations`
    Operations,
    /// `policy`
    Policy,
    /// `release`
    Release,
    /// `note`
    Note,
}

impl BuiltinTag {
    const ALL: [Self; 8] = [
        Self::Overview,
        Self::Design,
        Self::Guide,
        Self::Reference,
        Self::Operations,
        Self::Policy,
        Self::Release,
        Self::Note,
    ];

    /// Returns the tag name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Design => "design",
            Self::Guide => "guide",
            Self::Reference => "reference",
            Self::Operations => "operations",
            Self::Policy => "policy",
            Self::Release => "release",
            Self::Note => "note",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tag| tag.as_str().eq_ignore_ascii_case(name))
    }
}

/// Result of classifying raw tags.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TagClassification {
    /// Accepted tags.
    pub tags: TagSet,
    /// Built-in tags after the first one.
    pub ignored_builtin: Vec<BuiltinTag>,
}

impl TagSet {
    /// Separates built-in from custom tags and normalizes the custom ones.
    pub fn classify(raw: &[String]) -> TagClassification {
        let mut result = TagClassification::default();
        for tag in raw {
            if let Some(builtin) = BuiltinTag::parse(tag.trim()) {
                if result.tags.builtin.is_none() {
                    result.tags.builtin = Some(builtin);
                } else {
                    result.ignored_builtin.push(builtin);
                }
                continue;
            }
            let custom = kebab_case(tag);
            let is_reserved = BuiltinTag::parse(&custom).is_some();
            if !custom.is_empty() && !is_reserved && !result.tags.custom.contains(&custom) {
                result.tags.custom.push(custom);
            }
        }
        result
    }
}

fn kebab_case(tag: &str) -> String {
    tag.to_lowercase()
        .split(|character: char| character.is_whitespace() || matches!(character, '_' | '-'))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}
