//! The provider the fronts hold: ONE type, exported to React by wasm-bindgen and to Flutter by
//! flutter_rust_bridge from this same `impl` (this module is all its codegen reads). Each method
//! is one line onto [`Inner`], which the tests run against a service of their own.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

use crate::app;
use crate::connect::WebSocketConnect;
use crate::error::{ErrorKind, ProviderError};
use crate::http::ReqwestTransport;
use crate::inner::Inner;
use crate::session::{Session, SignInNonce};
use crate::views::{
    Family, FamilyPeople, InvitationOffer, Joined, SessionUser, SignInConfig, Todo, TodoList,
};

/// The session and the data of Family Todo, for a front.
///
/// All methods are asynchronous: a `Promise` in TypeScript, a `Future` in Dart. They fail with
/// a [`ProviderError`], whose `message` is ready to show.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Provider {
    inner: Inner<ReqwestTransport, WebSocketConnect>,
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
            inner: Inner::new(&base_url, transport, WebSocketConnect::new(&base_url)),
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

    /// Which providers (Google, Apple, Facebook) the service can sign somebody in with, and the
    /// public ids their SDKs need. Ask it before showing the sign-in.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = signInConfig))]
    pub async fn sign_in_config(&self) -> Result<SignInConfig, ProviderError> {
        self.inner.sign_in_config().await
    }

    /// A nonce for one sign-in with a provider: give the provider's SDK `hashed`, and
    /// [`Provider::sign_in_with`] the `nonce` with the ID token.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = newNonce))]
    pub fn new_nonce(&self) -> Result<SignInNonce, ProviderError> {
        crate::session::new_nonce()
    }

    /// Signs in with what a provider's SDK gave: `provider` is `google`, `apple` or `facebook`;
    /// `token` an ID token with the `nonce` it was asked with, or, without a nonce, a Facebook
    /// access token. A session as a login's; what an invitation link that waited offers comes
    /// with it (`offer` / `invitation_error` of the answer), for the person to accept or decline.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = signInWith))]
    pub async fn sign_in_with(
        &self,
        provider: String,
        token: String,
        nonce: Option<String>,
    ) -> Result<Session, ProviderError> {
        self.inner.sign_in_with(&provider, &token, nonce).await
    }

    /// An invitation link (`/i/<token>`) was opened. Nobody joins by this: the token waits (in
    /// memory). Signed in: what the link offers, to ask the person. Not signed in: nothing is
    /// answered; show the sign-in, whose session carries the offer.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = openInvitation))]
    pub async fn open_invitation(
        &self,
        token: String,
    ) -> Result<Option<InvitationOffer>, ProviderError> {
        self.inner.open_invitation(token).await
    }

    /// The person accepted the offer shown (`offer_id` of it): they join that family. Refused
    /// when the offer is no longer the link that waits (another link was opened since, or the
    /// session ended): a yes joins only what was on the screen.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = acceptInvitation))]
    pub async fn accept_invitation(&self, offer_id: String) -> Result<Joined, ProviderError> {
        self.inner.accept_invitation(&offer_id).await
    }

    /// The person declined: the link's token is forgotten; the invitation is not touched.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = declineInvitation))]
    pub fn decline_invitation(&self) {
        self.inner.decline_invitation();
    }

    /// Whether an invitation link waits: for a sign-in, or for the person's answer.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = hasPendingInvitation))]
    pub fn has_pending_invitation(&self) -> bool {
        self.inner.has_pending_invitation()
    }

    /// The user leaves a family. The service refuses the last organiser of a family, in words
    /// to show.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = leaveFamily))]
    pub async fn leave_family(&self, family_id: i64) -> Result<(), ProviderError> {
        self.inner.leave_family(family_id).await
    }

    /// A family's members, whether the user may invite, and (for an organiser) its invitations.
    pub async fn people(&self, family_id: i64) -> Result<FamilyPeople, ProviderError> {
        self.inner.people(family_id).await
    }

    /// Invites `email` into the family, as `role` (`parent` or `child`; without: Django's
    /// default). The service mails the link. The family's people after it.
    pub async fn invite(
        &self,
        family_id: i64,
        email: String,
        role: Option<String>,
    ) -> Result<FamilyPeople, ProviderError> {
        self.inner.invite(family_id, &email, role).await
    }

    /// Revokes an invitation that was not accepted. The family's people after it.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = revokeInvitation))]
    pub async fn revoke_invitation(
        &self,
        family_id: i64,
        invitation_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        self.inner.revoke_invitation(family_id, invitation_id).await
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
