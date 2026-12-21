import 'package:family_todo/app.dart';
import 'package:family_todo/signin.dart';
import 'package:family_todo/account.dart';
import 'package:family_todo/src/rust/generated/error.dart';
import 'package:family_todo/token_store.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'stand_in.dart';

/// The providers' SDKs, faked: each records what it was asked with and gives the test's token.
class FakeSdks implements SignInSdks {
  FakeSdks({this.hasApple = true, this.hasFacebook = true});

  @override
  final bool hasApple;
  @override
  final bool hasFacebook;
  final asked = <String>[];

  /// What the next call answers: a token, null (the person closed it), or an error to throw.
  Object? answer = (token: idToken, isIdToken: true);

  Future<ProviderToken?> _give(String call) async {
    asked.add(call);
    final given = answer;
    if (given is Exception) throw given;
    return given as ProviderToken?;
  }

  @override
  Future<ProviderToken?> google({
    required String? iosClientId,
    required String? webClientId,
    required String hashedNonce,
  }) => _give('google $iosClientId $webClientId $hashedNonce');

  @override
  Future<ProviderToken?> apple({required String hashedNonce}) =>
      _give('apple $hashedNonce');

  @override
  Future<ProviderToken?> facebook({required String hashedNonce}) =>
      _give('facebook $hashedNonce');
}

typedef Started = ({StandIn provider, FakeSdks sdks, Account state});

Future<Started> start(
  WidgetTester tester, {
  String? kept,
  StandIn? provider,
  FakeSdks? sdks,
  String? route,
}) async {
  provider ??= StandIn();
  sdks ??= FakeSdks();
  final state = Account(
    DataState(provider),
    MemoryTokenStore(kept),
    sdks: sdks,
  );
  await tester.pumpWidget(FamilyTodoApp(state: state, initialRoute: route));
  await state.start();
  await tester.pumpAndSettle();
  return (provider: provider, sdks: sdks, state: state);
}

Future<void> signInByPassword(WidgetTester tester) async {
  await tester.enterText(find.byKey(const Key('username')), 'demo_mom');
  await tester.enterText(find.byKey(const Key('password')), password);
  await tester.tap(find.text('Sign in'));
  await tester.pumpAndSettle();
}

