// The one state layer over the provider, with Flutter's own notifiers. Screens read and write
// through AppState and ReadBuilder only: they never keep a row beyond what a read gave, and
// every type of the data is generated from the Rust provider (lib/src/rust/). The keys are
// `int`: the generated `PlatformInt64` on iOS and Android, the platforms of this app.
import 'package:flutter/widgets.dart';

import 'src/rust/error.dart';
import 'src/rust/provider.dart';
import 'src/rust/session.dart';
import 'signin.dart';
import 'src/rust/views.dart';
import 'token_store.dart';

/// `starting`: a kept token is being checked; `out`: show the login; `in_`: logged in.
enum Phase { starting, out, in_ }

/// What a call of the provider threw, as a ProviderError. The provider throws nothing else; a
/// fault of the bridge itself gets the one text written here.
ProviderError providerError(Object thrown) {
  if (thrown is ProviderError) return thrown;
  return ProviderError(
    kind: ErrorKind.internal,
    message: 'Something went wrong. Please try again.',
    detail: thrown.toString(),
  );
}

/// An error as a screen may show it: null for `superseded` (an answer of an earlier session,
/// which is nobody's to see). Every screen passes what it caught through this.
ProviderError? visible(ProviderError error) =>
    error.kind == ErrorKind.superseded ? null : error;

ProviderError _superseded(ProviderError error) => ProviderError(
  kind: ErrorKind.superseded,
  message: error.message,
  retryAfterSecs: error.retryAfterSecs,
  detail: error.detail,
);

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

class AppState extends ChangeNotifier {
  AppState(this.provider, this.tokens, {this.sdks = const PluginSignInSdks()});

  final Provider provider;
  final TokenStore tokens;
  final SignInSdks sdks;

  /// An invitation link waits for the sign-in.
  bool invited = false;

  /// What the invitation link offers a signed-in person: the question to ask before anybody
  /// joins. Answered with [acceptInvitation] or [declineInvitation].
  InvitationOffer? offer;

  /// What became of the invitation link, in the provider's words; `linkRefused` says it could
  /// not be used.
  String? linkNotice;
  bool linkRefused = false;

  /// A link opened before the session's start has finished: taken up when it has.
  String? _waitingLink;

  void dismissLinkNotice() {
    linkNotice = null;
    notifyListeners();
  }

  /// An invitation link was opened, with this token (a universal link / app link, at any time).
  /// Nobody joins by this. Signed in: the provider answers what the link offers, to ask the
  /// person. Signed out: it keeps the token through the sign-in. The token is given to the
  /// provider and kept nowhere else.
  Future<void> openLink(String token) async {
    if (phase == Phase.starting) {
      _waitingLink = token;
      return;
    }
    final asked = _epoch;
    // what the screen shows of a link opened before is not this link's: it goes first
    offer = null;
    notifyListeners();
    try {
      final offered = await provider.openInvitation(token: token);
      if (asked != _epoch) return;
      invited = offered == null;
      offer = offered;
      linkNotice = null;
    } catch (thrown) {
      final error = providerError(thrown);
      if (asked != _epoch || error.kind == ErrorKind.superseded) return;
      offer = null;
      linkNotice = error.message;
      linkRefused = true;
    }
    notifyListeners();
  }

  /// The person said yes to the offer shown: now, and only now, they join, and only the family
  /// that was on the screen (the provider refuses an offer that is no longer the link that
  /// waits).
  Future<void> acceptInvitation(InvitationOffer shown) async {
    final asked = _epoch;
    try {
      final joined = await provider.acceptInvitation(offerId: shown.offerId);
      if (asked != _epoch) return;
      linkNotice = joined.message;
      linkRefused = false;
    } catch (thrown) {
      final error = providerError(thrown);
      if (asked != _epoch || error.kind == ErrorKind.superseded) return;
      linkNotice = error.message;
      linkRefused = true;
    }
    offer = null;
    version++;
    notifyListeners();
  }

