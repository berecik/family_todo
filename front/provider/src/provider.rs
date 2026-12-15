//! The provider the fronts hold: ONE type, exported to React by wasm-bindgen and to Flutter by
//! flutter_rust_bridge from this same `impl`. Each method is one line onto [`Inner`], which the
//! tests run against a service of their own.

use std::future::Future;
use std::sync::Arc;

use django_orm_bridge::StoreError;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

use crate::app;
use crate::error::{ErrorKind, ProviderError};
use crate::http::{Api, ReqwestTransport, Transport};
use crate::session::{self, Session};
use crate::source::AppStore;
use crate::views::{Family, SessionUser, Todo, TodoList};

/// The session and the data of Family Todo, for a front.
///
/// All methods are asynchronous: a `Promise` in TypeScript, a `Future` in Dart. They fail with
/// a [`ProviderError`], whose `message` is ready to show.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Provider {
    inner: Inner<ReqwestTransport>,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Provider {
    /// A provider for the service at `base_url` (such as `https://todo.example/api`). The host
    /// app decides the URL; nothing here reads an environment.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn open(base_url: String) -> Result<Provider, ProviderError> {
        let transport =
            ReqwestTransport::new().map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
        Ok(Provider {
            inner: Inner::new(&base_url, transport),
        })
    }

    /// Logs in and reads the user's data. Keep `token` of the answer in the platform's secure
    /// storage and give it to [`Provider::resume`] at the next start.
    pub async fn login(
        &self,
        username: String,
        password: String,
    ) -> Result<Session, ProviderError> {
        self.inner.login(&username, &password).await
    }

    /// Continues a session with a token kept from a login. `Unauthorized` when the service no
    /// longer takes it: forget the token and show the login.
    pub async fn resume(&self, token: String) -> Result<SessionUser, ProviderError> {
        self.inner.resume(token).await
    }

    /// Reads the user's data again (what others changed).
    pub async fn refresh(&self) -> Result<SessionUser, ProviderError> {
        self.inner.refresh().await
    }

    /// Logs out here in any case; an error says the service could not be told (the token then
    /// lives until it expires).
    pub async fn logout(&self) -> Result<(), ProviderError> {
        self.inner.logout().await
    }

    /// The user's families, by name.
    pub async fn families(&self) -> Result<Vec<Family>, ProviderError> {
        self.inner.data(app::families(&self.inner.store)).await
    }

    /// The lists of a family, in Django's order, with their `open_count`.
    pub async fn lists(&self, family_id: i64) -> Result<Vec<TodoList>, ProviderError> {
        self.inner
            .data(app::lists(&self.inner.store, family_id))
            .await
    }

    /// The todos of a list, in Django's order.
    pub async fn todos(&self, list_id: i64) -> Result<Vec<Todo>, ProviderError> {
        self.inner
            .data(app::todos(&self.inner.store, list_id))
            .await
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = addTodo))]
    pub async fn add_todo(&self, list_id: i64, title: String) -> Result<Todo, ProviderError> {
        self.inner
            .data(app::add_todo(&self.inner.store, list_id, &title))
            .await
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = setTodoDone))]
    pub async fn set_todo_done(&self, todo_id: i64, done: bool) -> Result<Todo, ProviderError> {
        self.inner
            .data(app::set_todo_done(&self.inner.store, todo_id, done))
            .await
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = renameTodo))]
    pub async fn rename_todo(&self, todo_id: i64, title: String) -> Result<Todo, ProviderError> {
        self.inner
            .data(app::rename_todo(&self.inner.store, todo_id, &title))
            .await
    }

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = deleteTodo))]
    pub async fn delete_todo(&self, todo_id: i64) -> Result<(), ProviderError> {
        self.inner
            .data(app::delete_todo(&self.inner.store, todo_id))
            .await
    }
}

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
    /// nothing of it is returned.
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
                ErrorKind::Unauthorized,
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
                ErrorKind::Unauthorized,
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
