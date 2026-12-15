//! The provider over any transport: the session's life and the one place a store's error
//! becomes the fronts' error.

use std::future::Future;
use std::sync::{Arc, Mutex};

use django_orm_bridge::StoreError;

use crate::app;
use crate::error::{ErrorKind, ProviderError};
use crate::http::{Api, Transport};
use crate::session::{self, Session};
use crate::source::AppStore;
use crate::views::{FamilyPeople, Joined, Member, SessionUser, SignInConfig};

/// The provider over any transport.
pub struct Inner<T> {
    api: Arc<Api<T>>,
    pub store: AppStore<T>,
    /// The token of an invitation link opened while nobody was signed in: it waits here, in
    /// memory only, and is accepted right after the next sign-in.
    pending_invitation: Mutex<Option<String>>,
}

impl<T: Transport> Inner<T> {
    pub fn new(base_url: &str, transport: T) -> Inner<T> {
        let api = Arc::new(Api::new(base_url, transport));
        Inner {
            store: AppStore::new(api.clone()),
            api,
            pending_invitation: Mutex::new(None),
        }
    }

    /// Ends the session here: no token, no rows, at once.
    fn forget(&self) {
        self.store.start(None);
    }

    /// A store's error as the fronts see it; when the service refused the session's token, the
    /// session is over here too.
    fn failed(&self, error: StoreError) -> ProviderError {
        if self.store.end_if_refused() {
            return ProviderError::new(ErrorKind::Unauthorized, error.to_string());
        }
        error.into()
    }

    /// Runs one of the app's functions for a logged-in user. What it answers belongs to the
    /// session it began in: when that session is over by the end (a logout, another login),
    /// nothing of it is returned and the outcome is `Superseded`, which the fronts ignore.
    /// `Unauthorized` is only for the session there is now: no token, or the service refused
    /// this session's token.
    pub async fn data<V>(
        &self,
        work: impl Future<Output = Result<V, StoreError>>,
    ) -> Result<V, ProviderError> {
        if !self.api.has_token() {
            return Err(ProviderError::new(ErrorKind::Unauthorized, "not logged in"));
        }
        let generation = self.api.generation();
        let done = work.await;
        if self.api.generation() != generation {
            return Err(ProviderError::new(
                ErrorKind::Superseded,
                "the session ended while the service answered",
            ));
        }
        done.map_err(|e| self.failed(e))
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<Session, ProviderError> {
        let asked = self.store.start(None);
        let signed = session::login(&self.api, username, password).await?;
        self.begin(asked, signed).await
    }

    /// Which providers the service can sign somebody in with.
    pub async fn sign_in_config(&self) -> Result<SignInConfig, ProviderError> {
        session::config(&self.api).await
    }

    /// Signs in with what a provider's SDK gave: an ID token with the `nonce` it was asked
    /// with, or (no nonce) a Facebook access token. A session as a login's.
    pub async fn sign_in_with(
        &self,
        provider: &str,
        token: &str,
        nonce: Option<String>,
    ) -> Result<Session, ProviderError> {
        let asked = self.store.start(None);
        let signed = session::sign_in_with(&self.api, provider, token, nonce.as_deref()).await?;
        self.begin(asked, signed).await
    }

    /// The session of a login or sign-in the service accepted: the invitation link that waited
    /// is accepted first, then the user's data is read (with the family just joined).
    async fn begin(&self, asked: u64, signed: (String, String)) -> Result<Session, ProviderError> {
        let (token, expires) = signed;
        // The host gets this token only with a session of its own. When another session began
        // while the service answered (a second login), or reading the data fails, it is given
        // back rather than left valid.
        let Some(generation) = self.store.start_if(asked, Some(token.clone())) else {
            let _ = session::logout(&self.api, token).await;
            return Err(ProviderError::new(
                ErrorKind::Superseded,
                "another session began during the login",
            ));
        };
        let (joined, invitation_error) = match self.take_pending() {
            None => (None, None),
            Some(link) => match self.accept(&link).await {
                Ok(joined) => (Some(joined), None),
                Err(error) => (None, Some(error.message)),
            },
        };
        match self.data(self.store.sync()).await {
            Ok(user) => Ok(Session {
                token,
                expires,
                user,
                joined,
                invitation_error,
            }),
            Err(error) => {
                let _ = session::logout(&self.api, token).await;
                self.store.start_if(generation, None);
                Err(error)
            }
        }
    }

    fn take_pending(&self) -> Option<String> {
        let mut pending = self
            .pending_invitation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pending.take()
    }

    /// Whether an invitation link waits for a sign-in.
    pub fn has_pending_invitation(&self) -> bool {
        let pending = self
            .pending_invitation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pending.is_some()
    }

    async fn accept(&self, link_token: &str) -> Result<Joined, ProviderError> {
        let answer = self.data(self.store.accept(link_token)).await?;
        Joined::of(&answer).ok_or_else(|| {
            ProviderError::new(
                ErrorKind::Internal,
                "/invitations/accept: the answer does not read",
            )
        })
    }

    /// An invitation link was opened, with this token. Signed in: the user joins the family at
    /// once (the family, and its rows are read). Not signed in: the token waits for the next
    /// sign-in and `None` is answered; show the sign-in.
    pub async fn open_invitation(
        &self,
        link_token: String,
    ) -> Result<Option<Joined>, ProviderError> {
        if !self.api.has_token() {
            let mut pending = self
                .pending_invitation
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *pending = Some(link_token);
            return Ok(None);
        }
        let joined = self.accept(&link_token).await?;
        self.data(self.store.sync()).await?;
        Ok(Some(joined))
    }

    /// The members of a family, whether the user may invite, and (an organiser's) its
    /// invitations.
    pub async fn people(&self, family_id: i64) -> Result<FamilyPeople, ProviderError> {
        self.data(async {
            let people = self.store.people(family_id).await?;
            let unreadable = |_| {
                django_orm_bridge::StoreError::Backend("/me: a member does not read".to_owned())
            };
            let members = people
                .members
                .iter()
                .map(|m| serde_json::from_value::<Member>(m.clone()).map_err(unreadable))
                .collect::<Result<_, _>>()?;
            let invitations = if people.organiser {
                let now = crate::platform::now();
                app::invitations(&self.store, family_id, now, &people.joined).await?
            } else {
                Vec::new()
            };
            Ok(FamilyPeople {
                members,
                can_invite: people.organiser,
                invitations,
            })
        })
        .await
    }

    /// Invites `email` into the family (an organiser's); the family's people after it.
    pub async fn invite(
        &self,
        family_id: i64,
        email: &str,
        role: Option<String>,
    ) -> Result<FamilyPeople, ProviderError> {
        self.data(self.store.invite(family_id, email.trim(), role.as_deref()))
            .await?;
        self.people(family_id).await
    }

    /// Revokes an invitation that was not accepted; the family's people after it.
    pub async fn revoke_invitation(
        &self,
        family_id: i64,
        invitation_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        self.data(self.store.revoke(family_id, invitation_id))
            .await?;
        self.people(family_id).await
    }

    pub async fn resume(&self, token: String) -> Result<SessionUser, ProviderError> {
        self.store.start(Some(token));
        self.refresh().await
    }

    pub async fn refresh(&self) -> Result<SessionUser, ProviderError> {
        self.data(self.store.sync()).await
    }

    /// Forgets the session at once, then tells the service.
    pub async fn logout(&self) -> Result<(), ProviderError> {
        let token = self.api.token();
        self.forget();
        match token {
            Some(token) => session::logout(&self.api, token).await,
            None => Ok(()),
        }
    }
}
