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

class FakeProvider implements Provider {
  String? token_;

  /// Set to make the next call fail with it.
  ProviderError? failNext;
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
        token_ = token;
        return const Session(
          token: token,
          expires: '2027-01-14T10:00:00+00:00',
          user: _user,
        );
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
  Future<void> logout() =>
      _answer('logout', session: false, () => token_ = null);

  @override
  Future<List<Family>> families() =>
      _answer('families', () => const [Family(id: 1, name: 'Demo family')]);

  @override
  Future<List<TodoList>> lists({required int familyId}) => _answer(
    'lists $familyId',
    () => [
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
