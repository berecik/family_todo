//! What is not data, under the same rule about sessions as the data: signing in, who am I, the
//! invitations, leaving a family. These are the service's own endpoints (they mail, use a link
//! once, keep a family its organiser), called with the token of the session a call belongs to.
//!
//! **The session of a call is the one it was made in** ([`DataSession`], which the front takes
//! with `data.session()` when it calls): the call is that session's however much later its work
//! starts, and an answer that comes when the session is over is dropped (`Superseded`), whatever
//! it says. So nothing of one user reaches the next one.
//!
//! **Which token is the session's** is told to [`Account::begin`]: the generated `Data` keeps
//! its session's token to itself, so the front, right after it started the session with a token
//! (`start(token)` of its data root, in the same turn), gives `begin` that session and that
//! token. A call of a session that was not begun is `Unauthorized`; a call of a session that is
//! over is `Superseded`. A token is never sent for a session it was not begun with.
//!
//! **An invitation link waits here**, in memory only, from when it was opened until the person
//! accepts or declines it (never in a front: AGENTS.md). It belongs to the session it was shown
//! in, and is forgotten when another begins; only a link opened while nobody was signed in is
//! kept through the first sign-in. Every link opened gets an offer id, and accepting names it:
//! a yes joins only the family that was on the screen.

use std::sync::{Mutex, MutexGuard};

use django_orm_bridge::front::FrontPinned;
use family_todo_models::families::family;
use serde_json::{Map, Value, json};

use crate::generated::data::{Data, DataSession};
use crate::generated::error::{ErrorKind, ProviderError};
use crate::http::{Api, Method, Transport};
use crate::session::{self, Session, SignedIn};
use crate::views::{FamilyPeople, InvitationOffer, Joined, SessionUser, SignInConfig};

/// `ProviderError::app` code: a login with a wrong user name or password.
pub const INVALID_CREDENTIALS: &str = "invalid_credentials";
/// `ProviderError::app` code: a sign-in with a provider's token that the service refused.
pub const SIGN_IN_REFUSED: &str = "sign_in_refused";
/// `ProviderError::app` code: a yes to an offer that is no longer the link that waits.
pub const NOT_THE_OFFER_SHOWN: &str = "not_the_offer_shown";

/// The generation of the session `session` belongs to (0: nobody was signed in; rows in memory
/// have none).
pub fn generation_of(session: &DataSession) -> u64 {
    match session.store() {
        FrontPinned::Session(pinned) => pinned.generation(),
        _ => 0,
    }
}

/// The account side of the service: its endpoints, the token of the session that was begun,
/// and the invitation link that waits.
pub struct Accounts<T> {
    api: Api<T>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The session begun last: its generation, its token, who it is (once asked).
    begun: Option<Begun>,
    pending: Option<Pending>,
    /// Counts the links opened: each gets an offer id of its own.
    offers: u64,
    /// Counts the sign-ins asked and the sessions begun: a sign-in answered after another was
    /// asked, or after a session was begun, is not the one to take.
    sign_ins: u64,
}

struct Begun {
    generation: u64,
    token: String,
    user: Option<SessionUser>,
}

/// A link that waits: its token, the id its offer is shown under, and the session it was opened
/// in (0: nobody was signed in).
#[derive(Clone)]
struct Pending {
    token: String,
    offer_id: String,
    generation: u64,
}

/// What a call holds of its session: its generation, its token, and the provider it is a
/// session of. Everything that awaits the service works on this, never on what is begun by then.
struct Held<'a> {
    generation: u64,
    token: String,
    data: &'a Data,
    session: &'a DataSession,
}

fn not_signed_in() -> ProviderError {
    ProviderError::new(
        ErrorKind::Unauthorized,
        "not signed in: no session was begun with a token (Account::begin)",
    )
}

fn superseded() -> ProviderError {
    ProviderError::new(
        ErrorKind::Superseded,
        "the session ended while the service answered",
    )
}