void main() {
  group('the sign-in screen', () {
    testWidgets(
      'with no provider configured shows the demo login and says what is not configured',
      (tester) async {
        final started = await start(tester);
        expect(
          find.text('Not configured on this server: Google, Apple, Facebook.'),
          findsOneWidget,
        );
        expect(
          find.text('Demo users sign in with a password.'),
          findsOneWidget,
        );
        expect(find.textContaining('Continue with'), findsNothing);
        expect(find.byKey(const Key('username')), findsOneWidget);
        expect(started.sdks.asked, isEmpty, reason: 'no SDK is touched');
      },
    );

    testWidgets(
      'shows no password form where the service keeps password login to staff',
      (tester) async {
        final provider = StandIn()
          ..config = configured(google: true, passwordLogin: false);
        await start(tester, provider: provider);
        expect(find.text('Continue with Google'), findsOneWidget);
        expect(find.byKey(const Key('username')), findsNothing);
        expect(find.text('Sign in'), findsNothing);
        await tester.pumpWidget(const SizedBox());

        // nothing at all configured: said, and still no form
        final none = StandIn()..config = configured(passwordLogin: false);
        await start(tester, provider: none);
        expect(
          find.text('No way to sign in is configured on this server yet.'),
          findsOneWidget,
        );
        expect(find.byKey(const Key('username')), findsNothing);
      },
    );

    testWidgets('shows a button per configured provider and names the others', (
      tester,
    ) async {
      final provider = StandIn()
        ..config = configured(google: true, facebook: true);
      await start(tester, provider: provider);
      expect(find.text('Continue with Google'), findsOneWidget);
      expect(find.text('Continue with Facebook'), findsOneWidget);
      expect(find.text('Continue with Apple'), findsNothing);
      expect(
        find.text('Not configured on this server: Apple.'),
        findsOneWidget,
      );
      // the password login stays, for staff and demo users
      expect(find.byKey(const Key('username')), findsOneWidget);
    });

    testWidgets(
      'offers Apple and Facebook only where the build can sign in with them',
      (tester) async {
        final provider = StandIn()
          ..config = configured(google: true, apple: true, facebook: true);
        final sdks = FakeSdks(hasApple: false, hasFacebook: false);
        await start(tester, provider: provider, sdks: sdks);
        expect(find.text('Continue with Google'), findsOneWidget);
        expect(find.text('Continue with Apple'), findsNothing);
        expect(find.text('Continue with Facebook'), findsNothing);
      },
    );

    test("this build's own SDKs have no Facebook, and say so instead of calling it", () {
      const sdks = PluginSignInSdks();
      expect(sdks.hasFacebook, isFalse);
      expect(() => sdks.facebook(hashedNonce: 'x'), throwsUnsupportedError);
    });

    testWidgets(
      'gives the SDK the hashed nonce and the provider the token with the nonce itself',
      (tester) async {
        final provider = StandIn()
          ..config = configured(google: true, apple: true, facebook: true);
        final started = await start(tester, provider: provider);
        await tester.tap(find.text('Continue with Google'));
        await tester.pumpAndSettle();
        expect(find.text('Lists'), findsOneWidget);
        expect(started.sdks.asked, [
          'google ios.apps.example web.apps.example hashed-nonce-1',
        ]);
        expect(provider.signIns, [
          (provider: 'google', token: idToken, nonce: 'nonce-1'),
        ]);

        await tester.tap(find.text('Sign out'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Continue with Apple'));
        await tester.pumpAndSettle();
        expect(started.sdks.asked.last, 'apple hashed-nonce-2');
        expect(provider.signIns.last, (
          provider: 'apple',
          token: idToken,
          nonce: 'nonce-2',
        ));

        // Facebook on Android gives an access token: it goes without a nonce
        await tester.tap(find.text('Sign out'));
        await tester.pumpAndSettle();
        started.sdks.answer = (
          token: 'facebook-access-token',
          isIdToken: false,
        );
        await tester.tap(find.text('Continue with Facebook'));
        await tester.pumpAndSettle();
        expect(find.text('Lists'), findsOneWidget);
        expect(provider.signIns.last, (
          provider: 'facebook',
          token: 'facebook-access-token',
          nonce: null,
        ));
      },
    );

    testWidgets(
      "shows the provider's words for a refusal, nothing for a closed window, and says so when the SDK fails",
      (tester) async {
        final provider = StandIn()..config = configured(google: true);
        final started = await start(tester, provider: provider);
        started.sdks.answer = (token: 'not a token of ours', isIdToken: true);
        await tester.tap(find.text('Continue with Google'));
        await tester.pumpAndSettle();
        expect(
          find.text('The sign-in was refused. Please try again.'),
          findsOneWidget,
        );

        started.sdks.answer = null; // the person closed the provider's window
        await tester.tap(find.text('Continue with Google'));
        await tester.pumpAndSettle();
        expect(
          find.text('The sign-in was refused. Please try again.'),
          findsNothing,
        );
        expect(find.text('Continue with Google'), findsOneWidget);
        expect(provider.signIns, hasLength(1));

        started.sdks.answer = PlatformException(
          code: 'sign_in_failed',
          message: 'secret detail',
        );
        await tester.tap(find.text('Continue with Google'));
        await tester.pumpAndSettle();
        expect(
          find.text('Sign-in with Google could not be opened.'),
          findsOneWidget,
        );
        expect(find.textContaining('secret detail'), findsNothing);
        expect(provider.signIns, hasLength(1));
      },
    );
  });

  group('an invitation link', () {
    test('is the path /i/<token>, and nothing else', () {
      expect(linkToken('/i/$link'), link);
      expect(linkToken('/i/$link/'), link);
      for (final path in ['/', '/i/short', '/i/$link/more', '/x/$link', null]) {
        expect(linkToken(path), isNull, reason: '$path');
      }
    });

    testWidgets(
      'that opens the app waits through the sign-in, then asks, and only Join joins',
      (tester) async {
        final started = await start(tester, route: '/i/$link');
        expect(find.text('Sign in to accept your invitation.'), findsOneWidget);
        expect(started.provider.hasPendingInvitation(), isTrue);

        await signInByPassword(tester);
        // signed in: asked, with the family and who invited; nobody has joined
        expect(
          find.text('Join the family Smiths? Anna invited you.'),
          findsOneWidget,
        );
        expect(started.provider.calls, isNot(contains('acceptInvitation')));
        expect(find.text('SMITHS'), findsNothing);

        await tester.tap(find.byKey(const Key('offer-join')));
        await tester.pumpAndSettle();
        expect(find.text('You are now a member of Smiths.'), findsOneWidget);
        expect(find.text('SMITHS'), findsOneWidget);
        expect(find.byKey(const Key('offer-question')), findsNothing);
        expect(started.provider.hasPendingInvitation(), isFalse);
        await tester.tap(find.text('Dismiss'));
        await tester.pumpAndSettle();
        expect(find.text('You are now a member of Smiths.'), findsNothing);
      },
    );

    testWidgets(
      'asks a signed-in user too, at start or while the app runs: opening it joins nobody',
      (tester) async {
        final started = await start(tester, kept: token, route: '/i/$link');
        expect(find.byKey(const Key('offer-question')), findsOneWidget);
        expect(started.provider.calls.take(2), ['welcome', 'openInvitation']);
        expect(started.provider.calls, isNot(contains('acceptInvitation')));
        expect(find.text('SMITHS'), findsNothing);

        // declined: the token is forgotten, the service is told nothing, nobody joins
        await tester.tap(find.byKey(const Key('offer-decline')));
        await tester.pumpAndSettle();
        expect(find.byKey(const Key('offer-question')), findsNothing);
        expect(started.provider.calls, contains('declineInvitation'));
        expect(started.provider.calls, isNot(contains('acceptInvitation')));
        expect(started.provider.hasPendingInvitation(), isFalse);
        expect(find.text('SMITHS'), findsNothing);

        // the link again, opened while the app shows a list: back to the lists, and asked
        await tester.tap(find.text('Groceries'));
        await tester.pumpAndSettle();
        await tester.binding.handlePushRoute('/i/$link');
        await tester.pumpAndSettle();
        expect(find.text('Lists'), findsOneWidget);
        await tester.tap(find.byKey(const Key('offer-join')));
        await tester.pumpAndSettle();
        expect(find.text('SMITHS'), findsOneWidget);

        // a dead link opened while the app runs: its fate, and no question
        await tester.binding.handlePushRoute('/i/${'X' * 43}');
        await tester.pumpAndSettle();
        expect(
          find.textContaining('this invitation link cannot be used'),
          findsOneWidget,
        );
        expect(find.byKey(const Key('offer-question')), findsNothing);
      },
    );

    testWidgets(
      'joins only what is shown: a second link takes the place of the first on the screen',
      (tester) async {
        final started = await start(tester, kept: token, route: '/i/$link');
        expect(
          find.text('Join the family Smiths? Anna invited you.'),
          findsOneWidget,
        );
        // another link arrives while "Join Smiths?" is on the screen
        await tester.binding.handlePushRoute('/i/$link2');
        await tester.pumpAndSettle();
        // the screen now asks about the second family, and only about it
        expect(find.textContaining('Join the family Smiths?'), findsNothing);
        expect(
          find.text('Join the family Joneses? Carl invited you.'),
          findsOneWidget,
        );
        await tester.tap(find.byKey(const Key('offer-join')));
        await tester.pumpAndSettle();
        // the yes joined the family it was said to
        expect(find.text('You are now a member of Joneses.'), findsOneWidget);
        expect(find.text('JONESES'), findsOneWidget);
        expect(find.text('SMITHS'), findsNothing);

        // and a yes to an offer that is no longer the one that waits is refused
        await tester.binding.handlePushRoute('/i/$link');
        await tester.pumpAndSettle();
        final shown = started.state.offer!;
        await started.provider.openInvitation(token: link2);
        await started.state.acceptInvitation(shown);
        await tester.pumpAndSettle();
        expect(
          find.textContaining('This invitation is no longer the one shown'),
          findsOneWidget,
        );
        expect(find.text('SMITHS'), findsNothing);
      },
    );

    testWidgets('does not outlive the session it was shown in', (tester) async {
      final started = await start(tester, kept: token, route: '/i/$link');
      expect(find.byKey(const Key('offer-question')), findsOneWidget);
      await tester.tap(find.text('Sign out'));
      await tester.pumpAndSettle();
      // signed out: nothing waits, and the sign-in screen does not speak of an invitation
      expect(started.provider.hasPendingInvitation(), isFalse);
      expect(find.text('Sign in to accept your invitation.'), findsNothing);
      // whoever signs in next is asked nothing
      await signInByPassword(tester);
      expect(find.text('Lists'), findsOneWidget);
      expect(find.byKey(const Key('offer-question')), findsNothing);
      expect(find.text('SMITHS'), findsNothing);
    });

    testWidgets('that cannot be used says so, and the sign-in stands', (
      tester,
    ) async {
      await start(tester, route: '/i/${'X' * 43}');
      await signInByPassword(tester);
      expect(find.text('Lists'), findsOneWidget);
      expect(
        find.textContaining('this invitation link cannot be used'),
        findsOneWidget,
      );
      expect(find.byKey(const Key('offer-question')), findsNothing);
      expect(find.text('SMITHS'), findsNothing);
    });

    // Review of Task 20 (Minor 2): the preview is a call of the session like any other, so the
    // service's end of the session (a 401) ends it.
    testWidgets('whose preview the service answers with the end of the session '
        'signs out', (tester) async {
      final provider = StandIn();
      final release = provider.hold('openInvitation');
      final tokens = MemoryTokenStore(token);
      final state = Account(DataState(provider), tokens, sdks: FakeSdks());
      await tester.pumpWidget(
        FamilyTodoApp(state: state, initialRoute: '/i/$link'),
      );
      final started = state.start();
      await tester.pump();
      release(
        failure(
          ErrorKind.unauthorized,
          'Your session has ended. Please sign in again.',
          sessionEnded: true,
        ),
      );
      await started;
      await tester.pumpAndSettle();
      expect(find.text('Sign in'), findsOneWidget);
      expect(await tokens.read(), isNull);
      expect(find.byKey(const Key('offer-question')), findsNothing);
    });
  });

  group('members and invitations', () {
    Future<Started> open(WidgetTester tester, {StandIn? provider}) async {
      // a tall screen: the list builds only the rows it shows
      tester.view.physicalSize = const Size(800, 3000);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final started = await start(tester, kept: token, provider: provider);
      await tester.tap(find.byKey(const ValueKey('people-1')));
      await tester.pumpAndSettle();
      expect(find.text('Members and invitations'), findsOneWidget);
      return started;
    }

    testWidgets('shows the members; an organiser invites and revokes', (
      tester,
    ) async {
      final started = await open(tester);
      expect(find.text('Kid (demo_kid)'), findsOneWidget);
      expect(find.text('Demo Mom (demo_mom)'), findsOneWidget);
      expect(find.text('No invitations yet.'), findsOneWidget);

      await tester.enterText(
        find.byKey(const Key('invite-email')),
        'not an address',
      );
      await tester.tap(find.byKey(const Key('invite-send')));
      await tester.pumpAndSettle();
      expect(
        find.text('email: an email address, such as anna@example.org'),
        findsOneWidget,
      );

      await tester.enterText(
        find.byKey(const Key('invite-email')),
        'gran@example.org',
      );
      await tester.tap(find.text('parent (may invite)'));
      await tester.tap(find.byKey(const Key('invite-send')));
      await tester.pumpAndSettle();
      expect(
        started.provider.calls,
        contains('invite 1 gran@example.org parent'),
      );
      expect(find.text('gran@example.org'), findsOneWidget);
      expect(find.text('parent · Open'), findsOneWidget);
      expect(
        find.textContaining('on its way to gran@example.org'),
        findsOneWidget,
      );

      await tester.ensureVisible(find.text('Revoke'));
      await tester.tap(find.text('Revoke'));
      await tester.pumpAndSettle();
      expect(find.text('parent · Revoked'), findsOneWidget);
      expect(find.text('Revoke'), findsNothing);
    });

    testWidgets(
      'lets a member leave, asked twice, and says why the last organiser cannot',
      (tester) async {
        final started = await open(tester);
        await tester.tap(find.byKey(const Key('leave-family')));
        await tester.pumpAndSettle();
        expect(find.text('Leave Demo family?'), findsOneWidget);
        await tester.tap(find.text('Stay'));
        await tester.pumpAndSettle();
        expect(started.provider.calls, isNot(contains('leaveFamily 1')));

        started.provider.lastOrganiser = true;
        await tester.tap(find.byKey(const Key('leave-family')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('leave-confirm')));
        await tester.pumpAndSettle();
        expect(
          find.textContaining('you are the last organiser of this family'),
          findsOneWidget,
        );
        expect(find.text('Members and invitations'), findsOneWidget);

        started.provider.lastOrganiser = false;
        await tester.tap(find.byKey(const Key('leave-family')));
        await tester.pumpAndSettle();
        await tester.tap(find.byKey(const Key('leave-confirm')));
        await tester.pumpAndSettle();
        expect(find.text('Lists'), findsOneWidget);
        expect(
          find.textContaining('You are not in a family yet.'),
          findsOneWidget,
        );
        expect(started.provider.calls, contains('leaveFamily 1'));
      },
    );

    testWidgets('shows a member who is no organiser the members only', (
      tester,
    ) async {
      await open(tester, provider: StandIn()..canInvite = false);
      expect(find.text('Kid (demo_kid)'), findsOneWidget);
      expect(
        find.text('Only an organiser of the family invites.'),
        findsOneWidget,
      );
      expect(find.byKey(const Key('invite-email')), findsNothing);
    });
  });
}
