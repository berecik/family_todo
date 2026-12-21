// Who is signed in, over the generated session (`DataState.session` of lib/generated/): the
// sign-in and its token in the platform's secure storage, the person's name, and the invitation
// link's question. What is data is read and written through the generated notifiers and writes
// in the screens; nothing here keeps a row. (django_orm_bridge 0.7 moves sign-in and invitations
// into the library.)
import 'package:flutter/widgets.dart';

import 'generated/notifiers.dart';
import 'generated/scope.dart';
import 'signin.dart';
import 'src/rust/generated/data.dart';
import 'src/rust/generated/error.dart';
import 'src/rust/session.dart';
import 'src/rust/views.dart';
import 'token_store.dart';

export 'generated/notifiers.dart'
    show Call, DataState, Phase, QueryListing, Writes, providerError;

/// An error as a screen may show it: null for `superseded` (an answer of an earlier session,
/// which is nobody's to see). Every screen passes what it caught through this.
ProviderError? visible(Object thrown) {
  final error = providerError(thrown);
  return error.kind == ErrorKind.superseded ? null : error;
}

/// An invitation link's path: `/i/<token>`. The token of a link, or null.
String? linkToken(String? route) {
  final found = RegExp(r'^/i/([A-Za-z0-9_-]{43})/?$').firstMatch(route ?? '');
  return found?.group(1);
}

/// The providers a sign-in screen offers.
enum SignInProvider {
  google('Google'),
  apple('Apple'),
  facebook('Facebook');

  const SignInProvider(this.label);
  final String label;
}

class Account extends ChangeNotifier {
  Account(this.state, this.tokens, {this.sdks = const PluginSignInSdks()}) {
    _phase = state.session.phase;
    state.session.addListener(_sessionChanged);
  }

  final DataState state;
  final TokenStore tokens;
  final SignInSdks sdks;

  Data get data => state.data;

  SessionUser? user;

  /// A start that did not reach the service (the token is kept: try again).
  ProviderError? _startNotice;

  /// An invitation link waits for the sign-in.
  bool invited = false;

  /// What the invitation link offers a signed-in person: asked before anybody joins.
  InvitationOffer? offer;

  /// What became of the invitation link, in the provider's words; `linkRefused` says it could
  /// not be used.
  String? linkNotice;
  bool linkRefused = false;

  /// A link opened before the session's start has finished: taken up when it has.
  String? _waitingLink;
  Phase _phase = Phase.starting;
  bool _disposed = false;

  /// `in_` once the service said who is signed in.
  Phase get phase => switch (state.session.phase) {
    Phase.out => Phase.out,
    Phase.in_ when user != null => Phase.in_,
    _ => Phase.starting,
  };

  /// Why the session is not in: the session the service ended, or a start that did not reach
  /// the service.
  ProviderError? get notice =>
      state.session.phase == Phase.out ? state.session.notice : _startNotice;

