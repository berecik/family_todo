# Family Todo: invitations, sign-in by Google / Apple / Facebook, shop reminders

Date: 2026-12-15. Status: proposed (the owner's idea, written down with the calls taken; open points at the end).

## The idea, in the owner's words

An organiser invites other members by email. Each member can make an item for all and set a reminder
for some type of shop from Google Maps. Each user is notified when they are inside a shop of the type
selected for an item. Authorisation works fully with Google, Apple and Facebook, using the sent link.

## What a person does

1. **The organiser** creates a family (signing in with Google, Apple or Facebook) and types the email
   addresses of the people to invite.
2. **The invited person** gets an email with a link. The email carries no text chosen by a user
   (neither the family's nor the inviter's name): who invites and into which family is shown in the
   app after signing in, with Accept and Decline. A member can leave a family again. The link opens the app (mobile: the installed app,
   otherwise the web app). They sign in with Google, Apple or Facebook and are a member of that family.
   No password is ever created or typed.
3. **Any member** adds an item to a list ("milk") and may attach shop types to it ("supermarket",
   "bakery"). The item is for everybody in the family.
4. **Every member's phone** notices when its owner is in a shop of one of those types while the item is
   open, and shows a notification: "You are at a supermarket: milk, eggs (Family: Home)". Marking the
   item done stops the reminders for everybody.

## The three layers (nothing is defined twice)

Everything below is defined once in Django and reaches the Rust API and both fronts generated.

### Django (the schema, the users, the rules)

- `families.Invitation` (new, `SharedModel`): `family`, `email`, `role`, `invited_by`, `token_hash`
  (**secret**), `created`, `expires` (7 days), `accepted_by`, `accepted_at`, `revoked_at`.
  Members: `is_open` (`@shared`: not accepted, not revoked, not expired — "now" is passed in).
- `todos.ShopType` (new, `SharedModel`): `code` (the Google Places type, e.g. `supermarket`), `label`.
  A fixed list seeded by a migration from Google's place types that are shops (supermarket, bakery,
  pharmacy, drugstore, hardware_store, pet_store, book_store, clothing_store, convenience_store,
  florist, liquor_store, shoe_store, electronics_store, furniture_store, home_goods_store, butcher…).
- `Todo.shop_types` (new many-to-many to `ShopType`). Members: `wants_shop` (`@shared`, open and has a
  shop type), and on `Family`/`TodoList` the queryset members the fronts need
  (`open_items_for_shop(type)`), so the "what do I need here" rule is written once.
- `accounts.Device` (new): `user`, `platform`, `push_token` (**secret**), `reminders_enabled`.
  Only needed for server-sent pushes (phase C); the reminder itself is local to the phone.
- Users stay Django's. Social identities: `django-allauth` (`socialaccount`: Google, Apple, Facebook),
  the provider's subject id is the identity; the email is kept as contact data. Passwords stay
  possible only for staff and for the seeded demo users (`DEBUG` only).

### Rust API (one data API)

- Data goes through the generated data API of django_orm_bridge 0.5 (`serve(store, policy)`): the
  policy says a member reads and writes rows of their families; only an organiser reads and writes
  `Invitation` rows of their family; `ShopType` is readable by everybody signed in.
- Three things are not data access and stay hand-written endpoints in `api/`:
  1. `POST /auth/provider` — takes the provider's ID token from the front, verifies it (signature
     against the provider's published keys, audience = our client id, expiry, nonce), finds or creates
     the user (through the same tables allauth uses), answers our own token as today.
  2. `POST /invitations` (organiser) — creates the row and sends the email; `POST /invitations/accept`
     — takes the link's token and the signed-in user, makes the `Membership`, marks the invitation
     accepted; in one transaction, single use.
  3. `GET /auth/config` — the public client ids the fronts need.
- Facebook: on iOS the app gets an OIDC token (Limited Login) verified like Google's; on Android and
  the web it gets an access token, verified by Facebook's `debug_token` with our app secret.

### Fronts (one provider crate; React web through WASM, Flutter mobile)

- Sign-in buttons use each platform's official SDK (Google Identity Services / `google_sign_in`,
  Sign in with Apple JS / `sign_in_with_apple`, Facebook Login). The result goes to the provider
  crate's `session.sign_in_with(provider, token)`.
- The invitation link is `https://<web host>/i/<token>`: a universal link / app link opens the mobile
  app when installed, otherwise the React app. The token waits (in memory) through the sign-in and is
  accepted right after it. A signed-in user accepts at once.
- Items and shop types come from the generated models through the provider crate, as everything else.
- **Shop reminders (mobile only).** The phone asks for "always" location permission with a plain
  explanation. The provider crate has the rule (which open items want which shop types — the
  generated member); a small platform part does the watching:
  - it finds shops of the wanted types near the phone (Google Places "Nearby Search", only the types
    that some open item wants, refreshed after a significant move),
  - registers geofences on the nearest of them (iOS allows 20),
  - on entering one, shows a local notification with the open items for that type, once per shop
    visit.
  The web app shows and edits the shop types of an item; a browser cannot watch location in the
  background, so the web does not notify.