impl<T: Transport> Accounts<T> {
    pub fn new(base_url: &str, transport: T) -> Accounts<T> {
        Accounts {
            api: Api::new(base_url, transport),
            state: Mutex::new(State::default()),
        }
    }

    /// The address of the service's data API (`GET /ws`), for `Data::open`: `https` → `wss`.
    pub fn data_url(&self) -> String {
        ws_url(self.api.base_url())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The token of `session`, which must be `data`'s session now and the session begun last.
    fn held<'a>(
        &self,
        data: &'a Data,
        session: &'a DataSession,
    ) -> Result<Held<'a>, ProviderError> {
        let generation = generation_of(session);
        if generation == 0 {
            return Err(not_signed_in());
        }
        if !data.is_current(session) {
            return Err(superseded());
        }
        match &self.state().begun {
            Some(begun) if begun.generation == generation => Ok(Held {
                generation,
                token: begun.token.clone(),
                data,
                session,
            }),
            // started, and not begun here: no token is known to be this session's
            _ => Err(not_signed_in()),
        }
    }

    /// Whether `held`'s session is still the provider's session, and the one begun.
    fn still(&self, held: &Held<'_>) -> Result<(), ProviderError> {
        let begun = self
            .state()
            .begun
            .as_ref()
            .is_some_and(|b| b.generation == held.generation);
        if begun && held.data.is_current(held.session) {
            Ok(())
        } else {
            Err(superseded())
        }
    }

    /// Forgets `held`'s session, if it is still the one begun: the service refused its token.
    fn refused(&self, held: &Held<'_>) {
        let mut state = self.state();
        if state
            .begun
            .as_ref()
            .is_some_and(|b| b.generation == held.generation)
        {
            state.begun = None;
            state.pending = None;
        }
    }

    /// One request to an endpoint, with `held`'s token. An answer that comes when the session is
    /// over is dropped, whatever it says (a 401 for the old token is not the new session's).
    async fn call(
        &self,
        held: &Held<'_>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ProviderError> {
        let answer = self
            .api
            .call_as(Some(held.token.clone()), method, path, body)
            .await;
        self.still(held)?;
        match answer {
            Ok(answer) => Ok(answer.unwrap_or(Value::Null)),
            Err(failure) => {
                let error = session::failed(failure);
                if error.kind == ErrorKind::Unauthorized {
                    self.refused(held);
                }
                Err(error)
            }
        }
    }

    /// `GET /me`: who `held`'s token belongs to, kept for the session.
    async fn who(&self, held: &Held<'_>) -> Result<SessionUser, ProviderError> {
        let me = self.call(held, Method::Get, "/me", None).await?;
        let user: SessionUser = serde_json::from_value(me["user"].clone())
            .map_err(|_| ProviderError::new(ErrorKind::Internal, "/me: the user does not read"))?;
        let mut state = self.state();
        match &mut state.begun {
            Some(begun) if begun.generation == held.generation => {
                begun.user = Some(user.clone());
                Ok(user)
            }
            _ => Err(superseded()),
        }
    }

    /// Logs in: the token and its expiry. Nobody is signed in by it yet: the front starts the
    /// session with the token, then [`Accounts::begin`]. Answered after another sign-in was
    /// asked or a session was begun, it is `Superseded`, and its token is given back to the
    /// service rather than left valid.
    pub async fn login(&self, username: &str, password: &str) -> Result<SignedIn, ProviderError> {
        let ticket = self.sign_in_asked();
        let signed = session::login(&self.api, username, password).await;
        self.signed_in(ticket, signed).await
    }

    /// Signs in with what a provider's SDK gave; as [`Accounts::login`].
    pub async fn sign_in_with(
        &self,
        provider: &str,
        token: &str,
        nonce: Option<&str>,
    ) -> Result<SignedIn, ProviderError> {
        let ticket = self.sign_in_asked();
        let signed = session::sign_in_with(&self.api, provider, token, nonce).await;
        self.signed_in(ticket, signed).await
    }

    fn sign_in_asked(&self) -> u64 {
        let mut state = self.state();
        state.sign_ins += 1;
        state.sign_ins
    }

    /// A sign-in's answer, if no other sign-in was asked and no session begun since `ticket`.
    async fn signed_in(
        &self,
        ticket: u64,
        signed: Result<SignedIn, ProviderError>,
    ) -> Result<SignedIn, ProviderError> {
        let signed = signed?;
        if self.state().sign_ins == ticket {
            return Ok(signed);
        }
        let _ = session::logout(&self.api, signed.token).await;
        Err(ProviderError::new(
            ErrorKind::Superseded,
            "another sign-in was asked, or a session begun, during this one",
        ))
    }

    pub async fn sign_in_config(&self) -> Result<SignInConfig, ProviderError> {
        session::config(&self.api).await
    }

    /// The session `session` (just started with `token`) is begun: its calls here are sent with
    /// `token`. Who is signed in is asked (`Unauthorized` when the service no longer takes the
    /// token: forget it and show the sign-in), the session's data connection is opened (a
    /// service of other models says so here, `Refused`), and what the link that waited offers
    /// is looked at (never accepted: that is the person's to say). A link opened in another
    /// session is forgotten; one opened while nobody was signed in is kept through this one.
    pub async fn begin(
        &self,
        data: &Data,
        session: &DataSession,
        token: String,
    ) -> Result<Session, ProviderError> {
        let generation = generation_of(session);
        if generation == 0 {
            return Err(ProviderError::new(
                ErrorKind::Unauthorized,
                "begin: start the session with the token first",
            ));
        }
        if !data.is_current(session) {
            return Err(superseded());
        }
        let held = Held {
            generation,
            token: token.clone(),
            data,
            session,
        };
        {
            let mut state = self.state();
            if state
                .begun
                .as_ref()
                .is_some_and(|b| b.generation > generation)
            {
                return Err(superseded());
            }
            state.begun = Some(Begun {
                generation,
                token,
                user: None,
            });
            state.sign_ins += 1;
            match &mut state.pending {
                Some(pending) if pending.generation == 0 => pending.generation = generation,
                Some(pending) if pending.generation != generation => state.pending = None,
                _ => {}
            }
        }
        let user = self.who(&held).await?;
        // the session's connection: a service whose models are other ones refuses it here
        family::Model::objects(&session.store()).count().await?;
        self.still(&held)?;
        let (offer, invitation_error) = match self.pending_of(generation) {
            None => (None, None),
            Some(pending) => match self.offer(&held, &pending).await {
                Ok(offer) => (Some(offer), None),
                Err(error) if error.kind == ErrorKind::Superseded => return Err(error),
                Err(error) => (None, Some(error.message)),
            },
        };
        Ok(Session {
            user,
            offer,
            invitation_error,
        })
    }

    /// Who is signed in, in `session`: asked of the service every time (it is how a session
    /// that ended elsewhere is noticed: `Unauthorized`).
    pub async fn me(
        &self,
        data: &Data,
        session: &DataSession,
    ) -> Result<SessionUser, ProviderError> {
        let held = self.held(data, session)?;
        self.who(&held).await
    }

    /// Who is signed in, in `session`: as `begin` learnt it, else asked.
    async fn user(&self, data: &Data, session: &DataSession) -> Result<SessionUser, ProviderError> {
        let held = self.held(data, session)?;
        let known = match &self.state().begun {
            Some(begun) if begun.generation == held.generation => begun.user.clone(),
            _ => None,
        };
        match known {
            Some(user) => Ok(user),
            None => self.who(&held).await,
        }
    }

    /// Ends the session here at once (what was begun, the link that waited in it), then tells
    /// the service with the token `session` was begun with, also when the data root has ended
    /// the session already. An error says the service could not be told (the token then lives
    /// until it expires). The front ends its data root's session too.
    pub async fn logout(&self, session: &DataSession) -> Result<(), ProviderError> {
        let generation = generation_of(session);
        let token = {
            let mut state = self.state();
            let token = state
                .begun
                .take_if(|b| b.generation == generation && generation != 0)
                .map(|b| b.token);
            state.begun = None;
            state.pending = None;
            token
        };
        match token {
            Some(token) => session::logout(&self.api, token).await,
            None => Ok(()),
        }
    }

    fn pending_of(&self, generation: u64) -> Option<Pending> {
        let state = self.state();
        state.pending.clone().filter(|p| p.generation == generation)
    }

    /// Whether an invitation link waits: for a sign-in, or for the person's answer.
    pub fn has_pending_invitation(&self) -> bool {
        self.state().pending.is_some()
    }

    /// What the link that waits offers. A preview that fails, whatever the reason, forgets the
    /// link: nothing waits that was not shown. An answer that comes when another link has been
    /// opened since is dropped (`Superseded`): only the newest link is ever shown.
    async fn offer(
        &self,
        held: &Held<'_>,
        pending: &Pending,
    ) -> Result<InvitationOffer, ProviderError> {
        let body = json!({"token": pending.token});
        let answer = self
            .call(held, Method::Post, "/invitations/preview", Some(body))
            .await;
        let current = self
            .state()
            .pending
            .as_ref()
            .is_some_and(|p| p.offer_id == pending.offer_id);
        if !current {
            return Err(ProviderError::new(
                ErrorKind::Superseded,
                "another invitation link was opened, or the session ended, meanwhile",
            ));
        }
        let offer = answer.and_then(|answer| {
            InvitationOffer::of(&answer, &pending.offer_id).ok_or_else(|| {
                ProviderError::new(
                    ErrorKind::Internal,
                    "/invitations/preview: the answer does not read",
                )
            })
        });
        if offer.is_err() {
            let mut state = self.state();
            if state
                .pending
                .as_ref()
                .is_some_and(|p| p.offer_id == pending.offer_id)
            {
                state.pending = None;
            }
        }
        offer
    }

    /// An invitation link was opened, with this token. **Nobody joins by this**: the token waits
    /// (replacing a link that waited before), and the answer is what to ask the person. In a
    /// session that was begun: the offer; answer it with [`Accounts::accept_invitation`] or
    /// [`Accounts::decline_invitation`]. Nobody signed in: `None`; show the sign-in, whose
    /// `begin` carries the offer.
    pub async fn open_invitation(
        &self,
        data: &Data,
        session: &DataSession,
        link_token: String,
    ) -> Result<Option<InvitationOffer>, ProviderError> {
        let held = match self.held(data, session) {
            Ok(held) => Some(held),
            Err(error) if error.kind == ErrorKind::Unauthorized => None,
            Err(error) => return Err(error),
        };
        let pending = {
            let mut state = self.state();
            state.offers += 1;
            let pending = Pending {
                token: link_token,
                offer_id: state.offers.to_string(),
                generation: held.as_ref().map_or(0, |h| h.generation),
            };
            state.pending = Some(pending.clone());
            pending
        };
        match held {
            None => Ok(None),
            Some(held) => self.offer(&held, &pending).await.map(Some),
        }
    }

    /// The person said yes to the offer `offer_id`, in `session`: the user joins the family that
    /// was shown under it. Refused when that offer is no longer the link that waits in this
    /// session (another link was opened since, the session ended, it was answered already): a
    /// yes never joins a family other than the one it was said to. The link is used up whatever
    /// the service answers.
    pub async fn accept_invitation(
        &self,
        data: &Data,
        session: &DataSession,
        offer_id: &str,
    ) -> Result<Joined, ProviderError> {
        let held = self.held(data, session)?;
        let taken = {
            let mut state = self.state();
            let shown = state
                .pending
                .as_ref()
                .is_some_and(|p| p.offer_id == offer_id && p.generation == held.generation);
            if shown { state.pending.take() } else { None }
        };
        let Some(pending) = taken else {
            return Err(ProviderError::app(
                NOT_THE_OFFER_SHOWN,
                "the offer is no longer the link that waits",
            ));
        };
        let body = json!({"token": pending.token});
        let answer = self
            .call(&held, Method::Post, "/invitations/accept", Some(body))
            .await?;
        // the family's rows are the user's to read from the next request on
        Joined::of(&answer).ok_or_else(|| {
            ProviderError::new(
                ErrorKind::Internal,
                "/invitations/accept: the answer does not read",
            )
        })
    }

    /// The person said no: the link is forgotten here; the invitation stays as it was.
    pub fn decline_invitation(&self) {
        self.state().pending = None;
    }

    /// The user leaves a family (the service refuses its last organiser, in its own words).
    pub async fn leave_family(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
    ) -> Result<(), ProviderError> {
        let held = self.held(data, session)?;
        let path = format!("/families/{family_id}/leave");
        self.call(&held, Method::Post, &path, None).await?;
        Ok(())
    }

    /// A family's members, whether the user may invite, and (an organiser's) its invitations:
    /// rows of `session`'s store, and who is signed in.
    pub async fn people(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        let me = self.user(data, session).await?;
        crate::app::people(&session.store(), family_id, me.id, crate::platform::now()).await
    }

    /// `POST /families/{id}/invitations`: the service makes the invitation and queues its email
    /// (an organiser's). The family's people after it.
    pub async fn invite(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
        email: &str,
        role: Option<String>,
    ) -> Result<FamilyPeople, ProviderError> {
        let held = self.held(data, session)?;
        let mut body = Map::new();
        body.insert("email".to_owned(), email.trim().into());
        if let Some(role) = role {
            body.insert("role".to_owned(), role.into());
        }
        let path = format!("/families/{family_id}/invitations");
        self.call(&held, Method::Post, &path, Some(Value::Object(body)))
            .await?;
        self.people(data, session, family_id).await
    }

    /// Revokes an invitation that was not accepted; the family's people after it.
    pub async fn revoke_invitation(
        &self,
        data: &Data,
        session: &DataSession,
        family_id: i64,
        invitation_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        let held = self.held(data, session)?;
        let path = format!("/families/{family_id}/invitations/{invitation_id}");
        self.call(&held, Method::Delete, &path, None).await?;
        self.people(data, session, family_id).await
    }
}

/// `http://host/path` → `ws://host/path/ws`, `https` → `wss`.
pub fn ws_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let address = match base.split_once("://") {
        Some(("https", rest)) => format!("wss://{rest}"),
        Some(("http", rest)) => format!("ws://{rest}"),
        _ => base.to_owned(),
    };
    format!("{address}/ws")
}

/// The service's base address of a data API's address: `wss://host/path/ws` →
/// `https://host/path`.
pub fn http_url(data_url: &str) -> String {
    let base = data_url.trim_end_matches('/');
    let base = base.strip_suffix("/ws").unwrap_or(base);
    match base.split_once("://") {
        Some(("wss", rest)) => format!("https://{rest}"),
        Some(("ws", rest)) => format!("http://{rest}"),
        _ => base.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_api_is_ws_beside_the_services_address() {
        assert_eq!(
            ws_url("https://example.org/api"),
            "wss://example.org/api/ws"
        );
        assert_eq!(ws_url("http://127.0.0.1:8088/"), "ws://127.0.0.1:8088/ws");
        assert_eq!(
            http_url("wss://example.org/api/ws"),
            "https://example.org/api"
        );
        assert_eq!(http_url("ws://127.0.0.1:8088/ws"), "http://127.0.0.1:8088");
    }
}