  /// The person said no: the token is forgotten, the service is told nothing.
  Future<void> declineInvitation() async {
    offer = null;
    notifyListeners();
    await provider.declineInvitation();
  }

  /// The user leaves a family. Throws a ProviderError (the service refuses a family's last
  /// organiser, in words to show).
  Future<void> leaveFamily(int familyId) =>
      write((p) => p.leaveFamily(familyId: familyId));

  /// Which providers the service can sign somebody in with; null when it could not be asked.
  Future<SignInConfig?> signInConfig() async {
    try {
      return await provider.signInConfig();
    } catch (_) {
      return null;
    }
  }

  /// Signs in with a provider: its SDK is given the hashed nonce, its token goes to the
  /// provider crate with the nonce itself. False when the person closed the provider's window.
  /// Throws a ProviderError, whose `message` is ready to show.
  Future<bool> signInWith(SignInProvider which, SignInConfig config) async {
    final nonce = await provider.newNonce();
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
      );
    }
    if (given == null) return false;
    final token = given.token;
    final idToken = given.isIdToken;
    await _begin(
      () => provider.signInWith(
        provider: which.name,
        token: token,
        nonce: idToken ? nonce.nonce : null,
      ),
    );
    return true;
  }

  /// A login or a sign-in: the session it gives, with the fate of the link that waited.
  Future<void> _begin(Future<Session> Function() signIn) async {
    // a new session: what is still on its way was asked in the one before
    _epoch++;
    final Session session;
    try {
      session = await signIn();
    } catch (thrown) {
      throw providerError(thrown);
    }
    await tokens.write(session.token);
    version++;
    // the link that waited: an offer to answer, or why it cannot be used. Nobody joined.
    invited = false;
    offer = session.offer;
    linkNotice = session.invitationError;
    linkRefused = session.invitationError != null;
    _set(Phase.in_, user: session.user);
  }

  Phase phase = Phase.starting;
  SessionUser? user;

  /// Why the session is not in: an ended session, or a start that did not reach the service.
  ProviderError? notice;

  /// Changes after every write and refresh: the reads run again.
  int version = 0;

  /// Counts the sessions of this app: it changes at every login and logout. An answer is acted
  /// on only in the session it was asked in.
  int _epoch = 0;

  void _set(Phase phase, {SessionUser? user, ProviderError? notice}) {
    this.phase = phase;
    this.user = user;
    this.notice = notice;
    notifyListeners();
  }

  Future<void> _ended(ProviderError? notice) async {
    _epoch++;
    // the provider forgot the link that waited in the session that ended: so does the app
    offer = null;
    invited = false;
    linkNotice = null;
    _set(Phase.out, notice: notice);
    await tokens.clear();
  }

  /// At start: continues the session of a kept token.
  Future<void> start() async {
    final asked = ++_epoch;
    _set(Phase.starting);
    final token = await tokens.read();
    if (asked != _epoch) return;
    if (token == null) {
      _set(Phase.out);
      return _takeWaitingLink();
    }
    try {
      final user = await provider.resume(token: token);
      if (asked != _epoch) return;
      _set(Phase.in_, user: user);
      await _takeWaitingLink();
    } catch (thrown) {
      final error = providerError(thrown);
      if (asked != _epoch || error.kind == ErrorKind.superseded) return;
      if (error.kind == ErrorKind.unauthorized) {
        await _ended(null);
        return _takeWaitingLink();
      }
      // not reached: the token may still be good, so it is kept and the start can be retried
      _set(Phase.starting, notice: error);
    }
  }

  Future<void> _takeWaitingLink() async {
    final link = _waitingLink;
    _waitingLink = null;
    if (link != null) await openLink(link);
  }

  /// Throws a ProviderError, whose `message` is ready to show.
  Future<void> login(String username, String password) =>
      _begin(() => provider.login(username: username, password: password));

  /// Logged out here whatever the service answers.
  Future<void> logout() async {
    await _ended(null);
    try {
      await provider.logout();
    } catch (_) {
      // the service could not be told: the token lives until it expires
    }
  }

  /// Runs a call of the provider. Throws a ProviderError.
  ///
  /// An answer of an earlier session (the provider says `superseded`; or the session of this
  /// app changed while it was on its way) says nothing about the session there is now: no
  /// logout, no notice, the kept token stays. It is passed on as `superseded`, which nobody
  /// shows. Only a refusal in the session it was asked in ends that session.
  Future<T> run<T>(Future<T> Function(Provider provider) call) async {
    final asked = _epoch;
    try {
      return await call(provider);
    } catch (thrown) {
      final error = providerError(thrown);
      if (error.kind == ErrorKind.superseded || asked != _epoch) {
        throw _superseded(error);
      }
      if (error.kind == ErrorKind.unauthorized) await _ended(error);
      throw error;
    }
  }

  /// A write: the call, then the reads are told (also after a failure: the provider may have
  /// learnt that a row is gone).
  Future<T> write<T>(Future<T> Function(Provider provider) call) async {
    try {
      return await run(call);
    } finally {
      version++;
      notifyListeners();
    }
  }

  Future<Todo> addTodo(int listId, String title) =>
      write((p) => p.addTodo(listId: listId, title: title));

  Future<Todo> setTodoDone(int todoId, bool done) =>
      write((p) => p.setTodoDone(todoId: todoId, done: done));

  Future<Todo> renameTodo(int todoId, String title) =>
      write((p) => p.renameTodo(todoId: todoId, title: title));

  Future<void> deleteTodo(int todoId) =>
      write((p) => p.deleteTodo(todoId: todoId));

  /// Invites `email` into the family (an organiser's); the service mails the link.
  Future<FamilyPeople> invite(int familyId, String email, String role) =>
      write((p) => p.invite(familyId: familyId, email: email, role: role));

  Future<FamilyPeople> revokeInvitation(int familyId, int invitationId) =>
      write(
        (p) =>
            p.revokeInvitation(familyId: familyId, invitationId: invitationId),
      );

  /// Reads the user's data again from the service.
  Future<void> refresh() => write((p) => p.refresh());
}

