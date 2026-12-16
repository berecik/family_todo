// Created once by django_orm_bridge. This file is yours; it is never overwritten.

use super::{Model, InvitationShared};

impl InvitationShared for Model {}

#[cfg(feature = "seaorm")]
#[sea_orm::entity::prelude::async_trait::async_trait]
impl sea_orm::ActiveModelBehavior for super::ActiveModel {
    async fn before_save<C: sea_orm::ConnectionTrait>(mut self, _db: &C, insert: bool) -> Result<Self, sea_orm::DbErr> {
        super::apply_write_defaults(&mut self, insert);
        Ok(self)
    }
}

/// `Invitation.LIFETIME` of the Django model, in days (also the database default of `expires`). Bridge 0.4
/// asks a writer for `expires` even though the database has a default, so the service computes
/// it; `api/tests/api/schema.rs` fails when this differs from Django's.
pub const LIFETIME_DAYS: i64 = 7;

/// `Invitation.is_open(now)` of the Django model: may still be accepted at `now` (pending, and
/// not expired; the end is exclusive). Written by hand on the generated `is_pending`, because
/// bridge 0.4 translates no member with a parameter and no datetime comparison; `make demo-check`
/// compares it with Django's on the same rows.
pub trait InvitationOpen: InvitationShared {
    fn is_open(&self, now: django_orm_bridge::types::DateTime) -> bool {
        self.is_pending() && now < self.expires()
    }
}

impl<T: InvitationShared> InvitationOpen for T {}

/// The rows `is_open(now)` is true of, as a condition for a query: what the service counts and
/// accepts with, written here beside `is_open` so that the two are one rule to keep
/// (`api/tests/api/invitations.rs` compares them, and Django's, at the boundary).
pub fn open_at(now: django_orm_bridge::types::DateTime) -> django_orm_bridge::Q<Model> {
    super::fields::ACCEPTED_AT.isnull(true)
        & super::fields::REVOKED_AT.isnull(true)
        & super::fields::EXPIRES.gt(now)
}
