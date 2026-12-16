// Created once by django_orm_bridge. This file is yours; it is never overwritten.

use super::{Model, TodoShared};

impl TodoShared for Model {}

#[cfg(feature = "seaorm")]
#[sea_orm::entity::prelude::async_trait::async_trait]
impl sea_orm::ActiveModelBehavior for super::ActiveModel {
    async fn before_save<C: sea_orm::ConnectionTrait>(mut self, _db: &C, insert: bool) -> Result<Self, sea_orm::DbErr> {
        super::apply_write_defaults(&mut self, insert);
        Ok(self)
    }
}

/// Why a title cannot be stored, in Django's words (`backend/todos/titles.py`, `problem`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleProblem {
    /// Nothing to show once the spaces at its ends are off, or more characters than the column takes.
    Length,
    /// A control character, wherever it stands.
    Control,
}

impl std::fmt::Display for TitleProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TitleProblem::Length => write!(
                f,
                "title: 1 to {} characters, not counting spaces at the ends",
                title_max_chars()
            ),
            TitleProblem::Control => f.write_str("title: control characters are not allowed"),
        }
    }
}

/// `Todo.title`'s `max_length`, from the generated metadata.
pub fn title_max_chars() -> usize {
    use django_orm_bridge::BridgeModel;
    Model::META
        .field("title")
        .and_then(|field| field.max_length)
        .map_or(200, |n| n as usize)
}

/// A space: what Python's `str.strip()` takes (Unicode's White_Space, and U+001C to U+001F).
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Shows nothing: zero-width, a direction mark, a soft hyphen (`titles.INVISIBLE`).
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206f}' | '\u{feff}'
    )
}

/// THE title rule of Django (`backend/todos/titles.py`: `clean`, then `problem`), written once
/// more by hand, because the bridge carries no pattern: what somebody typed as the title that is
/// stored (the spaces at its ends off), or why it cannot be one. The database keeps the same rule
/// (Django's constraints) and refuses without words; this gives a front the words before it asks.
/// `api/tests/api/schema.rs` runs this and Django's on the same titles: change both together.
pub fn clean_title(typed: &str) -> Result<String, TitleProblem> {
    let title = typed.trim_matches(is_space);
    let shows_something = title.chars().any(|c| !is_space(c) && !is_invisible(c));
    if !shows_something || title.chars().count() > title_max_chars() {
        return Err(TitleProblem::Length);
    }
    if title.chars().any(char::is_control) {
        return Err(TitleProblem::Control);
    }
    Ok(title.to_owned())
}
