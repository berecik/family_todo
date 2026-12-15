// The one state layer over the provider, with Flutter's own notifiers. Screens read and write
// through AppState and ReadBuilder only: they never keep a row beyond what a read gave, and
// every type of the data is generated from the Rust provider (lib/src/rust/). The keys are
// `int`: the generated `PlatformInt64` on iOS and Android, the platforms of this app.
import 'package:flutter/widgets.dart';

import 'src/rust/error.dart';
import 'src/rust/provider.dart';
import 'src/rust/session.dart';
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

class AppState extends ChangeNotifier {
  AppState(this.provider, this.tokens);

  final Provider provider;
  final TokenStore tokens;

  Phase phase = Phase.starting;
  SessionUser? user;

  /// Why the session is not in: an ended session, or a start that did not reach the service.
  ProviderError? notice;

  /// Changes after every write and refresh: the reads run again.
  int version = 0;

  void _set(Phase phase, {SessionUser? user, ProviderError? notice}) {
    this.phase = phase;
    this.user = user;
    this.notice = notice;
    notifyListeners();
  }

  Future<void> _ended(ProviderError? notice) async {
    _set(Phase.out, notice: notice);
    await tokens.clear();
  }

  /// At start: continues the session of a kept token.
  Future<void> start() async {
    _set(Phase.starting);
    final token = await tokens.read();
    if (token == null) return _set(Phase.out);
    try {
      _set(Phase.in_, user: await provider.resume(token: token));
    } catch (thrown) {
      final error = providerError(thrown);
      if (error.kind == ErrorKind.unauthorized) return _ended(null);
      // not reached: the token may still be good, so it is kept and the start can be retried
      _set(Phase.starting, notice: error);
    }
  }

  /// Throws a ProviderError, whose `message` is ready to show.
  Future<void> login(String username, String password) async {
    final Session session;
    try {
      session = await provider.login(username: username, password: password);
    } catch (thrown) {
      throw providerError(thrown);
    }
    await tokens.write(session.token);
    version++;
    _set(Phase.in_, user: session.user);
  }

  /// Logged out here whatever the service answers.
  Future<void> logout() async {
    await _ended(null);
    try {
      await provider.logout();
    } catch (_) {
      // the service could not be told: the token lives until it expires
    }
  }

  /// Runs a call of the provider; an ended session shows the login. Throws a ProviderError.
  Future<T> run<T>(Future<T> Function(Provider provider) call) async {
    try {
      return await call(provider);
    } catch (thrown) {
      final error = providerError(thrown);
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
            if (mounted && asked == _asked) {
              _answered(null, error as ProviderError);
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
