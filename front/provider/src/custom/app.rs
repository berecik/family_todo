// Created once by django_orm_bridge. This file is yours; it is never overwritten.

//! # Family Todo's own functions
//!
//! - [`Account`]: what is not data (sign-in, who am I, invitations, leaving a family): the
//!   service's endpoints, under the session rule of `crate::account`.
//! - `DataSession::add_todo`, `DataSession::rename_todo`: a todo's title as Django's rule takes
//!   it (the generated `@shared` members), then the generated write.
//! - `Data::todo_title`: that rule, asked of what somebody typed, for a form.
//!
//! What the library's comment below says of such functions holds for these.
//!

//! The application's own functions (a sign-in, an invitation: whatever is not a model's list,
//! get, count, insert, update or delete), in an `impl` of your own here.
//!
//! **A function that reads or writes the session's rows is a method of `DataSession`**, on
//! `self.store()` (a `django_orm_bridge::front::FrontPinned`), with the models as on any store:
//!
//! ```ignore
//! #[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
//! impl crate::generated::data::DataSession {
//!     #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = myLists))]
//!     pub async fn my_lists(&self) -> Result<Vec<TodoListView>, ProviderError> {
//!         let store = self.store();
//!         let lists = todo_list::Model::objects(&store).to_vec().await?;
//!         let todos = todo::Model::objects(&store).to_vec().await?;
//!         // ...
//!     }
//! }
//! ```
//!
//! A front calls it as it calls a model's operation, `data.session().myLists()`: `session()`
//! takes the session at once, so the function is that session's however much later a binding
//! starts its work, and each call on `self.store()` ends `Superseded` (nothing is sent) once
//! another user has signed in. Several calls for one answer are never of two users.
//!
//! **A function that is nobody's session yet is a method of `Data`** (a sign-in, which begins
//! one):
//!
//! ```ignore
//! #[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
//! impl crate::generated::data::Data {
//!     #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = signIn))]
//!     pub async fn sign_in(&self, name: String, password: String) -> Result<String, ProviderError> {
//!         let token = ask_the_service(&name, &password)
//!             .await
//!             .map_err(|why| ProviderError::app("invalid_credentials", why))?;
//!         self.start(Some(token.clone()));
//!         Ok(token)
//!     }
//! }
//! ```
//!
//! An `async` method of `Data` starts its work later than the front called it (a microtask
//! later in JavaScript, on another thread in Dart): `self.store()` and `self.pinned()` there
//! are of the session there is by then. Do not read the session's rows in one.
//!
//! A failure of such a function is `ProviderError::app(code, detail)`: its kind is `App`, its
//! `code` yours, and its text what `messages::app_message(code)` gives. A store's error becomes
//! a `ProviderError` with `?`.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

use crate::account::Accounts;
use crate::app::TitleCheck;
use crate::generated::data::{Data, DataSession};
use crate::generated::error::{ErrorKind, ProviderError};
use crate::generated::views::{TodoChanges, TodoNew, TodoView};
use crate::http::ReqwestTransport;
use crate::session::{Session, SignInNonce, SignedIn};
use crate::views::{FamilyPeople, InvitationOffer, Joined, SessionUser, SignInConfig};