  void _tell() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    state.session.removeListener(_sessionChanged);
    super.dispose();
  }

  /// The session ended (here, or the service ended it): its token and what it showed go.
  void _sessionChanged() {
    final was = _phase;
    _phase = state.session.phase;
    if (was == Phase.in_ && _phase == Phase.out) {
      user = null;
      offer = null;
      invited = false;
      linkNotice = null;
      _startNotice = null;
      tokens.clear();
    }
    _tell();
  }

  void dismissLinkNotice() {
    linkNotice = null;
    _tell();
  }

  /// At start: continues the session of a kept token.
  Future<void> start() async {
    _startNotice = null;
    final token = await tokens.read();
    if (token == null) {
      state.session.end();
    } else {
      state.session.start(token);
      await _welcome();
    }
    final link = _waitingLink;
    _waitingLink = null;
    if (link != null) await openLink(link);
  }

  /// The session just started: who it is, and the question of the link that waited.
  Future<void> _welcome() async {
    final Session welcomed;
    try {
      welcomed = await state.writes.call((session) => session.welcome());
    } catch (thrown) {
      final error = visible(thrown);
      // not reached: the token may still be good, so it is kept and the start can be retried
      if (error != null && !error.sessionEnded) _startNotice = error;
      _tell();
      return;
    }
    user = welcomed.user;
    invited = false;
    offer = welcomed.offer;
    linkNotice = welcomed.invitationError;
    linkRefused = welcomed.invitationError != null;
    _tell();
  }

  /// An invitation link was opened, with this token (a universal link / app link, at any time).
  /// Nobody joins by this. Signed in: the provider answers what the link offers, to ask the
  /// person. Signed out: it keeps the token through the sign-in. The token is given to the
  /// provider and kept nowhere else.
  Future<void> openLink(String token) async {
    if (phase == Phase.starting && _startNotice == null) {
      _waitingLink = token;
      return;
    }
    final asked = state.session.id;
    // what the screen shows of a link opened before is not this link's: it goes first
    offer = null;
    _tell();
    try {
      // asked like any call of the session: the service's end of it (a 401) ends it
      final offered = await state.writes.call(
        (session) => session.openInvitation(token: token),
      );
      if (asked != state.session.id) return;
      invited = offered == null;
      offer = offered;
      linkNotice = null;
    } catch (thrown) {
      final error = visible(thrown);
      if (asked != state.session.id || error == null) return;
      offer = null;
      linkNotice = error.message;
      linkRefused = true;
    }
    _tell();
  }

  /// The person said yes to the offer shown: now, and only now, they join, and only the family
  /// that was on the screen (the provider refuses an offer that is no longer the link that
  /// waits).
  Future<void> acceptInvitation(InvitationOffer shown) async {
    try {
      final joined = await state.writes.call(
        (session) => session.acceptInvitation(offerId: shown.offerId),
      );
      linkNotice = joined.message;
      linkRefused = false;
    } catch (thrown) {
      final error = visible(thrown);
      if (error == null) return;
      linkNotice = error.message;
      linkRefused = true;
    }
    offer = null;
    _tell();
  }

  /// The person said no: the token is forgotten, the service is told nothing.
  void declineInvitation() {
    offer = null;
    _tell();
    data.declineInvitation();
  }

  /// Which providers the service can sign somebody in with; null when it could not be asked.
  Future<SignInConfig?> signInConfig() async {
    try {
      return await data.signInConfig();
    } catch (_) {
      return null;
    }
  }

  /// Throws a ProviderError, whose `message` is ready to show.
  Future<void> login(String username, String password) =>
      _signIn(data.login(username: username, password: password));

  /// Signs in with a provider: its SDK is given the hashed nonce, its token goes to the
  /// provider crate with the nonce itself. False when the person closed the provider's window.
  /// Throws a ProviderError, whose `message` is ready to show.
  Future<bool> signInWith(SignInProvider which, SignInConfig config) async {
    final nonce = data.newNonce();
    final ProviderToken? given;
    try {
      given = await switch (which) {
        SignInProvider.google => sdks.google(
          iosClientId: config.googleIosClientId,
          webClientId: config.googleWebClientId,
          hashedNonce: nonce.hashed,
        ),
        SignInProvider.apple => sdks.apple(hashedNonce: nonce.hashed),
        SignInProvider.facebook => sdks.facebook(hashedNonce: nonce.hashed),
      };
    } catch (thrown) {
      // the provider's SDK failed (not set up in this build, no network): never a token's text
      throw ProviderError(
        kind: ErrorKind.internal,
        message: 'Sign-in with ${which.label} could not be opened.',
        detail: thrown.runtimeType.toString(),
        sessionEnded: false,
      );
    }
    if (given == null) return false;
    await _signIn(
      data.signInWith(
        provider: which.name,
        token: given.token,
        nonce: given.isIdToken ? nonce.nonce : null,
      ),
    );
    return true;
  }

  /// A login or a sign-in: its token kept, the session started with it, then welcomed.
  Future<void> _signIn(Future<SignedIn> signIn) async {
    final SignedIn signed;
    try {
      signed = await signIn;
    } catch (thrown) {
      throw providerError(thrown);
    }
    await tokens.write(signed.token);
    _startNotice = null;
    state.session.start(signed.token);
    await _welcome();
  }

  /// Signed out here whatever the service answers.
  Future<void> logout() async {
    final ended = data.session();
    state.session.end();
    try {
      await ended.logout();
    } catch (_) {
      // the service could not be told: the token lives until it expires
    }
  }
}

/// Gives the Account to the widgets below, which rebuild when it changes.
class AccountScope extends InheritedNotifier<Account> {
  const AccountScope({
    super.key,
    required Account account,
    required super.child,
  }) : super(notifier: account);

  static Account of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<AccountScope>()!.notifier!;
}

/// A generated notifier (`QueryListing`, `Call`) held for as long as the widget is in the tree
/// (made from the `DataState` of the `DataRoot` above, disposed with the widget), and the widget
/// built again whenever it changes.
class Reading<N extends ChangeNotifier> extends StatefulWidget {
  const Reading({super.key, required this.create, required this.builder});

  final N Function(DataState state) create;
  final Widget Function(BuildContext context, N reading) builder;

  @override
  State<Reading<N>> createState() => _ReadingState<N>();
}

class _ReadingState<N extends ChangeNotifier> extends State<Reading<N>> {
  late final N _reading = widget.create(DataScope.read(context));

  @override
  void dispose() {
    _reading.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: _reading,
    builder: (context, _) => widget.builder(context, _reading),
  );
}
