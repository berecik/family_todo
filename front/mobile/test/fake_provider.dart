// A stand-in for the Rust provider in the widget tests. It implements the GENERATED interface
// (lib/src/rust/provider.dart): when the Rust provider changes, this stops compiling.
import 'dart:async';

import 'package:family_todo/src/rust/error.dart';
import 'package:family_todo/src/rust/provider.dart';
import 'package:family_todo/src/rust/session.dart';
import 'package:family_todo/src/rust/views.dart';

const password = 'correct horse battery staple';
const token = 'token-1';

ProviderError failure(ErrorKind kind, String message) =>
    ProviderError(kind: kind, message: message, detail: message);

const _user = SessionUser(
  id: 1,
  username: 'demo_mom',
  firstName: 'Demo',
  lastName: 'Mom',
);
const _stamp = '2026-12-01T10:00:00+00:00';

Todo _todo(
  int id,
  int listId,
  String title, {
  bool done = false,
  String? due,
  int? assignedTo,
}) => Todo(
  id: id,
  listId: listId,
  title: title,
  done: done,
  due: due,
  assignedToId: assignedTo,
  createdById: 1,
  created: _stamp,
  updated: _stamp,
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

Invitation _invitation(
  int id,
  String email,
  String role, {
  bool revoked = false,
}) => Invitation(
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

class FakeProvider implements Provider {
  String? token_;
  SignInConfig config = configured();

  /// What `signInWith` was given, in order.
  final signIns = <({String provider, String token, String? nonce})>[];
  String? _pendingLink;
  int _nonces = 0;
  bool _linkUsed = false;
  bool canInvite = true;
  var invitations_ = <InvitationState>[];
  var families_ = const [Family(id: 1, name: 'Demo family')];

  /// Set to make the next call fail with it.
  ProviderError? failNext;

  /// While set, the service is not reached: every call fails as the provider's does.
  bool offline = false;
  final calls = <String>[];
  final lists_ = <(int id, String title)>[(11, 'Chores'), (10, 'Groceries')];
  var todos_ = <Todo>[
    _todo(20, 10, 'Milk'),
    _todo(21, 10, 'Bread', due: '2026-12-24'),
    _todo(22, 10, 'Apples', assignedTo: 2),
    _todo(23, 11, 'Take out the trash'),
  ];
  int _nextId = 100;

  Completer<ProviderError?>? _gate;
  String? _held;

  /// Makes the next call whose name starts with `call` wait; the returned function lets it
  /// answer, or fail with the error given (what a provider answers late).
  void Function([ProviderError? error]) hold(String call) {
    final gate = _gate = Completer<ProviderError?>();
    _held = call;
    return ([error]) => gate.complete(error);
  }

  Future<T> _answer<T>(
    String call,
    T Function() work, {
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
      );
    }
    return work();
  }

  Todo _find(int id) => todos_.firstWhere(
    (t) => t.id == id,
    orElse: () => throw failure(ErrorKind.notFound, 'This is no longer here.'),
  );

  Todo _change(int id, {bool? done, String? title}) {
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

  @override
  Future<Session> login({required String username, required String password}) =>
      _answer('login', session: false, () {
        if (username != _user.username || password != password_) {
          throw failure(
            ErrorKind.invalidCredentials,
            "That username and password don't match.",
          );
        }
        return _session();
      });

  /// The session of a login or sign-in: the link that waited is looked at, never accepted.
  Session _session() {
    // a session there was ends with this sign-in, and the link that waited in it too
    if (token_ != null) _wait(null);
    token_ = token;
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
    return Session(
      token: token,
      expires: '2027-01-14T10:00:00+00:00',
      user: _user,
      offer: offer,
      invitationError: invitationError,
    );
  }

  /// What the good link offers.
  InvitationOffer offer = const InvitationOffer(
    offerId: '',
    familyName: 'Smiths',
    invitedBy: 'Anna',
    question: 'Join the family Smiths? Anna invited you.',
  );

  /// Set to make leaving refused, as the service refuses a family's last organiser.
  bool lastOrganiser = false;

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

  int _offers = 0;
  String _pendingOffer = '';

  /// As the provider: another link takes the place of the one that waits (a new offer id).
  void _wait(String? token) {
    _pendingLink = token;
    _pendingOffer = token == null ? '' : '${++_offers}';
  }

  @override
  Future<Joined> acceptInvitation({required String offerId}) =>
      _answer('acceptInvitation $offerId', () {
        final waited = _pendingLink;
        if (waited == null || offerId != _pendingOffer) {
          throw failure(
            ErrorKind.refused,
            'This invitation is no longer the one shown. Open its link again.',
          );
        }
        _wait(null);
        return _accept(waited);
      });

  @override
  Future<void> declineInvitation() async {
    calls.add('declineInvitation');
    _wait(null);
  }

  @override
  Future<void> leaveFamily({required int familyId}) =>
      _answer('leaveFamily $familyId', () {
        if (lastOrganiser) {
          throw failure(
            ErrorKind.refused,
            'you are the last organiser of this family and cannot leave it: invite another parent first',
          );
        }
        families_ = families_.where((f) => f.id != familyId).toList();
      });

  Joined _accept(String token) {
    if (token == link2) {
      families_ = [...families_, const Family(id: 3, name: 'Joneses')];
      return const Joined(
        familyId: 3,
        familyName: 'Joneses',
        role: 'child',
        alreadyMember: false,
        message: 'You are now a member of Joneses.',
      );
    }
    if (token != link || _linkUsed) {
      throw failure(
        ErrorKind.refused,
        'this invitation link cannot be used: it was used already, was withdrawn, or has expired',
      );
    }
    _linkUsed = true;
    families_ = [...families_, const Family(id: 2, name: 'Smiths')];
    return const Joined(
      familyId: 2,
      familyName: 'Smiths',
      role: 'child',
      alreadyMember: false,
      message: 'You are now a member of Smiths.',
    );
  }

  @override
  Future<SignInConfig> signInConfig() =>
      _answer('signInConfig', session: false, () => config);

  @override
  Future<SignInNonce> newNonce() async {
    _nonces++;
    return SignInNonce(
      nonce: 'nonce-$_nonces',
      hashed: 'hashed-nonce-$_nonces',
    );
  }

  @override
  Future<Session> signInWith({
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
        ErrorKind.signInRefused,
        'The sign-in was refused. Please try again.',
      );
    }
    return _session();
  });

  @override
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
  Future<bool> hasPendingInvitation() async => _pendingLink != null;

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

  @override
  Future<FamilyPeople> people({required int familyId}) =>
      _answer('people $familyId', _people);

  @override
  Future<FamilyPeople> invite({
    required int familyId,
    required String email,
    String? role,
  }) => _answer('invite $familyId $email ${role ?? '-'}', () {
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
  });

  @override
  Future<FamilyPeople> revokeInvitation({
    required int familyId,
    required int invitationId,
  }) => _answer('revokeInvitation $familyId $invitationId', () {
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
  });

  @override
  Future<SessionUser> resume({required String token}) =>
      _answer('resume', session: false, () {
        if (token != token_1) {
          throw failure(
            ErrorKind.unauthorized,
            'Your session has ended. Please sign in again.',
          );
        }
        token_ = token;
        return _user;
      });

  @override
  Future<SessionUser> refresh() => _answer('refresh', () => _user);

  @override
  Future<void> logout() => _answer('logout', session: false, () {
    _wait(null);
    token_ = null;
  });

  @override
  Future<List<Family>> families() => _answer('families', () => families_);

  @override
  Future<List<TodoList>> lists({required int familyId}) => _answer(
    'lists $familyId',
    () => [
      if (familyId == 1)
        for (final (id, title) in lists_)
          TodoList(
            id: id,
            familyId: 1,
            title: title,
            createdById: 1,
            created: _stamp,
            openCount: todos_.where((t) => t.listId == id && !t.done).length,
          ),
    ],
  );

  @override
  Future<List<Todo>> todos({required int listId}) =>
      _answer('todos $listId', () {
        final found = todos_.where((t) => t.listId == listId).toList();
        return [...found.where((t) => !t.done), ...found.where((t) => t.done)];
      });

  @override
  Future<Todo> addTodo({required int listId, required String title}) =>
      _answer('addTodo $listId $title', () {
        final made = _todo(_nextId++, listId, title.trim());
        todos_ = [...todos_, made];
        return made;
      });

  @override
  Future<Todo> setTodoDone({required int todoId, required bool done}) =>
      _answer('setTodoDone $todoId $done', () => _change(todoId, done: done));

  @override
  Future<Todo> renameTodo({required int todoId, required String title}) =>
      _answer('renameTodo $todoId $title', () => _change(todoId, title: title));

  @override
  Future<void> deleteTodo({required int todoId}) =>
      _answer('deleteTodo $todoId', () {
        _find(todoId);
        todos_ = todos_.where((t) => t.id != todoId).toList();
      });

  @override
  void dispose() {}

  @override
  bool get isDisposed => false;
}

const password_ = password;
const token_1 = token;