/// Family Todo's account at its service: signing in, who am I, the invitations, leaving a
/// family. One for the life of the application, beside its one `Data`.
///
/// A call that belongs to a session takes the provider and its session (`data`,
/// `data.session()`, the session taken when the call is made): its answer is that session's,
/// and `Superseded` once the session is over. **After starting a session with a token, begin it
/// here with that token** (`begin`), in the same turn: the generated `Data` keeps its token to
/// itself, and nothing here is sent with a token that is not known to be the session's.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct Account {
    inner: Accounts<ReqwestTransport>,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Account {
    /// The account at the service at `base_url` (`https://todo.example/api`). The host app
    /// decides the URL; nothing here reads an environment. Outside a browser the URL must be
    /// https, or http to this machine.
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn open(base_url: String) -> Result<Account, ProviderError> {
        #[cfg(not(target_arch = "wasm32"))]
        crate::http::no_clear_text(&base_url)
            .map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
        let transport =
            ReqwestTransport::new().map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
        Ok(Account {
            inner: Accounts::new(&base_url, transport),
        })
    }

    /// The address of the service's data API, for `Data.open`.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = dataUrl))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn data_url(&self) -> String {
        self.inner.data_url()
    }

    /// Logs in: the token (keep it in the platform's secure storage) and its expiry. Then start
    /// the session with the token and `begin` it.
    pub async fn login(
        &self,
        username: String,
        password: String,
    ) -> Result<SignedIn, ProviderError> {
        self.inner.login(&username, &password).await
    }

    /// Which providers (Google, Apple, Facebook) the service can sign somebody in with, and the
    /// public ids their SDKs need.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = signInConfig))]
    pub async fn sign_in_config(&self) -> Result<SignInConfig, ProviderError> {
        self.inner.sign_in_config().await
    }

    /// A nonce for one sign-in with a provider: give the provider's SDK `hashed`, and
    /// `sign_in_with` the `nonce` with the ID token.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = newNonce))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn new_nonce(&self) -> Result<SignInNonce, ProviderError> {
        crate::session::new_nonce()
    }

    /// Signs in with what a provider's SDK gave: `provider` is `google`, `apple` or `facebook`;
    /// `token` an ID token with the `nonce` it was asked with, or, without a nonce, a Facebook
    /// access token. As `login`.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = signInWith))]
    pub async fn sign_in_with(
        &self,
        provider: String,
        token: String,
        nonce: Option<String>,
    ) -> Result<SignedIn, ProviderError> {
        self.inner
            .sign_in_with(&provider, &token, nonce.as_deref())
            .await
    }

    /// The session `session`, just started with `token`, is begun: who is signed in, and what
    /// the invitation link that waited offers. `Unauthorized`: the service no longer takes the
    /// token (forget it, end the session, show the sign-in).
    pub async fn begin(
        &self,
        data: &Data,
        session: &DataSession,
        token: String,
    ) -> Result<Session, ProviderError> {
        self.inner.begin(data, session, token).await
    }

    /// Who is signed in, in `session`.
    pub async fn me(
        &self,
        data: &Data,
        session: &DataSession,
    ) -> Result<SessionUser, ProviderError> {
        self.inner.me(data, session).await
    }

    /// Logs out here at once, then tells the service; an error says the service could not be
    /// told (the token then lives until it expires). End the data root's session too.
    pub async fn logout(&self, session: &DataSession) -> Result<(), ProviderError> {
        self.inner.logout(session).await
    }

    /// An invitation link (`/i/<token>`) was opened. Nobody joins by this: the token waits (in
    /// memory). Signed in: what the link offers, to ask the person. Not signed in: nothing is
    /// answered; show the sign-in, whose `begin` carries the offer.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = openInvitation))]
    pub async fn open_invitation(
        &self,
        data: &Data,
        session: &DataSession,
        token: String,
    ) -> Result<Option<InvitationOffer>, ProviderError> {
        self.inner.open_invitation(data, session, token).await
    }

    /// The person accepted the offer shown (`offer_id` of it): they join that family. Refused
    /// when the offer is no longer the link that waits: a yes joins only what was on the screen.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = acceptInvitation))]
    pub async fn accept_invitation(
        &self,
        data: &Data,
        session: &DataSession,
        offer_id: String,
    ) -> Result<Joined, ProviderError> {
        self.inner.accept_invitation(data, session, &offer_id).await
    }

    /// The person declined: the link's token is forgotten; the invitation is not touched.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = declineInvitation))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn decline_invitation(&self) {
        self.inner.decline_invitation();
    }

    /// Whether an invitation link waits: for a sign-in, or for the person's answer.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = hasPendingInvitation))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn has_pending_invitation(&self) -> bool {
        self.inner.has_pending_invitation()
    }

    /// The user leaves a family. The service refuses the last organiser, in words to show.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = leaveFamily))]
    pub async fn leave_family(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
    ) -> Result<(), ProviderError> {
        self.inner.leave_family(data, session, family_id).await
    }

    /// A family's members, whether the user may invite, and (for an organiser) its invitations.
    pub async fn people(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        self.inner.people(data, session, family_id).await
    }

    /// Invites `email` into the family, as `role` (`parent` or `child`; without: Django's
    /// default). The service mails the link. The family's people after it.
    pub async fn invite(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
        email: String,
        role: Option<String>,
    ) -> Result<FamilyPeople, ProviderError> {
        self.inner
            .invite(data, session, family_id, &email, role)
            .await
    }

    /// Revokes an invitation that was not accepted. The family's people after it.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = revokeInvitation))]
    pub async fn revoke_invitation(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
        invitation_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        self.inner
            .revoke_invitation(data, session, family_id, invitation_id)
            .await
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Data {
    /// Django's rule of a todo's title (`backend/todos/titles.py`), of what somebody typed: the
    /// title as it would be stored, and why it cannot be, in words to show. The generated
    /// `@shared` members `cleaned_title` and `title_problem`; nothing of the rule is written
    /// here or in a front.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = todoTitle))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn todo_title(typed: String) -> TitleCheck {
        crate::app::todo_title(&typed)
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl DataSession {
    /// `Todo.objects.create(list=..., title=...)` of what somebody typed: the title as Django's
    /// rule takes it, or refused in its words before anything is sent. Everything else is
    /// Django's default, and who created it is the service's to say.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = addTodo))]
    pub async fn add_todo(&self, list_id: i64, title: String) -> Result<TodoView, ProviderError> {
        let row = TodoNew {
            id: None,
            list_id,
            title: crate::app::title(&title)?,
            done: None,
            due: None,
            assigned_to_id: None,
            created_by_id: None,
            created: None,
            updated: None,
        };
        self.todo_insert(row).await
    }

    /// `todo.title = ...; todo.save(update_fields=["title"])` of what somebody typed, as
    /// `add_todo` takes a title.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = renameTodo))]
    pub async fn rename_todo(
        &self,
        todo_id: i64,
        title: String,
    ) -> Result<TodoView, ProviderError> {
        let changes = TodoChanges {
            title: Some(crate::app::title(&title)?),
            ..Default::default()
        };
        self.todo_update(todo_id, changes).await
    }
}
