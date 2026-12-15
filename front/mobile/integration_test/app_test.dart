// The app on a device with the REAL Rust provider, against the real stack (PostgreSQL, Django's
// seed, the Rust service). Run through `make front-mobile-e2e DEVICE=<id>`, which gives
// API_URL, DEMO_USER and DEMO_PASSWORD as --dart-define.
import 'package:family_todo/app.dart';
import 'package:family_todo/config.dart';
import 'package:family_todo/src/rust/frb_generated.dart';
import 'package:family_todo/src/rust/provider.dart';
import 'package:family_todo/state.dart';
import 'package:family_todo/token_store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:integration_test/integration_test.dart';
import 'package:material_ui/material_ui.dart';

const username = String.fromEnvironment('DEMO_USER');
const password = String.fromEnvironment('DEMO_PASSWORD');

/// Pumps until `finder` finds something: the answers come from a real service.
Future<void> pumpUntil(
  WidgetTester tester,
  Finder finder, {
  String? reason,
}) async {
  for (var i = 0; i < 200; i++) {
    await tester.pump(const Duration(milliseconds: 50));
    if (finder.evaluate().isNotEmpty) {
      // let a route's transition end: the route below is then off stage, and not found
      await tester.pumpAndSettle();
      return;
    }
  }
  fail('never appeared: ${reason ?? finder}');
}

Finder checkbox(String label) => find.descendant(
  of: find.ancestor(of: find.text(label), matching: find.byType(InkWell)),
  matching: find.byType(Checkbox),
);

void main() {
  IntegrationTestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('logs in, completes a todo, and resumes with the kept token', (
    tester,
  ) async {
    expect(password, isNotEmpty, reason: 'run through make front-mobile-e2e');
    await RustLib.init();
    const tokens = SecureTokenStore();
    await tokens.clear();

    final provider = await Provider.open(baseUrl: apiUrl());
    final state = AppState(provider, tokens);
    await tester.pumpWidget(FamilyTodoApp(state: state));
    await state.start();
    await pumpUntil(tester, find.text('Sign in'));

    // a wrong password first: the service's refusal, in the provider's words
    await tester.enterText(find.byKey(const Key('username')), username);
    await tester.enterText(
      find.byKey(const Key('password')),
      'not the password',
    );
    await tester.tap(find.text('Sign in'));
    await pumpUntil(
      tester,
      find.text("That username and password don't match."),
    );

    await tester.enterText(find.byKey(const Key('password')), password);
    await tester.tap(find.text('Sign in'));
    await pumpUntil(tester, find.text('Groceries'));
    expect(find.text('DEMO FAMILY'), findsOneWidget);
    expect(
      find.text('3 open'),
      findsOneWidget,
      reason: "Groceries, by Django's open_count",
    );
    expect(find.text('2 open'), findsOneWidget, reason: 'Chores');

    await tester.tap(find.text('Groceries'));
    await pumpUntil(tester, find.text('Milk'));
    expect(find.text('Bread'), findsOneWidget);
    expect(
      find.text('Assigned'),
      findsOneWidget,
      reason: 'Apples is assigned in the seed',
    );

    await tester.tap(checkbox('Milk'));
    await pumpUntil(
      tester,
      find.text('✓ Milk'),
      reason: "Django's label of a done todo",
    );
    expect(tester.widget<Checkbox>(checkbox('✓ Milk')).value, isTrue);
    expect(find.text('2 open'), findsOneWidget);

    await tester.pageBack();
    await pumpUntil(tester, find.text('Lists'));
    expect(
      find.text('2 open'),
      findsNWidgets(2),
      reason: 'Groceries has 2 open now, as Chores',
    );

    // A second start of the app: the token from the platform's secure storage, the data from
    // the service again.
    final again = AppState(await Provider.open(baseUrl: apiUrl()), tokens);
    await tester.pumpWidget(FamilyTodoApp(key: UniqueKey(), state: again));
    await again.start();
    await pumpUntil(tester, find.text('Groceries'));
    expect(find.text('2 open'), findsNWidgets(2));

    await tester.tap(find.text('Sign out'));
    await pumpUntil(tester, find.text('Sign in'));
    expect(await tokens.read(), isNull);
  });
}
