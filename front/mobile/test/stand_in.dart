// The widget tests' provider: the generated `Data` and `DataSession` interfaces
// (lib/src/rust/generated/data.dart: when the Rust provider changes, this stops compiling), on
// rows of its own, with the service's side (sign-in, invitations) and the faults of a network
// (offline, a late answer, a session ended elsewhere). The real provider on rows in memory
// (`Data.inMemory`) is not used here: its answers come on the provider's threads, outside a
// widget test's clock, and rows in memory keep a list's `open_count` and give a new todo no
// defaults (the web app's tests run on it: front/web/src/testing/standIn.tsx).
import 'dart:async';
import 'dart:convert';

import 'package:family_todo/src/rust/generated/data.dart';
import 'package:family_todo/src/rust/generated/error.dart';
import 'package:family_todo/src/rust/generated/views.dart';
import 'package:family_todo/src/rust/session.dart';
import 'package:family_todo/src/rust/views.dart';

const password = 'correct horse battery staple';
const token = 'token-1';

ProviderError failure(
  ErrorKind kind,
  String message, {
  String? code,
  bool sessionEnded = false,
}) => ProviderError(
  kind: kind,
  message: message,
  detail: message,
  code: code,
  sessionEnded: sessionEnded,
);

const _user = SessionUser(
  id: 1,
  username: 'demo_mom',
  firstName: 'Demo',
  lastName: 'Mom',
);
const _stamp = '2026-12-01T10:00:00+00:00';

TodoView _todo(
  int id,
  int listId,
  String title, {
  bool done = false,
  String? due,
  int? assignedTo,
}) => TodoView(
  id: id,
  listId: listId,
  title: title,
  done: done,
  due: due,
  assignedToId: assignedTo,
  createdById: 1,
  created: _stamp,
  updated: _stamp,
  cleanedTitle: title.trim(),
  label: done ? '✓ $title' : title,
  isAssigned: assignedTo != null,
);

/// The tokens of the stand-in's two good invitation links: into "Smiths", and into "Joneses".
final link = 'L' * 43;
final link2 = 'M' * 43;

/// The ID token the stand-in takes from any provider, with the nonce it gave.
const idToken = 'id-token-of-demo-mom';

SignInConfig configured({
  bool google = false,
  bool apple = false,
  bool facebook = false,
  bool passwordLogin =
      true, // the stand-in is a development service, as the demo
}) => SignInConfig(
  passwordLogin: passwordLogin,
  googleConfigured: google,
  googleWebClientId: google ? 'web.apps.example' : null,
  googleIosClientId: google ? 'ios.apps.example' : null,
  appleConfigured: apple,
  appleBundleId: apple ? 'org.example.todo' : null,
  facebookConfigured: facebook,
  facebookAppId: facebook ? '1234567890' : null,
  anyConfigured: google || apple || facebook,
  notConfigured: [
    if (!google) 'Google',
    if (!apple) 'Apple',
    if (!facebook) 'Facebook',
  ],
);

InvitationView _invitation(
  int id,
  String email,
  String role, {
  bool revoked = false,
}) => InvitationView(
  id: id,
  familyId: 1,
  email: email,
  role: role,
  invitedById: 1,
  created: _stamp,
  expires: '2026-12-08T10:00:00+00:00',
  revokedAt: revoked ? _stamp : null,
  isPending: !revoked,
);

/// The value an `exact` lookup of `field` asks, in the query's JSON form (null: not asked).
int? _asked(String query, String field) {
  final filter = (jsonDecode(query) as Map<String, Object?>)['filter'];
  if (filter is! Map<String, Object?>) return null;
  final lookup = filter['lookup'];
  if (lookup is! Map<String, Object?> || lookup['field'] != field) return null;
  return int.parse('${lookup['value']}');
}

class StandIn implements Data {
  /// The token the service takes; null: nobody is signed in, or the session ended elsewhere.
  String? token_;
  SignInConfig config = configured();

  /// What `signInWith` was given, in order.
  final signIns = <({String provider, String token, String? nonce})>[];
  String? _pendingLink;
  int _nonces = 0;
  bool _linkUsed = false;
  bool canInvite = true;
  var invitations_ = <InvitationState>[];
  var families_ = const [FamilyView(id: 1, name: 'Demo family')];

