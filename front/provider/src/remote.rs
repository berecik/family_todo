//! Where the rows are: in the service, behind django_orm_bridge's `RemoteStore`.
//!
//! [`AppStore`] is a [`Store`], so everything in [`crate::app`] runs on it unchanged: each call
//! is one request on the session's connection of the service's data API (`GET /ws`). Nothing is
//! kept here: no row, no count, no endpoint table. What a user may read and write is the
//! service's policy; this store asks, and shows what it is answered.
//!
//! **A connection per session.** The connection is opened with the session's token
//! ([`Connect`]) and belongs to that session alone. Every change of the token
//! ([`AppStore::start`]) starts a new generation and drops the connection at once; the next
//! session opens its own. **Sessions do not leak into each other**: an operation works on what
//! it held when it began ([`Held`]: the generation, the token, then the connection of that
//! generation) and checks the generation after every await, so an answer that arrives after a
//! logout, or after another user's login, is dropped, whatever it says.
//!
//! **A connection that ends.** A `RemoteStore` does not reconnect. When a call finds the
//! connection gone, the close frame says why (`RemoteStore::closed_with`): the service's 4401 is
//! an ended session, which ends here; another code (1003, 1009: a frame the service would not
//! read; 1008: over the rate, and the frame has no request id) is not about the session. A
//! connection that ended without one (the network; an
//! idle connection too, which `serve` 0.5.1 ends with no close frame) leaves the store to ask the
//! service the way every request is answered (`GET /me`): a 401 ends the session here. Otherwise
//! a read is asked again on a new connection, and a write is reported, never repeated (it may
//! have been carried out).
//!
//! What is not data stays the service's endpoints, called here under the same rule about
//! sessions: who am I ([`AppStore::sync`]), and the invitations and leaving a family
//! ([`AppStore::invite`], [`AppStore::revoke`], [`AppStore::preview`], [`AppStore::accept`],
//! [`AppStore::leave`]): they send mail, use a link once, or keep a family its organiser.

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use django_orm_bridge::remote::{Driver, RemoteStore};
use django_orm_bridge::{BridgeModel, Deleted, MaybeSend, MaybeSync, Query, Store, StoreError};
use serde_json::{Map, Value};

use crate::http::{Api, Failure, FailureKind, Method, Transport};
use crate::views::SessionUser;

/// The text of the error of a write whose connection was lost before the service answered: the
/// write may have been carried out. [`crate::error`] gives it words that do not say "nothing
/// was changed".
pub const WRITE_NOT_ANSWERED: &str = "the connection was lost before the service answered";

/// What the service answers a request over its connection's rate with (`api/src/data.rs`,
/// `TOO_MANY_REQUESTS`): not carried out, the connection stays, try again in a moment.
pub const TOO_MANY_REQUESTS: &str = "too many requests on this connection: try again in a moment";

/// The close code the service ends a connection of an ended session with (`api/src/data.rs`,
/// `SESSION_ENDED`), which `RemoteStore::closed_with` gives.
pub const SESSION_ENDED: u16 = 4401;

/// One connection of the data API: the store on it, and whether its driver still runs.
#[derive(Clone)]
pub struct Connection {
    pub store: RemoteStore,
    alive: Arc<AtomicBool>,
}

impl Connection {
    /// The connection of `store`, and its driver to spawn: when the driver ends (the service
    /// closed, the network failed), the connection knows.
    pub fn new(store: RemoteStore, driver: Driver) -> (Connection, impl Future<Output = ()>) {
        let alive = Arc::new(AtomicBool::new(true));
        let connection = Connection {
            store,
            alive: alive.clone(),
        };
        (connection, async move {
            let _ = driver.await;
            alive.store(false, Ordering::SeqCst);
        })
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn same(&self, other: &Connection) -> bool {
        Arc::ptr_eq(&self.alive, &other.alive)
    }
}

/// Opens a connection of the service's data API for a token: the fronts' is a WebSocket
/// ([`crate::connect::WebSocketConnect`]); the tests give their own service.
pub trait Connect: MaybeSend + MaybeSync + 'static {
    /// The connection, welcomed by the service (the handshake compared the schema of the
    /// generated models), its driver spawned. `Unavailable`: not reached, or refused on the
    /// upgrade, which a browser cannot tell apart; `Refused`: the handshake.
    fn connect(
        &self,
        token: &str,
    ) -> impl Future<Output = Result<Connection, StoreError>> + MaybeSend;
}

