//! The provider over any transport: the session's life and the one place a store's error
//! becomes the fronts' error.

use std::future::Future;
use std::sync::Arc;

use django_orm_bridge::StoreError;

use crate::error::{ErrorKind, ProviderError};
use crate::http::{Api, Transport};
use crate::session::{self, Session};
use crate::source::AppStore;
use crate::views::SessionUser;

/// The provider over any transport.
pub struct Inner<T> {
    api: Arc<Api<T>>,
    pub store: AppStore<T>,
}

impl<T: Transport> Inner<T> {
    pub fn new(base_url: &str, transport: T) -> Inner<T> {
        let api = Arc::new(Api::new(base_url, transport));
        Inner {
            store: AppStore::new(api.clone()),
            api,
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
        let (token, expires) = session::login(&self.api, username, password).await?;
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
        match self.data(self.store.sync()).await {
            Ok(user) => Ok(Session {
                token,
                expires,
                user,
            }),
            Err(error) => {
                let _ = session::logout(&self.api, token).await;
                self.store.start_if(generation, None);
                Err(error)
            }
        }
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
