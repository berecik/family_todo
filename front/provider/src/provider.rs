//! The provider the fronts hold: ONE type, exported to React by wasm-bindgen and to Flutter by
//! flutter_rust_bridge from this same `impl` (this module is all its codegen reads). Each method
//! is one line onto [`Inner`], which the tests run against a service of their own.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

use crate::app;
use crate::error::{ErrorKind, ProviderError};
use crate::http::ReqwestTransport;
use crate::inner::Inner;
use crate::session::Session;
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
    /// app decides the URL; nothing here reads an environment. Outside a browser (which has its
    /// own rules, and says "not secure") the URL must be https, or http to this machine.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn open(base_url: String) -> Result<Provider, ProviderError> {
        #[cfg(not(target_arch = "wasm32"))]
        crate::http::no_clear_text(&base_url)
            .map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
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