/// The store the fronts' provider runs on.
pub struct AppStore<T, C> {
    api: Arc<Api<T>>,
    connect: C,
    /// The connection of the session there is now, with its generation.
    connection: Mutex<Option<(u64, Connection)>>,
    /// The user of the session there is now, with its generation (who am I, asked once).
    user: Mutex<Option<(u64, SessionUser)>>,
    /// The generation of the session whose token the service refused (401), 0 for none.
    /// `StoreError` has no variant for "not authenticated", so it is kept here for the provider
    /// to ask.
    refused_generation: AtomicU64,
}

/// What one operation holds of the session it began in: its generation and its token.
/// **Everything that awaits the service works on this, never on the store's current state**:
/// when the answer comes, the user may have logged out, or another may have logged in. The
/// operation then finds its generation over ([`AppStore::still`]) and returns nothing.
struct Held {
    generation: u64,
    token: Option<String>,
}

fn session_over() -> StoreError {
    StoreError::Refused("the session has ended".to_owned())
}

fn lock<V>(mutex: &Mutex<V>) -> std::sync::MutexGuard<'_, V> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl<T: Transport, C: Connect> AppStore<T, C> {
    pub fn new(api: Arc<Api<T>>, connect: C) -> AppStore<T, C> {
        AppStore {
            api,
            connect,
            connection: Mutex::new(None),
            user: Mutex::new(None),
            refused_generation: AtomicU64::new(0),
        }
    }

    /// The session as it is now, for one operation.
    fn held(&self) -> Held {
        // under the connection's lock, which `start` holds while it changes the token: the two
        // belong to one session
        let _connection = lock(&self.connection);
        Held {
            generation: self.api.generation(),
            token: self.api.token(),
        }
    }

    /// Whether `held`'s session is still the store's.
    fn still(&self, held: &Held) -> Result<(), StoreError> {
        if self.api.generation() == held.generation {
            Ok(())
        } else {
            Err(session_over())
        }
    }

    /// Starts another session: the token changes (None: logged out) and the connection of the
    /// session before is dropped at once, together. Its generation.
    pub fn start(&self, token: Option<String>) -> u64 {
        let mut connection = lock(&self.connection);
        *connection = None;
        *lock(&self.user) = None;
        self.api.set_token(token)
    }

    /// [`AppStore::start`], if the session is still the one of `generation`; whether it was.
    pub fn start_if(&self, generation: u64, token: Option<String>) -> Option<u64> {
        let mut connection = lock(&self.connection);
        if self.api.generation() != generation {
            return None;
        }
        *connection = None;
        *lock(&self.user) = None;
        Some(self.api.set_token(token))
    }

    /// Whether the store has a connection now (of the session there is).
    #[cfg(test)]
    pub(crate) fn is_connected(&self) -> bool {
        lock(&self.connection)
            .as_ref()
            .is_some_and(|(_, c)| c.is_alive())
    }

    /// When the service refused the token of the session that is still the store's: ends it
    /// (no token, no connection) and says so.
    pub fn end_if_refused(&self) -> bool {
        let refused = self.refused_generation.load(Ordering::SeqCst);
        refused != 0 && self.start_if(refused, None).is_some()
    }

    fn failed(&self, failure: Failure, label: &str, held: &Held) -> StoreError {
        match failure.kind {
            FailureKind::Unreachable | FailureKind::Busy | FailureKind::RateLimited => {
                StoreError::Unavailable(failure.message)
            }
            FailureKind::NotFound => StoreError::DoesNotExist {
                model: label.to_owned(),
            },
            FailureKind::Refused | FailureKind::Forbidden => StoreError::Refused(failure.message),
            // not an answer to a request with a token
            FailureKind::SignInRefused => StoreError::Backend(failure.message),
            FailureKind::Unauthorized | FailureKind::InvalidCredentials => {
                self.refused_generation
                    .store(held.generation, Ordering::SeqCst);
                session_over()
            }
            FailureKind::Unexpected => StoreError::Backend(failure.message),
        }
    }

    /// One request to an endpoint, of `held`'s session, with its token. An answer that comes
    /// when the session is over is dropped, whatever it says (a 401 for the old token is not
    /// the new session's).
    async fn call(
        &self,
        held: &Held,
        method: Method,
        path: &str,
        body: Option<Value>,
        label: &str,
    ) -> Result<Value, StoreError> {
        let answer = self
            .api
            .call_as(held.token.clone(), method, path, body)
            .await;
        self.still(held)?;
        Ok(answer
            .map_err(|f| self.failed(f, label, held))?
            .unwrap_or(Value::Null))
    }

    /// `GET /me`: the user `held`'s token belongs to. Asked of the service every time: it is
    /// how the store learns that a session is over.
    async fn who(&self, held: &Held) -> Result<SessionUser, StoreError> {
        let me = self
            .call(held, Method::Get, "/me", None, "auth.User")
            .await?;
        let user: SessionUser = serde_json::from_value(me["user"].clone())
            .map_err(|_| StoreError::Backend("/me: the user does not read".to_owned()))?;
        let mut kept = lock(&self.user);
        self.still(held)?;
        *kept = Some((held.generation, user.clone()));
        Ok(user)
    }

    /// The connection of `held`'s session: the one there is, or a new one when there is none
    /// or its driver ended.
    async fn connection(&self, held: &Held) -> Result<Connection, StoreError> {
        {
            let current = lock(&self.connection);
            self.still(held)?;
            if let Some((generation, connection)) = current.as_ref()
                && *generation == held.generation
                && connection.is_alive()
            {
                return Ok(connection.clone());
            }
        }
        let token = held.token.as_deref().ok_or_else(session_over)?;
        // boxed (and the calls of `ask` below): the futures of a WebSocket's handshake are large,
        // and unboxed they would be part of every future that awaits a call of the store
        let opened = Box::pin(self.connect.connect(token)).await;
        self.still(held)?;
        let connection = match opened {
            Ok(connection) => connection,
            Err(StoreError::Unavailable(why)) => {
                // not reached, or the token refused on the upgrade: the service's answer to an
                // ordinary request tells which
                self.who(held).await?;
                return Err(StoreError::Unavailable(why));
            }
            Err(other) => return Err(other),
        };
        let mut current = lock(&self.connection);
        // the store and the check are one step (the lock `start` takes): a connection opened
        // for a session that is over is never kept
        self.still(held)?;
        *current = Some((held.generation, connection.clone()));
        Ok(connection)
    }

    /// Forgets `connection`, if it is still the store's.
    fn drop_connection(&self, connection: &Connection) {
        let mut current = lock(&self.connection);
        if current.as_ref().is_some_and(|(_, c)| c.same(connection)) {
            *current = None;
        }
    }

    /// One call of the data API for the session there is now. `write`: never asked twice.
    async fn ask<V, F>(&self, write: bool, call: impl Fn(RemoteStore) -> F) -> Result<V, StoreError>
    where
        F: Future<Output = Result<V, StoreError>>,
    {
        let held = self.held();
        let mut again = !write;
        loop {
            let connection = Box::pin(self.connection(&held)).await?;
            let answered = Box::pin(call(connection.store.clone())).await;
            self.still(&held)?;
            let why = match answered {
                // the service's own answer, on a connection that stands: asked too fast
                Err(StoreError::Unavailable(why)) if why == TOO_MANY_REQUESTS => {
                    return Err(StoreError::Unavailable(why));
                }
                Err(StoreError::Unavailable(why)) => why,
                other => return other,
            };
            // The connection ended, or no answer came in time.
            self.drop_connection(&connection);
            let closed = connection.store.closed_with();
            let asked = match closed.as_ref().and_then(|c| c.close_code()) {
                // the service ended the session: it said so with the close frame (`GET /me`
                // would answer the 401 that is this call's error)
                Some(SESSION_ENDED) => {
                    self.refused_generation
                        .store(held.generation, Ordering::SeqCst);
                    return Err(session_over());
                }
                // closed on purpose for another reason (1003, 1009: a frame it would not read;
                // 1008: over the rate, and the frame has no request id): the session is not in
                // question
                Some(_) => Ok(()),
                // no close frame (the network, a timeout, an idle close of `serve`): was it the
                // session? (A 401 ends it here, and is this call's error.)
                None => Box::pin(self.who(&held)).await.map(|_| ()),
            };
            if write {
                // sent, and not answered: whether the service is reached now or not, nobody
                // here knows if it carried the write out
                return Err(match asked {
                    Ok(_) | Err(StoreError::Unavailable(_)) => {
                        StoreError::Unavailable(WRITE_NOT_ANSWERED.to_owned())
                    }
                    Err(over) => over,
                });
            }
            asked?;
            if !again {
                return Err(StoreError::Unavailable(why));
            }
            again = false;
        }
    }

    /// The user the token belongs to, with the store ready to answer: who am I, and the
    /// session's connection (opened here, so that a service that cannot serve this front, its
    /// models being other ones, says so at the sign-in). There is nothing to load.
    pub async fn sync(&self) -> Result<SessionUser, StoreError> {
        let held = self.held();
        let user = Box::pin(self.who(&held)).await?;
        Box::pin(self.connection(&held)).await?;
        Ok(user)
    }

    /// The user of the session: kept from its sign-in, asked when it is not there.
    pub async fn user(&self) -> Result<SessionUser, StoreError> {
        let held = self.held();
        if let Some((generation, user)) = lock(&self.user).as_ref()
            && *generation == held.generation
        {
            return Ok(user.clone());
        }
        self.who(&held).await
    }

    /// `POST /families/{id}/invitations`: the service makes the invitation (its token, its
    /// expiry) and queues its email. Not `objects.create`: a client has no token hash to give,
    /// and the policy lets nobody write an invitation through the data API.
    pub async fn invite(
        &self,
        family_id: i64,
        email: &str,
        role: Option<&str>,
    ) -> Result<(), StoreError> {
        let held = self.held();
        let mut body = Map::new();
        body.insert("email".to_owned(), email.into());
        if let Some(role) = role {
            body.insert("role".to_owned(), role.into());
        }
        let path = format!("/families/{family_id}/invitations");
        self.call(
            &held,
            Method::Post,
            &path,
            Some(Value::Object(body)),
            "families.Family",
        )
        .await?;
        Ok(())
    }

    /// `DELETE /families/{id}/invitations/{invitation_id}`: the link stops working. The row
    /// stays (revoked), so this is no `delete()`.
    pub async fn revoke(&self, family_id: i64, invitation_id: i64) -> Result<(), StoreError> {
        let held = self.held();
        let path = format!("/families/{family_id}/invitations/{invitation_id}");
        self.call(&held, Method::Delete, &path, None, "families.Invitation")
            .await?;
        Ok(())
    }

    /// `POST /invitations/preview`: what the link of this token offers (the family's name, who
    /// invited), without using it. The token goes into the request and nowhere else.
    pub async fn preview(&self, link_token: &str) -> Result<Value, StoreError> {
        let held = self.held();
        let body = serde_json::json!({"token": link_token});
        self.call(
            &held,
            Method::Post,
            "/invitations/preview",
            Some(body),
            "families.Invitation",
        )
        .await
    }

    /// `POST /families/{id}/leave`: the user is no longer a member of the family; its rows are
    /// not theirs to read from the next request on.
    pub async fn leave(&self, family_id: i64) -> Result<(), StoreError> {
        let held = self.held();
        let path = format!("/families/{family_id}/leave");
        self.call(&held, Method::Post, &path, None, "families.Family")
            .await?;
        Ok(())
    }

    /// `POST /invitations/accept`: the user joins the family of the link whose token this is.
    /// The service's answer; the family's rows are theirs to read from the next request on. The
    /// token goes into the request and nowhere else.
    pub async fn accept(&self, link_token: &str) -> Result<Value, StoreError> {
        let held = self.held();
        let body = serde_json::json!({"token": link_token});
        self.call(
            &held,
            Method::Post,
            "/invitations/accept",
            Some(body),
            "families.Invitation",
        )
        .await
    }
}

