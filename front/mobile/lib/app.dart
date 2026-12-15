import 'package:material_ui/material_ui.dart';

import 'screens/lists.dart';
import 'screens/login.dart';
import 'state.dart';
import 'theme.dart';

class FamilyTodoApp extends StatefulWidget {
  const FamilyTodoApp({super.key, required this.state});

  final AppState state;

  @override
  State<FamilyTodoApp> createState() => _FamilyTodoAppState();
}

class _FamilyTodoAppState extends State<FamilyTodoApp> {
  final _navigator = GlobalKey<NavigatorState>();

  @override
  void initState() {
    super.initState();
    widget.state.addListener(_sessionChanged);
  }

  @override
  void dispose() {
    widget.state.removeListener(_sessionChanged);
    super.dispose();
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
    return AppScope(
      state: widget.state,
      child: MaterialApp(
        title: 'Family Todo',
        debugShowCheckedModeBanner: false,
        navigatorKey: _navigator,
        theme: theme(Brightness.light),
        darkTheme: theme(Brightness.dark),
        home: const _Home(),
      ),
    );
  }
}

/// The first route: the session decides what it shows.
class _Home extends StatelessWidget {
  const _Home();

  @override
  Widget build(BuildContext context) {
    return switch (AppScope.of(context).phase) {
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
    final state = AppScope.of(context);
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