/// Gives the AppState to the widgets below, which rebuild when it changes.
class AppScope extends InheritedNotifier<AppState> {
  const AppScope({super.key, required AppState state, required super.child})
    : super(notifier: state);

  static AppState of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<AppScope>()!.notifier!;
}

/// Reads through the provider and builds with the answer, again whenever the data changes.
/// `data` is null until the first answer; `error` is the provider's, ready to show.
class ReadBuilder<T> extends StatefulWidget {
  const ReadBuilder({super.key, required this.read, required this.builder});

  final Future<T> Function(Provider provider) read;
  final Widget Function(BuildContext context, T? data, ProviderError? error)
  builder;

  @override
  State<ReadBuilder<T>> createState() => _ReadBuilderState<T>();
}

class _ReadBuilderState<T> extends State<ReadBuilder<T>> {
  T? _data;
  ProviderError? _error;
  int? _readVersion;
  int _asked = 0;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final state = AppScope.of(context);
    if (state.phase != Phase.in_ || state.version == _readVersion) return;
    _readVersion = state.version;
    final asked = ++_asked;
    state
        .run(widget.read)
        .then(
          (data) {
            if (mounted && asked == _asked) _answered(data, null);
          },
          onError: (Object error) {
            // a dropped answer of an earlier session changes nothing of what is shown
            final shown = visible(error as ProviderError);
            if (mounted && asked == _asked && shown != null) {
              // the service was not reached: what was read before stays on the screen beside
              // the error (the provider keeps no rows: they are the service's)
              final kept = shown.kind == ErrorKind.unavailable ? _data : null;
              _answered(kept, shown);
            }
          },
        );
  }

  void _answered(T? data, ProviderError? error) {
    setState(() {
      _data = data;
      _error = error;
    });
  }

  @override
  Widget build(BuildContext context) => widget.builder(context, _data, _error);
}
