import 'package:material_ui/material_ui.dart';

import 'account.dart';
import 'generated/scope.dart';
import 'screens/lists.dart';
import 'screens/login.dart';
import 'theme.dart';

class FamilyTodoApp extends StatefulWidget {
  const FamilyTodoApp({super.key, required this.state, this.initialRoute});

  /// Who is signed in, over the generated `DataState` the screens' notifiers share.
  final Account state;

  /// The route the app is opened with (the tests give an invitation link's path); without it,
  /// the platform's: the path of the link that opened the app, or `/`.
  final String? initialRoute;

  @override
  State<FamilyTodoApp> createState() => _FamilyTodoAppState();
}

class _FamilyTodoAppState extends State<FamilyTodoApp>
    with WidgetsBindingObserver {
  final _navigator = GlobalKey<NavigatorState>();

  @override
  void initState() {
    super.initState();
    widget.state.addListener(_sessionChanged);
    // registered before the app's own navigator: an invitation link is taken here, not pushed
    WidgetsBinding.instance.addObserver(this);
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    widget.state.removeListener(_sessionChanged);
    super.dispose();
  }

  /// A link opened while the app runs: an invitation's token goes to the state, and the app
  /// shows its first route, which says what became of it.
  @override
  Future<bool> didPushRouteInformation(RouteInformation information) async {
    final token = linkToken(information.uri.path);
    if (token == null) return false;
    _navigator.currentState?.popUntil((route) => route.isFirst);
    await widget.state.openLink(token);
    return true;
  }

  /// A session that ends (on any screen) leaves nothing of it open: back to the first route,
  /// which then shows the login.
  void _sessionChanged() {
    if (widget.state.phase != Phase.in_) {
      _navigator.currentState?.popUntil((route) => route.isFirst);
    }
  }

  @override
  Widget build(BuildContext context) {
    return DataScope(
      state: widget.state.state,
      child: AccountScope(
        account: widget.state,
        child: MaterialApp(
          title: 'Family Todo',
          debugShowCheckedModeBanner: false,
          navigatorKey: _navigator,
          theme: theme(Brightness.light),
          darkTheme: theme(Brightness.dark),
          initialRoute: widget.initialRoute,
          // An invitation link (https://<host>/i/<token>, a universal link on iOS, an app link on
          // Android) that starts the app arrives as its initial route `/i/<token>`; one opened
          // while the app runs arrives in `didPushRouteInformation` below. Its token goes to the
          // state at once and the route shown is the home: the token is in no route, no history
          // and no restoration data.
          onGenerateInitialRoutes: (initial) => [_route(initial)],
          onGenerateRoute: _route,
        ),
      ),
    );
  }

  Route<void> _route(Object? asked) {
    final name = asked is RouteSettings ? asked.name : asked as String?;
    final token = linkToken(name);
    if (token != null) widget.state.openLink(token);
    return MaterialPageRoute<void>(
      settings: const RouteSettings(name: '/'),
      builder: (_) => const _Home(),
    );
  }
}

/// The first route: the session decides what it shows.
class _Home extends StatelessWidget {
  const _Home();

  @override
  Widget build(BuildContext context) {
    return switch (AccountScope.of(context).phase) {
      Phase.in_ => const ListsScreen(),
      Phase.out => const LoginScreen(),
      Phase.starting => const _Starting(),
    };
  }
}

class _Starting extends StatelessWidget {
  const _Starting();

  @override
  Widget build(BuildContext context) {
    final state = AccountScope.of(context);
    final notice = state.notice;
    return Scaffold(
      body: Center(
        child: Padding(
          padding: const EdgeInsets.all(24),
          child: notice == null
              ? Text(
                  'Opening Family Todo…',
                  style: TextStyle(color: Palette.of(context).muted),
                )
              : Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    ErrorNotice(notice.message),
                    const SizedBox(height: 16),
                    FilledButton(
                      onPressed: state.start,
                      child: const Text('Try again'),
                    ),
                  ],
                ),
        ),
      ),
    );
  }
}
