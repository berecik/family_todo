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
use crate::views::{FamilyPeople, InvitationOffer, Joined, Member, SessionUser, SignInConfig};

/// The provider over any transport.
pub struct Inner<T> {
    api: Arc<Api<T>>,
    pub store: AppStore<T>,
    /// The token of an invitation link that was opened and not yet answered: it waits here, in
    /// memory only, through the sign-in and until the person accepts or declines.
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

    /// The session of a login or sign-in the service accepted. An invitation link that waited
    /// is looked at (never accepted: that is the person's to say) and the user's data is read.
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
        let (offer, invitation_error) = match self.pending() {
            None => (None, None),
            Some(link) => match self.offer(&link).await {
                Ok(offer) => (Some(offer), None),
                Err(error) => (None, Some(error.message)),
            },
        };
        match self.data(self.store.sync()).await {
            Ok(user) => Ok(Session {
                token,
                expires,
                user,
                offer,
                invitation_error,
            }),
            Err(error) => {
                let _ = session::logout(&self.api, token).await;
                self.store.start_if(generation, None);
                Err(error)
            }
        }
    }

    fn pending(&self) -> Option<String> {
        let pending = self
            .pending_invitation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pending.clone()
    }

    fn set_pending(&self, link_token: Option<String>) -> Option<String> {
        let mut pending = self
            .pending_invitation
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut *pending, link_token)
    }

    /// Whether an invitation link waits: for a sign-in, or for the person's answer.
    pub fn has_pending_invitation(&self) -> bool {
        self.pending().is_some()
    }

    /// What the link of `link_token` offers. A link that cannot be used is forgotten.
    async fn offer(&self, link_token: &str) -> Result<InvitationOffer, ProviderError> {
        let answer = match self.data(self.store.preview(link_token)).await {
            Ok(answer) => answer,
            Err(error) => {
                // unreachable or busy: the link may be good, it waits for another try
                if !matches!(error.kind, ErrorKind::Unavailable | ErrorKind::RateLimited) {
                    self.set_pending(None);
                }
                return Err(error);
            }
        };
        InvitationOffer::of(&answer).ok_or_else(|| {
            ProviderError::new(
                ErrorKind::Internal,
                "/invitations/preview: the answer does not read",
            )
        })
    }

    /// An invitation link was opened, with this token. **Nobody joins by this**: the token
    /// waits, and the answer is what to ask the person. Signed in: the offer (the family, who
    /// invited, the question); answer it with [`Inner::accept_invitation`] or
    /// [`Inner::decline_invitation`]. Not signed in: `None`; show the sign-in, whose session
    /// carries the offer.
    pub async fn open_invitation(
        &self,
        link_token: String,
    ) -> Result<Option<InvitationOffer>, ProviderError> {
        self.set_pending(Some(link_token.clone()));
        if !self.api.has_token() {
            return Ok(None);
        }
        self.offer(&link_token).await.map(Some)
    }

    /// The person said yes: the user joins the family of the link that waits, and its rows are
    /// read. The token is used up whatever the service answers.
    pub async fn accept_invitation(&self) -> Result<Joined, ProviderError> {
        let Some(link_token) = self.set_pending(None) else {
            return Err(ProviderError::refused("No invitation is waiting."));
        };
        let answer = self.data(self.store.accept(&link_token)).await?;
        let joined = Joined::of(&answer).ok_or_else(|| {
            ProviderError::new(
                ErrorKind::Internal,
                "/invitations/accept: the answer does not read",
            )
        })?;
        self.data(self.store.sync()).await?;
        Ok(joined)
    }

    /// The person said no: the token is forgotten here. The service is told nothing, and the
    /// invitation stays as it was.
    pub fn decline_invitation(&self) {
        self.set_pending(None);
    }

    /// The user leaves a family (the service refuses its last organiser, in its own words);
    /// the family's rows are gone from the store.
    pub async fn leave_family(&self, family_id: i64) -> Result<(), ProviderError> {
        self.data(self.store.leave(family_id)).await?;
        self.data(self.store.sync()).await?;
        Ok(())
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
