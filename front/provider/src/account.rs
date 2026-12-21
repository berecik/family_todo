//! What is not data, under the same rule about sessions as the data: signing in, who am I, the
//! invitations, leaving a family. These are the service's own endpoints (they mail, use a link
//! once, keep a family its organiser), called by the own functions of `custom/app.rs`.
//!
//! **A call of a session is sent with that session's token and no other**: the token comes from
//! the [`DataSession`] the call was made on (`DataSession::token`, the library's), never from the
//! front, and every request is wrapped in `DataSession::in_session`: not sent when the session
//! is over, and its answer, whatever it says, dropped (`Superseded`) when the session ended
//! while it ran. A 401 of the service for the session's token ends the session
//! (`ProviderError::session_end`, which the generated hooks and notifiers sign out on); no
//! other error of these calls does.
//!
//! **[`Accounts`] is held by the `Data`** (`Data::hold`, in `Data::connect`): the service's
//! address, the invitation link that waits, the sign-ins asked. **An invitation link waits
//! here**, in memory only, from when it was opened until the person accepts or declines it
//! (never in a front: AGENTS.md). It belongs to the session it was shown in, and is forgotten
//! when another session is welcomed; only a link opened while nobody was signed in is kept
//! through the first sign-in. Every link opened gets an offer id, and accepting names it: a yes
//! joins only the family that was on the screen.

use std::sync::{Mutex, MutexGuard};

use django_orm_bridge::front::FrontPinned;
use family_todo_models::families::family;
use serde_json::{Map, Value, json};

use crate::generated::data::{Data, DataSession};
use crate::generated::error::{ErrorKind, ProviderError};
use crate::http::{Api, AppHttp, Method};
use crate::session::{self, Session, SignedIn};
use crate::views::{FamilyPeople, InvitationOffer, Joined, SessionUser, SignInConfig};

/// `ProviderError::app` code: a login with a wrong user name or password.
pub const INVALID_CREDENTIALS: &str = "invalid_credentials";
/// `ProviderError::app` code: a sign-in with a provider's token that the service refused.
pub const SIGN_IN_REFUSED: &str = "sign_in_refused";
/// `ProviderError::app` code: a yes to an offer that is no longer the link that waits.
pub const NOT_THE_OFFER_SHOWN: &str = "not_the_offer_shown";

/// The generation of the session `session` belongs to (rows in memory have none: 0).
fn generation_of(session: &DataSession) -> u64 {
    match session.store() {
        FrontPinned::Session(pinned) => pinned.generation(),
        _ => 0,
    }
}

/// The generation of the session `data` has now.
fn generation_now(data: &Data) -> u64 {
    match data.pinned() {
        FrontPinned::Session(pinned) => pinned.generation(),
        _ => 0,
    }
}

fn superseded() -> ProviderError {
    ProviderError::from(django_orm_bridge::StoreError::Superseded)
}

/// The account side of the service: its endpoints, the invitation link that waits, the
/// sign-ins asked, and who the session's user is (once asked).
pub struct Accounts {
    api: Api<AppHttp>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    pending: Option<Pending>,
    /// Counts the links opened: each gets an offer id of its own.
    offers: u64,
    /// Counts the sign-ins asked: a sign-in answered after another was asked is not the one to
    /// take.
    sign_ins: u64,
    /// Who the session of this generation is, as `GET /me` said.
    user: Option<(u64, SessionUser)>,
}

/// A link that waits: its token, the id its offer is shown under, and the session it was opened
/// in (`None`: nobody was signed in; it is kept through the next sign-in).
#[derive(Clone)]
struct Pending {
    token: String,
    offer_id: String,
    generation: Option<u64>,
}

impl Accounts {
    pub fn new(base_url: &str, transport: AppHttp) -> Accounts {
        Accounts {
            api: Api::new(base_url, transport),
            state: Mutex::new(State::default()),
        }
    }

    /// The `Accounts` a provider holds; rows in memory have none.
    pub fn of(data: &Data) -> Result<&Accounts, ProviderError> {
        data.app::<Accounts>().ok_or_else(no_service)
    }

