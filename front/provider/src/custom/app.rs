// Created once by django_orm_bridge. This file is yours; it is never overwritten.

//! # Family Todo's own functions
//!
//! - `Data::connect`: the provider of the service at a base URL, with its account side held
//!   (`crate::account::Accounts`, `Data::hold`).
//! - Methods of `Data`, nobody's session yet: `login`, `sign_in_with`, `sign_in_config`,
//!   `new_nonce`, `decline_invitation`, `has_pending_invitation`.
//! - Methods of `DataSession`, sent with that session's token (`DataSession::token`) and
//!   `Superseded` once it is over (`crate::account`): `welcome`, `me`, `logout`,
//!   `open_invitation`, `accept_invitation`, `leave_family`, `people`, `invite`,
//!   `revoke_invitation`; and `add_todo`, `rename_todo`: a todo's title as Django's rule takes
//!   it (the generated `@shared` members of a row to insert), then the generated write.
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
use crate::generated::data::{Data, DataSession};
use crate::generated::error::{ErrorKind, ProviderError};
use crate::generated::views::{TodoChanges, TodoNew, TodoView};
use crate::http::{AppHttp, ReqwestTransport};
use crate::session::{Session, SignInNonce, SignedIn};
use crate::views::{FamilyPeople, InvitationOffer, Joined, SessionUser, SignInConfig};

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl Data {
    /// The provider of the service at `base_url` (`https://todo.example/api`): its data API
    /// (`wss://todo.example/api/ws`) and its own endpoints. The host app decides the URL;
    /// nothing here reads an environment. Outside a browser the URL must be https, or http to
    /// this machine.
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn connect(base_url: String) -> Result<Data, ProviderError> {
        #[cfg(not(target_arch = "wasm32"))]
        crate::http::no_clear_text(&base_url)
            .map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
        let transport =
            ReqwestTransport::new().map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
        let data = Data::open(crate::account::ws_url(&base_url))?;
        data.hold(Accounts::new(&base_url, AppHttp::Real(transport)))?;
        Ok(data)
    }

    /// Logs in: the token (keep it in the platform's secure storage) and its expiry. Then
    /// `start(token)`, and `welcome` on the session.
    pub async fn login(
        &self,
        username: String,
        password: String,
    ) -> Result<SignedIn, ProviderError> {
        let accounts = Accounts::of(self)?;
        let signed = crate::session::login(accounts.api(), &username, &password);
        accounts.sign_in(self, signed).await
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
        let accounts = Accounts::of(self)?;
        let signed =
            crate::session::sign_in_with(accounts.api(), &provider, &token, nonce.as_deref());
        accounts.sign_in(self, signed).await
    }

    /// Which providers (Google, Apple, Facebook) the service can sign somebody in with, and the
    /// public ids their SDKs need.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = signInConfig))]
    pub async fn sign_in_config(&self) -> Result<SignInConfig, ProviderError> {
        Accounts::of(self)?.sign_in_config().await
    }

    /// A nonce for one sign-in with a provider: give the provider's SDK `hashed`, and
    /// `sign_in_with` the `nonce` with the ID token.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = newNonce))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn new_nonce(&self) -> Result<SignInNonce, ProviderError> {
        crate::session::new_nonce()
    }

    /// The person declined: the link's token is forgotten; the invitation is not touched.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = declineInvitation))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn decline_invitation(&self) {
        if let Ok(accounts) = Accounts::of(self) {
            accounts.decline_invitation();
        }
    }

    /// Whether an invitation link waits: for a sign-in, or for the person's answer.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = hasPendingInvitation))]
    #[cfg_attr(not(target_arch = "wasm32"), flutter_rust_bridge::frb(sync))]
    pub fn has_pending_invitation(&self) -> bool {
        Accounts::of(self).is_ok_and(Accounts::has_pending_invitation)
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl DataSession {
    /// The session just started with a token: who is signed in, and what the invitation link
    /// that waited offers (ask the person; nobody has joined). Its failure to reach the
    /// service ends nothing; a token the service no longer takes ends the session.
    pub async fn welcome(&self) -> Result<Session, ProviderError> {
        Accounts::of_session(self)?.welcome(self).await
    }

    /// Who is signed in, in this session.
    pub async fn me(&self) -> Result<SessionUser, ProviderError> {
        Accounts::of_session(self)?.me(self).await
    }

    /// Tells the service this session is over (its own token); end the data root's session
    /// too. An error says the service could not be told (the token then lives until it
    /// expires).
    pub async fn logout(&self) -> Result<(), ProviderError> {
        Accounts::of_session(self)?.logout(self).await
    }

    /// An invitation link (`/i/<token>`) was opened. Nobody joins by this: the token waits (in
    /// memory). Signed in: what the link offers, to ask the person. Not signed in: nothing is
    /// answered; show the sign-in, whose `welcome` carries the offer.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = openInvitation))]
    pub async fn open_invitation(
        &self,
        token: String,
    ) -> Result<Option<InvitationOffer>, ProviderError> {
        Accounts::of_session(self)?
            .open_invitation(self, token)
            .await
    }

    /// The person accepted the offer shown (`offer_id` of it): they join that family. Refused
    /// when the offer is no longer the link that waits: a yes joins only what was on the screen.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = acceptInvitation))]
    pub async fn accept_invitation(&self, offer_id: String) -> Result<Joined, ProviderError> {
        Accounts::of_session(self)?
            .accept_invitation(self, &offer_id)
            .await
    }

    /// The user leaves a family. The service refuses the last organiser, in words to show.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = leaveFamily))]
    pub async fn leave_family(&self, family_id: i64) -> Result<(), ProviderError> {
        Accounts::of_session(self)?
            .leave_family(self, family_id)
            .await
    }

    /// A family's members, whether the user may invite, and (for an organiser) its invitations.
    pub async fn people(&self, family_id: i64) -> Result<FamilyPeople, ProviderError> {
        Accounts::of_session(self)?.people(self, family_id).await
    }

    /// Invites `email` into the family, as `role` (`parent` or `child`; without: Django's
    /// default). The service mails the link. The family's people after it.
    pub async fn invite(
        &self,
        family_id: i64,
        email: String,
        role: Option<String>,
    ) -> Result<FamilyPeople, ProviderError> {
        Accounts::of_session(self)?
            .invite(self, family_id, &email, role)
            .await
    }

    /// Revokes an invitation that was not accepted. The family's people after it.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = revokeInvitation))]
    pub async fn revoke_invitation(
        &self,
        family_id: i64,
        invitation_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        Accounts::of_session(self)?
            .revoke_invitation(self, family_id, invitation_id)
            .await
    }

    /// `Todo.objects.create(list=..., title=...)` of what somebody typed: the title as Django's
    /// rule takes it, or refused in its words before anything is sent. Everything else is
    /// Django's default, and who created it is the service's to say.
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(js_name = addTodo))]
    pub async fn add_todo(&self, list_id: i64, title: String) -> Result<TodoView, ProviderError> {
        let row = TodoNew {
            id: None,
            list_id,
            title: crate::app::title(list_id, &title)?,
            done: None,
            due: None,
            assigned_to_id: None,
            created_by_id: None,
            created: None,
            updated: None,
        };
        self.insert_todo(row).await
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
            // (the rule reads the title alone: the list a row to insert names is not asked)
            title: Some(crate::app::title(0, &title)?),
            ..Default::default()
        };
        self.update_todo(todo_id, changes).await
    }
}