  /// Set to make the next call fail with it.
  ProviderError? failNext;

  /// While set, the service is not reached: every call fails as the provider's does.
  bool offline = false;
  final calls = <String>[];
  final lists_ = <(int id, String title)>[(11, 'Chores'), (10, 'Groceries')];
  var todos_ = <TodoView>[
    _todo(20, 10, 'Milk'),
    _todo(21, 10, 'Bread', due: '2026-12-24'),
    _todo(22, 10, 'Apples', assignedTo: 2),
    _todo(23, 11, 'Take out the trash'),
  ];
  int _nextId = 100;

  Completer<ProviderError?>? _gate;
  String? _held;

  /// What the good link offers.
  InvitationOffer offer = const InvitationOffer(
    offerId: '',
    familyName: 'Smiths',
    invitedBy: 'Anna',
    question: 'Join the family Smiths? Anna invited you.',
  );

  /// Set to make leaving refused, as the service refuses a family's last organiser.
  bool lastOrganiser = false;

  int _offers = 0;
  String _pendingOffer = '';

  /// Makes the next call whose name starts with `call` wait; the returned function lets it
  /// answer, or fail with the error given (what a provider answers late).
  void Function([ProviderError? error]) hold(String call) {
    final gate = _gate = Completer<ProviderError?>();
    _held = call;
    return ([error]) => gate.complete(error);
  }

  Future<T> _answer<T>(
    String call,
    FutureOr<T> Function() work, {
    bool session = true,
  }) async {
    calls.add(call);
    await Future<void>.value();
    final held = _held;
    if (held != null && call.startsWith(held)) {
      _held = null;
      final error = await _gate!.future;
      if (error != null) throw error;
    }
    if (offline) {
      throw failure(
        ErrorKind.unavailable,
        "Can't reach the server. Nothing was changed; check your connection and try again.",
      );
    }
    final fail = failNext;
    if (fail != null) {
      failNext = null;
      throw fail;
    }
    if (session && token_ == null) {
      throw failure(
        ErrorKind.unauthorized,
        'Your session has ended. Please sign in again.',
        sessionEnded: true,
      );
    }
    return work();
  }

  TodoView _find(int id) => todos_.firstWhere(
    (t) => t.id == id,
    orElse: () => throw failure(ErrorKind.notFound, 'This is no longer here.'),
  );

  TodoView _change(int id, {bool? done, String? title}) {
    final old = _find(id);
    final next = _todo(
      old.id,
      old.listId,
      title ?? old.title,
      done: done ?? old.done,
      due: old.due,
      assignedTo: old.assignedToId,
    );
    todos_ = [for (final t in todos_) t.id == id ? next : t];
    return next;
  }

  // --- what a front asks of `Data`

  @override
  void start({String? token}) {
    // the service takes its own token, and no other
    if (token == token_1) token_ = token;
  }

  @override
  void end() {}

  @override
  DataSession session() => _Session(this);

  @override
  bool isCurrent({required DataSession session}) => true;

  SignedIn _signed() {
    // a session there was ends with this sign-in, and the link that waited in it too
    if (token_ != null) _wait(null);
    token_ = token;
    return const SignedIn(token: token, expires: '2027-01-14T10:00:00+00:00');
  }

  @override
  Future<SignedIn> login({
    required String username,
    required String password,
  }) => _answer('login', session: false, () {
    if (username != _user.username || password != password_) {
      throw failure(
        ErrorKind.app,
        "That username and password don't match.",
        code: 'invalid_credentials',
      );
    }
    return _signed();
  });

  @override
  Future<SignInConfig> signInConfig() =>
      _answer('signInConfig', session: false, () => config);

  @override
  SignInNonce newNonce() {
    _nonces++;
    return SignInNonce(
      nonce: 'nonce-$_nonces',
      hashed: 'hashed-nonce-$_nonces',
    );
  }

