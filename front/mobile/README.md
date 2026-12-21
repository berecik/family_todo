# front/mobile: the Flutter app

Family Todo on iOS and Android. The data comes from the Rust provider (`../provider`) through
[flutter_rust_bridge](https://github.com/fzyzcjy/flutter_rust_bridge): `lib/src/rust/` is
generated from the Rust types (`make front-bindings`; `make front-mobile-bindings` for the bindings alone), never written by hand, and the app
declares no model and makes no request of its own.

- `lib/generated/`: the notifiers the screens read and write through (`QueryListing`, `Call`,
  `DataState.writes`), generated with the query builders (`make front-provider`).
- `lib/account.dart`: who is signed in, over the generated session: the kept token, the
  sign-in, the invitation link's question; `Reading` holds a generated notifier for a widget.
- `lib/screens/`: sign-in, the lists, the todos of a list, a family's members and invitations.
- `lib/signin.dart`: the providers' sign-in SDKs behind one interface (`google_sign_in`,
  `sign_in_with_apple`); the widget tests give fakes of it.
- `lib/token_store.dart`: the session's token in the platform's secure storage.
- `lib/theme.dart`: the look, the same values as the web app's `styles.css`.
- `rust_builder/`: glue that builds the provider for the device (cargokit).

Commands, from the repository root (see the README's "The front layer"):

```sh
make front-mobile DEVICE=<id>        # run it, on the service of `make run-api`
make front-test                      # analysis and widget tests (with the other fronts' tests)
make front-mobile-e2e DEVICE=<id>    # the real provider on a simulator, against a real stack
```

## Sign-in with Google and Apple

The app asks the service which providers are configured (`GET /auth/config`, through the
provider crate) and offers those. Until the owner has made the accounts (the repository's README,
"Sign-in providers") none is, and the screen shows the demo users' login and says which providers
are not configured. What the native projects then need, per provider:

- **Google** (`google_sign_in`). iOS: in `ios/Runner/Info.plist` the keys `GIDClientID` (the iOS
  OAuth client id, the service's `GOOGLE_IOS_CLIENT_ID`) and a `CFBundleURLTypes` entry with its
  reversed form as URL scheme. Android: an OAuth client of type "Android" for the app's package
  and signing certificate in the same Google Cloud project; the app asks tokens for the web client
  (`GOOGLE_WEB_CLIENT_ID`), which the service's answer names, so nothing is written into the app.
- **Apple** (`sign_in_with_apple`), iOS only: the capability "Sign in with Apple" on the app id
  and in Xcode (Runner > Signing & Capabilities). The service's `APPLE_BUNDLE_ID` is the app's
  bundle id.

Neither plugin does anything until its button is pressed.

## Facebook Login

**Not linked into this build**, on purpose (`lib/signin.dart` says why): `flutter_facebook_auth`
starts Facebook's SDK when the app starts. Without a real Facebook app id in the native projects
the app then does not start, and with one the SDK contacts Facebook at every start. The
repository has no Facebook app and its demo calls no provider, so the plugin is the owner's to
add, once the Facebook app exists:

1. `flutter pub add flutter_facebook_auth`, and the plugin's native set-up with the app id and
   the client token (its README: `strings.xml` and the manifest on Android, `Info.plist` on iOS).
2. In `lib/signin.dart`, `PluginSignInSdks`: `hasFacebook => true`, and

   ```dart
   @override
   Future<ProviderToken?> facebook({required String hashedNonce}) async {
     final result = await FacebookAuth.instance.login(
       // iOS: Limited Login, an ID token carrying the nonce; Android: an access token
       loginTracking: Platform.isIOS ? LoginTracking.limited : LoginTracking.enabled,
       nonce: hashedNonce,
     );
     final token = result.accessToken;
     if (result.status == LoginStatus.cancelled || token == null) return null;
     if (result.status != LoginStatus.success) throw StateError('Facebook login failed');
     return (token: token.tokenString, isIdToken: token.type == AccessTokenType.limited);
   }
   ```

Everything else is there and tested with a fake of that interface: the button, the nonce, the
service's two verifications (Limited Login's ID token; the access token through Graph
`debug_token`). The web app has Facebook Login already (its SDK is loaded only on demand).

## Invitation links open the app

An invitation's link is `https://<host>/i/<token>`. On a phone with the app it opens the app (an
Android App Link, an iOS universal link); Flutter hands the path to `lib/app.dart`, which gives
the token to the provider and shows the home (the token is in no route), where the person is
asked whether to join: opening a link joins nobody. Both platforms need the
owner's domain, which must serve two files that `front/scripts/link-files.py` writes:

```sh
front/scripts/link-files.py --host todo.example.org --out ./well-known \
    --android-package dev.familytodo.family_todo --android-sha256 <the signing certificate's SHA-256> \
    --apple-team <team id> --apple-bundle <bundle id>
```

- Android: build with `--android-project-arg LINK_HOST=todo.example.org` (the manifest's intent
  filter takes the host from it; without it the app claims the links of no real host).
- iOS: add the capability Associated Domains with `applinks:todo.example.org` (it needs the
  owner's Apple team, so no entitlements file is committed).

Without the domain the links open the web app, which works the same way.