/// Every call is the same call on the session's `RemoteStore`.
impl<T: Transport, C: Connect> Store for AppStore<T, C> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.ask(false, |store| {
            let pk = pk.clone();
            async move { store.get::<M>(pk).await }
        })
        .await
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.ask(false, |store| {
            let query = query.clone();
            async move { store.list(query).await }
        })
        .await
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.ask(false, |store| {
            let query = query.clone();
            async move { store.count(query).await }
        })
        .await
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.ask(false, |store| {
            let pks = pks.clone();
            async move { store.expression_values::<M>(name, pks).await }
        })
        .await
    }

    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let new = Mutex::new(Some(new));
        self.ask(true, |store| {
            let new = lock(&new).take();
            async move { store.insert::<M>(new.ok_or_else(asked_twice)?).await }
        })
        .await
    }

    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let changes = Mutex::new(Some(changes));
        self.ask(true, |store| {
            let (pk, changes) = (pk.clone(), lock(&changes).take());
            async move {
                store
                    .update::<M>(pk, changes.ok_or_else(asked_twice)?)
                    .await
            }
        })
        .await
    }

    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        let row = Mutex::new(Some(row));
        self.ask(true, |store| {
            let row = lock(&row).take();
            async move { store.save(row.ok_or_else(asked_twice)?).await }
        })
        .await
    }

    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.ask(true, |store| {
            let pk = pk.clone();
            async move { store.delete::<M>(pk).await }
        })
        .await
    }

    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        let changes = Mutex::new(Some(changes));
        self.ask(true, |store| {
            let (query, changes) = (query.clone(), lock(&changes).take());
            async move {
                store
                    .update_where(query, changes.ok_or_else(asked_twice)?)
                    .await
            }
        })
        .await
    }

    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.ask(true, |store| {
            let query = query.clone();
            async move { store.delete_where(query).await }
        })
        .await
    }
}

/// A write is asked once: `ask` never calls its closure again for one.
fn asked_twice() -> StoreError {
    StoreError::Backend("a write was about to be sent twice".to_owned())
}