  @override
  Future<SignedIn> signInWith({
    required String provider,
    required String token,
    String? nonce,
  }) => _answer('signInWith $provider', session: false, () {
    signIns.add((provider: provider, token: token, nonce: nonce));
    // an ID token goes with the nonce of this sign-in; an access token goes alone
    final good = token == idToken
        ? nonce == 'nonce-$_nonces'
        : token == 'facebook-access-token' && nonce == null;
    if (!good) {
      throw failure(
        ErrorKind.app,
        'The sign-in was refused. Please try again.',
        code: 'sign_in_refused',
      );
    }
    return _signed();
  });

  @override
  void declineInvitation() {
    calls.add('declineInvitation');
    _wait(null);
  }

  @override
  bool hasPendingInvitation() => _pendingLink != null;

  /// As a session's `openInvitation` (a link opened while the app is somewhere else).
  Future<InvitationOffer?> openInvitation({required String token}) =>
      _answer('openInvitation', session: false, () {
        _wait(token);
        if (token_ == null) return null;
        try {
          return _preview(token);
        } on ProviderError {
          _wait(null);
          rethrow;
        }
      });

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;

  @override
  Object? noSuchMethod(Invocation invocation) =>
      throw UnimplementedError('the stand-in has no ${invocation.memberName}');

  // --- the service's side

  Session _welcome() {
    InvitationOffer? offer;
    String? invitationError;
    final waited = _pendingLink;
    if (waited != null) {
      try {
        offer = _preview(waited);
      } on ProviderError catch (error) {
        _wait(null);
        invitationError = error.message;
      }
    }
    return Session(user: _user, offer: offer, invitationError: invitationError);
  }

  InvitationOffer _preview(String token) {
    if ((token != link && token != link2) || (token == link && _linkUsed)) {
      throw failure(
        ErrorKind.refused,
        'this invitation link cannot be used: it was used already, was withdrawn, or has expired',
      );
    }
    return InvitationOffer(
      offerId: _pendingOffer,
      familyName: token == link2 ? 'Joneses' : offer.familyName,
      invitedBy: offer.invitedBy,
      question: token == link2
          ? 'Join the family Joneses? Carl invited you.'
          : offer.question,
    );
  }

  /// As the provider: another link takes the place of the one that waits (a new offer id).
  void _wait(String? token) {
    _pendingLink = token;
    _pendingOffer = token == null ? '' : '${++_offers}';
  }

  Joined _accept(String offerId) {
    final waited = _pendingLink;
    if (waited == null || offerId != _pendingOffer) {
      throw failure(
        ErrorKind.app,
        'This invitation is no longer the one shown. Open its link again.',
        code: 'not_the_offer_shown',
      );
    }
    _wait(null);
    if (waited == link2) {
      families_ = [...families_, const FamilyView(id: 3, name: 'Joneses')];
      return const Joined(
        familyId: 3,
        familyName: 'Joneses',
        role: 'child',
        alreadyMember: false,
        message: 'You are now a member of Joneses.',
      );
    }
    if (waited != link || _linkUsed) {
      throw failure(
        ErrorKind.refused,
        'this invitation link cannot be used: it was used already, was withdrawn, or has expired',
      );
    }
    _linkUsed = true;
    families_ = [...families_, const FamilyView(id: 2, name: 'Smiths')];
    return const Joined(
      familyId: 2,
      familyName: 'Smiths',
      role: 'child',
      alreadyMember: false,
      message: 'You are now a member of Smiths.',
    );
  }

  FamilyPeople _people() => FamilyPeople(
    members: const [
      Member(
        id: 3,
        username: 'demo_kid',
        firstName: 'Kid',
        lastName: '',
        role: 'child',
      ),
      Member(
        id: 1,
        username: 'demo_mom',
        firstName: 'Demo',
        lastName: 'Mom',
        role: 'parent',
      ),
    ],
    canInvite: canInvite,
    invitations: canInvite ? invitations_ : const [],
  );

  FamilyPeople _invite(String email, String? role) {
    if (!email.contains('@')) {
      throw failure(
        ErrorKind.refused,
        'email: an email address, such as anna@example.org',
      );
    }
    invitations_ = [
      InvitationState(
        invitation: _invitation(_nextId++, email, role ?? 'child'),
        isOpen: true,
        status: 'Open',
      ),
      ...invitations_,
    ];
    return _people();
  }