## Calls taken (say if one is wrong)

1. **The location never leaves the phone.** The check "am I in a shop" is done on the device; the
   server stores no position. (Google receives the phone's position in the Places request — that is
   what "from Google Maps" costs.)
2. **The link is the authorisation; the email need not match.** Whoever opens the link first and signs
   in becomes the member — Apple hides emails and people use different addresses per provider. The
   link is single-use, expires in 7 days, can be revoked, and the organiser sees who joined and can
   remove them. Stricter variant (provider's verified email must equal the invited address) is one
   line in the accept rule.
3. **No passwords for members.** Only the three providers. Demo users with passwords exist under
   `DEBUG` so the demo runs without any provider account.
4. **Everybody is reminded**, not only the item's author or assignee; a member can turn reminders off
   on their own device.
5. **Reminders are local notifications**, so no push service is needed for the idea itself. Pushes
   ("Anna added milk", silent refresh of the phone's item list) are phase C.
6. **Shop types are a fixed, seeded list**, not free text, so an item's types always match what Google
   Places can answer.

## What only the owner can provide

The code is built and tested against fake providers; it works for real when these exist (each is an
account or a paid service of the owner — not created by the agent):

| What | Where | Used for |
| --- | --- | --- |
| Google OAuth client ids (web, iOS, Android) | Google Cloud console | Sign in with Google |
| Apple: Services ID, key, team id; the app's bundle id with "Sign in with Apple" and Associated Domains | Apple Developer account | Sign in with Apple; the link opening the app |
| Facebook app id and secret | Meta for Developers | Facebook Login |
| An SMTP account or mail API key, and a sender address | any mail service | invitation emails |
| A Google Maps Platform key with Places API (New), billing on | Google Cloud console | finding shops near the phone |
| A public host name for the web app and API (HTTPS) | DNS + the server | links in emails, OAuth redirect, universal links |

## Phases

- **A. Invitations and sign-in.** Models, the three endpoints, provider verification with tests against
  locally generated keys, the email (console backend in the demo), link handling on web and mobile.
- **B. Shop types and reminders.** Models and members, the item editor on both fronts, the watcher on
  mobile with a fake places source in tests and the real one behind the key.
- **C. Pushes** (optional): `Device`, APNs/FCM, "an item was added".

## Phase A as built (2026-12-15)

Built as above, with these calls taken where the design left room (say if one is wrong):

- **The organiser is a member whose role is `parent`.** No new role: `Membership.Role` stays
  `parent` / `child`, an invitation carries the role it gives, and a parent may invite a parent.
- **Creating a family from the app is not in phase A** (the brief's endpoints have none): the
  first family is made in Django's admin; everybody else comes in by invitation.
- **The email goes through an outbox.** The Rust API writes `accounts.OutgoingEmail` in the
  invitation's transaction; Django's `send_outbox` renders the one template and sends. The link's
  token is in that row, in clear, until the mail is sent (then emptied): the price of rendering
  in Django without a second channel between the services.
- **`is_open(now)` is not generated**: bridge 0.5.1, as 0.4, translates no member with a parameter and no
  date comparison. `is_pending` is the `@shared` member; `is_open` is one line on it in Python
  and one in Rust (`models_rs/src/custom/`), compared by `make demo-check` and the API's tests.
- **The API's own endpoints, not the generated data API** (`serve(store, policy)` is bridge 0.5):
  `GET/POST /families/{id}/invitations`, `DELETE .../{invitation_id}`, `POST /invitations/accept`.
- **A member who accepts an invitation link** gets "you are a member" and the invitation stays
  open for the person it was meant for.
- **The nonce** of a sign-in is made by the front (the provider crate), the provider is given its
  SHA-256, and the API checks that the ID token carries that hash.
- **Facebook on mobile is prepared, not linked** (front/mobile/README.md says why and how).

### After the security review (2026-12-15)

- **Nobody joins by opening a link.** The design's "a signed-in user accepts at once" let an
  organiser of any family pull a signed-in stranger in with one tap, and show their name to the
  family. Now the app asks first ("Join the family ...? ... invited you." Join / Not now, from
  `POST /invitations/preview`), only the yes accepts, and a member can leave again
  (`POST /families/{id}/leave`; never the family's last organiser).
- **The invitation email has fixed wording** and names neither the family nor who invited:
  nothing a user typed is mailed from the service's address. The names are shown in the app.
- **"No passwords for members" is enforced**: the API's password login is staff's
  (`PASSWORD_LOGIN=staff`, the default); `all` is for the demo and needs `DEBUG=1`.
- A provider's token signs in once and must be fresh (10 minutes).

## Open points

1. Call 2 (email need not match): keep, or the strict variant?
2. May a member invite, or only the organiser? (Taken: organiser only.)
3. The mobile watcher needs "always" location permission and, for release, the stores' review of that
   use. Accepted?
4. Places requests cost money per call (a refresh per significant move, per phone). Accepted, or use
   OpenStreetMap data (free, less complete) behind the same seam?