    /// The `Accounts` of `session`'s provider.
    pub fn of_session(session: &DataSession) -> Result<&Accounts, ProviderError> {
        session.app::<Accounts>().ok_or_else(no_service)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One request of `session`, with its token, in it. An answer that comes when the session
    /// is over is dropped, whatever it says (a 401 for the old token is not the new session's).
    async fn call(
        &self,
        session: &DataSession,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, ProviderError> {
        let token = session.token()?.to_owned();
        let asked = self.api.call_as(Some(token), method, path, body);
        let answer = session
            .in_session(async {
                match asked.await {
                    Ok(answer) => Ok(answer.unwrap_or(Value::Null)),
                    Err(failure) => Err(session::failed(failure)),
                }
            })
            .await;
        if answer.as_ref().is_err_and(|error| error.session_ended) {
            // the service ended the session: what waited in it goes with it
            self.forget(generation_of(session));
        }
        answer
    }

    /// Forgets what is the session `generation`'s: the link that waits in it, who it is.
    fn forget(&self, generation: u64) {
        let mut state = self.state();
        let of_it = |asked: Option<u64>| asked == Some(generation);
        if of_it(state.pending.as_ref().and_then(|p| p.generation)) {
            state.pending = None;
        }
        if of_it(state.user.as_ref().map(|(asked, _)| *asked)) {
            state.user = None;
        }
    }

    /// `GET /me`: who `session`'s token belongs to, kept for the session.
    async fn who(&self, session: &DataSession) -> Result<SessionUser, ProviderError> {
        let me = self.call(session, Method::Get, "/me", None).await?;
        let user: SessionUser = serde_json::from_value(me["user"].clone())
            .map_err(|_| ProviderError::new(ErrorKind::Internal, "/me: the user does not read"))?;
        self.state().user = Some((generation_of(session), user.clone()));
        Ok(user)
    }

    /// Who is signed in, in `session`: as asked before in it, else asked.
    async fn user(&self, session: &DataSession) -> Result<SessionUser, ProviderError> {
        let generation = generation_of(session);
        let known = match &self.state().user {
            Some((asked, user)) if *asked == generation => Some(user.clone()),
            _ => None,
        };
        match known {
            Some(user) if session.is_current() => Ok(user),
            Some(_) => Err(superseded()),
            None => self.who(session).await,
        }
    }

    /// A login or a sign-in with a provider: the token and its expiry. Nobody is signed in by
    /// it: the front starts the session with the token, then welcomes it. Answered after
    /// another sign-in was asked or another session began, it is `Superseded`, and its token is
    /// given back to the service rather than left valid.
    pub async fn sign_in(
        &self,
        data: &Data,
        signed: impl Future<Output = Result<SignedIn, ProviderError>>,
    ) -> Result<SignedIn, ProviderError> {
        let (ticket, generation) = {
            let mut state = self.state();
            state.sign_ins += 1;
            (state.sign_ins, generation_now(data))
        };
        let signed = signed.await?;
        if self.state().sign_ins == ticket && generation_now(data) == generation {
            return Ok(signed);
        }
        let _ = session::logout(&self.api, signed.token).await;
        Err(ProviderError::new(
            ErrorKind::Superseded,
            "another sign-in was asked, or another session began, during this one",
        ))
    }

    /// The service's endpoints, for a sign-in.
    pub fn api(&self) -> &Api<AppHttp> {
        &self.api
    }

    pub async fn sign_in_config(&self) -> Result<SignInConfig, ProviderError> {
        session::config(&self.api).await
    }

    /// The session just started with a token: who is signed in (a 401 ends the session), the
    /// session's data connection opened (a service of other models says so here, `Refused`),
    /// and what the link that waited offers (never accepted: that is the person's to say). A
    /// link opened in another session is forgotten; one opened while nobody was signed in is
    /// this session's from now on.
    pub async fn welcome(&self, session: &DataSession) -> Result<Session, ProviderError> {
        session.token()?;
        if !session.is_current() {
            return Err(superseded());
        }
        let generation = generation_of(session);
        {
            let mut state = self.state();
            match &mut state.pending {
                Some(pending) if pending.generation.is_none() => {
                    pending.generation = Some(generation)
                }
                Some(pending) if pending.generation != Some(generation) => state.pending = None,
                _ => {}
            }
        }
        let user = self.who(session).await?;
        // the session's connection: a service whose models are other ones refuses it here
        family::Model::objects(&session.store()).count().await?;
        let (offer, invitation_error) = match self.pending_of(generation) {
            None => (None, None),
            Some(pending) => match self.offer(session, &pending).await {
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

    /// Who is signed in, in `session`: asked of the service every time.
    pub async fn me(&self, session: &DataSession) -> Result<SessionUser, ProviderError> {
        self.who(session).await
    }

    /// Tells the service that `session` is over, with its own token (the front ends its data
    /// root's session too, before or after: the token is the session's either way). What waits
    /// of that session here goes; what is another session's stays (a late logout of an older
    /// session touches nothing of the current one). An error says the service could not be
    /// told (the token then lives until it expires).
    pub async fn logout(&self, session: &DataSession) -> Result<(), ProviderError> {
        let Ok(token) = session.token() else {
            return Ok(());
        };
        self.forget(generation_of(session));
        session::logout(&self.api, token.to_owned()).await
    }

    fn pending_of(&self, generation: u64) -> Option<Pending> {
        let pending = self.state().pending.clone();
        pending.filter(|p| p.generation == Some(generation))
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
        session: &DataSession,
        pending: &Pending,
    ) -> Result<InvitationOffer, ProviderError> {
        let body = json!({"token": pending.token});
        let answer = self
            .call(session, Method::Post, "/invitations/preview", Some(body))
            .await;
        let current = |state: &State| {
            let waiting = state.pending.as_ref();
            waiting.is_some_and(|p| p.offer_id == pending.offer_id)
        };
        if !current(&self.state()) {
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
            if current(&state) {
                state.pending = None;
            }
        }
        offer
    }

    /// An invitation link was opened, with this token. **Nobody joins by this**: the token waits
    /// (replacing a link that waited before), and the answer is what to ask the person. In a
    /// session somebody is signed in to: the offer. Nobody signed in: `None`; show the sign-in,
    /// whose welcome carries the offer.
    pub async fn open_invitation(
        &self,
        session: &DataSession,
        link_token: String,
    ) -> Result<Option<InvitationOffer>, ProviderError> {
        if !session.is_current() {
            return Err(superseded());
        }
        let signed_in = session.token().is_ok();
        let pending = {
            let mut state = self.state();
            state.offers += 1;
            let pending = Pending {
                token: link_token,
                offer_id: state.offers.to_string(),
                generation: signed_in.then(|| generation_of(session)),
            };
            state.pending = Some(pending.clone());
            pending
        };
        if !signed_in {
            return Ok(None);
        }
        self.offer(session, &pending).await.map(Some)
    }

    /// The person said yes to the offer `offer_id`, in `session`: the user joins the family that
    /// was shown under it. Refused when that offer is no longer the link that waits in this
    /// session (another link was opened since, the session ended, it was answered already): a
    /// yes never joins a family other than the one it was said to. The link is used up whatever
    /// the service answers.
    pub async fn accept_invitation(
        &self,
        session: &DataSession,
        offer_id: &str,
    ) -> Result<Joined, ProviderError> {
        session.token()?;
        if !session.is_current() {
            return Err(superseded());
        }
        let generation = Some(generation_of(session));
        let taken = {
            let mut state = self.state();
            let shown = state
                .pending
                .as_ref()
                .is_some_and(|p| p.offer_id == offer_id && p.generation == generation);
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
            .call(session, Method::Post, "/invitations/accept", Some(body))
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
        session: &DataSession,
        family_id: i64,
    ) -> Result<(), ProviderError> {
        let path = format!("/families/{family_id}/leave");
        self.call(session, Method::Post, &path, None).await?;
        Ok(())
    }

    /// A family's members, whether the user may invite, and (an organiser's) its invitations:
    /// rows of `session`'s store, and who is signed in.
    pub async fn people(
        &self,
        session: &DataSession,
        family_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        let me = self.user(session).await?;
        crate::app::people(&session.store(), family_id, me.id, crate::platform::now()).await
    }

    /// `POST /families/{id}/invitations`: the service makes the invitation and queues its email
    /// (an organiser's). The family's people after it.
    pub async fn invite(
        &self,
        session: &DataSession,
        family_id: i64,
        email: &str,
        role: Option<String>,
    ) -> Result<FamilyPeople, ProviderError> {
        let mut body = Map::new();
        body.insert("email".to_owned(), email.trim().into());
        if let Some(role) = role {
            body.insert("role".to_owned(), role.into());
        }
        let path = format!("/families/{family_id}/invitations");
        self.call(session, Method::Post, &path, Some(Value::Object(body)))
            .await?;
        self.people(session, family_id).await
    }

    /// Revokes an invitation that was not accepted; the family's people after it.
    pub async fn revoke_invitation(
        &self,
        session: &DataSession,
        family_id: i64,
        invitation_id: i64,
    ) -> Result<FamilyPeople, ProviderError> {
        let path = format!("/families/{family_id}/invitations/{invitation_id}");
        self.call(session, Method::Delete, &path, None).await?;
        self.people(session, family_id).await
    }
}

/// What an account call answers on rows in memory, which have no service.
fn no_service() -> ProviderError {
    ProviderError::new(
        ErrorKind::Internal,
        "this provider has no service: rows in memory (Data::in_memory) have no account",
    )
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