  FamilyPeople _revoke(int invitationId) {
    invitations_ = [
      for (final state in invitations_)
        state.invitation.id == invitationId
            ? InvitationState(
                invitation: _invitation(
                  invitationId,
                  state.invitation.email,
                  state.invitation.role,
                  revoked: true,
                ),
                isOpen: false,
                status: 'Revoked',
              )
            : state,
    ];
    return _people();
  }

  List<TodoListView> _lists(String query) {
    final familyId = _asked(query, 'family_id');
    return [
      if (familyId == null || familyId == 1)
        for (final (id, title) in lists_)
          TodoListView(
            id: id,
            familyId: 1,
            title: title,
            createdById: 1,
            created: _stamp,
            cleanedTitle: title,
            openCount: todos_.where((t) => t.listId == id && !t.done).length,
          ),
    ];
  }

  List<TodoView> _todos(String query) {
    final listId = _asked(query, 'list_id');
    final found = todos_.where((t) => listId == null || t.listId == listId);
    return [...found.where((t) => !t.done), ...found.where((t) => t.done)];
  }
}

/// A session of the stand-in: the service's side and the rows, behind the network's faults.
class _Session implements DataSession {
  _Session(this.s);

  final StandIn s;

  @override
  Future<Session> welcome() => s._answer('welcome', s._welcome);

  @override
  Future<SessionUser> me() => s._answer('me', () => _user);

  @override
  Future<void> logout() => s._answer('logout', session: false, () {
    s._wait(null);
    s.token_ = null;
  });

  @override
  Future<InvitationOffer?> openInvitation({required String token}) =>
      s.openInvitation(token: token);

  @override
  Future<Joined> acceptInvitation({required String offerId}) =>
      s._answer('acceptInvitation $offerId', () => s._accept(offerId));

  @override
  Future<void> leaveFamily({required int familyId}) =>
      s._answer('leaveFamily $familyId', () {
        if (s.lastOrganiser) {
          throw failure(
            ErrorKind.refused,
            'you are the last organiser of this family and cannot leave it: invite another parent first',
          );
        }
        s.families_ = s.families_.where((f) => f.id != familyId).toList();
      });

  @override
  Future<FamilyPeople> people({required int familyId}) =>
      s._answer('people $familyId', s._people);

  @override
  Future<FamilyPeople> invite({
    required int familyId,
    required String email,
    String? role,
  }) => s._answer(
    'invite $familyId $email ${role ?? '-'}',
    () => s._invite(email, role),
  );

  @override
  Future<FamilyPeople> revokeInvitation({
    required int familyId,
    required int invitationId,
  }) => s._answer(
    'revokeInvitation $familyId $invitationId',
    () => s._revoke(invitationId),
  );

  @override
  Future<List<FamilyView>> listFamily({required String query}) =>
      s._answer('listFamily', () => s.families_);

  @override
  Future<List<TodoListView>> listTodoList({required String query}) =>
      s._answer('listTodoList', () => s._lists(query));

  @override
  Future<List<TodoView>> listTodo({required String query}) => s._answer(
    'listTodo ${_asked(query, 'list_id') ?? '-'}',
    () => s._todos(query),
  );

  @override
  Future<TodoView> addTodo({required int listId, required String title}) =>
      s._answer('addTodo $listId $title', () {
        final made = _todo(s._nextId++, listId, title.trim());
        s.todos_ = [...s.todos_, made];
        return made;
      });

  @override
  Future<TodoView> updateTodo({
    required int pk,
    required TodoChanges changes,
  }) => s._answer(
    'updateTodo $pk${changes.done == null ? '' : ' done=${changes.done}'}',
    () => s._change(pk, done: changes.done, title: changes.title),
  );

  @override
  Future<TodoView> renameTodo({required int todoId, required String title}) =>
      s._answer(
        'renameTodo $todoId $title',
        () => s._change(todoId, title: title),
      );

  @override
  Future<int> deleteTodo({required int pk}) => s._answer('deleteTodo $pk', () {
    s._find(pk);
    s.todos_ = s.todos_.where((t) => t.id != pk).toList();
    return 1;
  });

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;

  @override
  Object? noSuchMethod(Invocation invocation) =>
      throw UnimplementedError('the stand-in has no ${invocation.memberName}');
}

const password_ = password;
const token_1 = token;
