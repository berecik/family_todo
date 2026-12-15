// The providers' own sign-in SDKs, through their Flutter plugins: `google_sign_in` and
// `sign_in_with_apple`. Each gives what the service verifies: an ID token asked with the hashed
// nonce. Nothing here keeps or logs a token; only a provider the service says is configured is
// ever asked.
//
// FACEBOOK IS NOT LINKED INTO THIS BUILD. Its plugin (`flutter_facebook_auth`) starts Facebook's
// SDK when the app starts, on both platforms: without a real Facebook app id in the native
// projects the app does not start (Android: "A valid Facebook app id must be set"), and with one
// the SDK asks Facebook's servers for the app's settings at every start, sign-in or not. This
// repository has no Facebook app (the owner creates it), and its demo calls no provider. So the
// interface below has Facebook, the state and the screens handle it, the tests cover it with a
// fake, and `PluginSignInSdks.hasFacebook` is false until the owner adds the plugin: the steps
// and the 20 lines are in front/mobile/README.md ("Facebook Login").
//
// Neither Google nor Apple can be exercised without the owner's accounts at the providers (and
// their ids in the native projects, README "Sign-in providers"): the widget tests give fakes of
// this interface and cover what the plugins are asked with and what is done with their answer.
import 'dart:io' show Platform;

import 'package:google_sign_in/google_sign_in.dart';
import 'package:sign_in_with_apple/sign_in_with_apple.dart';

/// What a provider's SDK gave: an ID token (to send with the sign-in's nonce) or an access
/// token (Facebook's classic login, which has no nonce).
typedef ProviderToken = ({String token, bool isIdToken});

abstract class SignInSdks {
  /// Whether this device can sign in with Apple at all (Apple's platforms).
  bool get hasApple;

  /// Whether this build has Facebook's SDK (see the top of this file).
  bool get hasFacebook;

  /// Each opens the provider's sign-in with the hashed nonce; null when the person closed it.
  Future<ProviderToken?> google({
    required String? iosClientId,
    required String? webClientId,
    required String hashedNonce,
  });
  Future<ProviderToken?> apple({required String hashedNonce});
  Future<ProviderToken?> facebook({required String hashedNonce});
}

class PluginSignInSdks implements SignInSdks {
  const PluginSignInSdks();

  @override
  bool get hasApple => Platform.isIOS || Platform.isMacOS;

  @override
  bool get hasFacebook => false;

  /// Google: on iOS the token is made for the iOS client; on Android for the "server" client,
  /// which is the web client id. Both are audiences the service accepts.
  @override
  Future<ProviderToken?> google({
    required String? iosClientId,
    required String? webClientId,
    required String hashedNonce,
  }) async {
    await GoogleSignIn.instance.initialize(
      clientId: Platform.isIOS ? iosClientId : null,
      serverClientId: Platform.isIOS ? null : webClientId,
      nonce: hashedNonce,
    );
    try {
      final account = await GoogleSignIn.instance.authenticate();
      final token = account.authentication.idToken;
      return token == null ? null : (token: token, isIdToken: true);
    } on GoogleSignInException catch (error) {
      if (error.code == GoogleSignInExceptionCode.canceled) return null;
      rethrow;
    }
  }

  @override
  Future<ProviderToken?> apple({required String hashedNonce}) async {
    try {
      final credential = await SignInWithApple.getAppleIDCredential(
        scopes: const [
          AppleIDAuthorizationScopes.email,
          AppleIDAuthorizationScopes.fullName,
        ],
        nonce: hashedNonce,
      );
      final token = credential.identityToken;
      return token == null ? null : (token: token, isIdToken: true);
    } on SignInWithAppleAuthorizationException catch (error) {
      if (error.code == AuthorizationErrorCode.canceled) return null;
      rethrow;
    }
  }

  /// Not in this build (see the top of this file). With the plugin: Limited Login on iOS gives
  /// an ID token (verified like Google's), the classic login on Android an access token.
  @override
  Future<ProviderToken?> facebook({required String hashedNonce}) =>
      throw UnsupportedError("Facebook's SDK is not in this build");
}
