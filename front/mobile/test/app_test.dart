import 'package:family_todo/app.dart';
import 'package:family_todo/src/rust/error.dart';
import 'package:family_todo/state.dart';
import 'package:family_todo/token_store.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'fake_provider.dart';

typedef Started = ({
  FakeProvider provider,
  MemoryTokenStore tokens,
  AppState state,
});

Future<Started> start(
  WidgetTester tester, {
  String? kept,
  FakeProvider? provider,
}) async {
  provider ??= FakeProvider();
  final tokens = MemoryTokenStore(kept);
  final state = AppState(provider, tokens);
  await tester.pumpWidget(FamilyTodoApp(state: state));
  await state.start();
  await tester.pumpAndSettle();
  return (provider: provider, tokens: tokens, state: state);
}

Future<Started> openGroceries(WidgetTester tester) async {
  final started = await start(tester, kept: token);
  await tester.tap(find.text('Groceries'));
  await tester.pumpAndSettle();
  expect(find.text('Milk'), findsOneWidget);
  return started;
}

Finder checkbox(String label) => find.descendant(
  of: find.ancestor(of: find.text(label), matching: find.byType(InkWell)),
  matching: find.byType(Checkbox),
);

void main() {
  group('login', () {
    testWidgets(
      "shows the provider's words for a wrong password, then the lists",
      (tester) async {
        final started = await start(tester);
        expect(
          started.provider.calls,
          isEmpty,
          reason: 'no kept token: nothing to ask',
        );
        await tester.enterText(find.byKey(const Key('username')), 'demo_mom');
        await tester.enterText(find.byKey(const Key('password')), 'wrong');
        await tester.tap(find.text('Sign in'));
        await tester.pumpAndSettle();
        expect(
          find.text("That username and password don't match."),
          findsOneWidget,
        );
        expect(started.tokens.token, isNull);

        await tester.enterText(find.byKey(const Key('password')), password);
        await tester.tap(find.text('Sign in'));
        await tester.pumpAndSettle();
        expect(find.text('Lists'), findsOneWidget);
        expect(find.text('Demo'), findsOneWidget);
        expect(
          started.tokens.token,
          token,
          reason: 'the token goes to the secure storage',
        );
      },
    );

    testWidgets('continues with a kept token, and signs out', (tester) async {
      final started = await start(tester, kept: token);
      expect(find.text('Lists'), findsOneWidget);
      await tester.tap(find.text('Sign out'));
      await tester.pumpAndSettle();
      expect(find.text('Sign in'), findsOneWidget);
      expect(started.tokens.token, isNull);
      expect(started.provider.calls, contains('logout'));
    });

    testWidgets('forgets a token the service no longer takes', (tester) async {
      final started = await start(tester, kept: 'stale');
      expect(find.text('Sign in'), findsOneWidget);
      expect(started.tokens.token, isNull);
    });

    testWidgets(
      'keeps the token when the service is not reached, and tries again',
      (tester) async {
        final provider = FakeProvider()
          ..failNext = failure(
            ErrorKind.unavailable,
            "Can't reach the server.",
          );
        final started = await start(tester, kept: token, provider: provider);
        expect(find.text("Can't reach the server."), findsOneWidget);
        expect(started.tokens.token, token);
        await tester.tap(find.text('Try again'));
        await tester.pumpAndSettle();
        expect(find.text('Lists'), findsOneWidget);
      },
    );
  });

  group('lists', () {
    testWidgets("shows the family's lists with their open count", (
      tester,
    ) async {
      await start(tester, kept: token);
      expect(find.text('DEMO FAMILY'), findsOneWidget);
      expect(find.text('Groceries'), findsOneWidget);
      expect(find.text('3 open'), findsOneWidget);
      expect(find.text('1 open'), findsOneWidget);
    });

    testWidgets('says all done, after a refresh shows what changed elsewhere', (
      tester,
    ) async {
      final started = await start(tester, kept: token);
      started.provider.todos_ = started.provider.todos_
          .where((t) => t.listId != 11)
          .toList();
      await tester.tap(find.text('Refresh'));
      await tester.pumpAndSettle();
      expect(find.text('All done'), findsOneWidget);
      expect(started.provider.calls, contains('refresh'));
    });
  });

  group('todos of a list', () {
    testWidgets(
      "shows the provider's labels, a due date and an assignee mark",
      (tester) async {
        await openGroceries(tester);
        expect(find.text('Bread'), findsOneWidget);
        expect(find.text('Due Dec 24'), findsOneWidget);
        expect(find.text('Assigned'), findsOneWidget);
        expect(find.text('3 open'), findsOneWidget);
        expect(tester.widget<Checkbox>(checkbox('Milk')).value, isFalse);
      },
    );

    testWidgets(
      "completes a todo: the label and the count are the provider's",
      (tester) async {
        final started = await openGroceries(tester);
        await tester.tap(checkbox('Milk'));
        await tester.pumpAndSettle();
        expect(find.text('✓ Milk'), findsOneWidget);
        expect(tester.widget<Checkbox>(checkbox('✓ Milk')).value, isTrue);
        expect(find.text('2 open'), findsOneWidget);
        expect(started.provider.calls, contains('setTodoDone 20 true'));
      },
    );

    testWidgets('adds a todo, and cannot add a blank one', (tester) async {
      await openGroceries(tester);
      FilledButton add() =>
          tester.widget(find.widgetWithText(FilledButton, 'Add'));
      expect(add().onPressed, isNull);
      await tester.enterText(find.byKey(const Key('new-todo')), '   ');
      await tester.pump();
      expect(add().onPressed, isNull);
      await tester.enterText(find.byKey(const Key('new-todo')), 'Eggs');
      await tester.pump();
      await tester.tap(find.text('Add'));
      await tester.pumpAndSettle();
      expect(find.text('Eggs'), findsOneWidget);
      expect(find.text('4 open'), findsOneWidget);
    });

    testWidgets('renames and deletes a todo', (tester) async {
      await openGroceries(tester);
      await tester.tap(find.byTooltip('Rename Bread'));
      await tester.pumpAndSettle();
      await tester.enterText(
        find.byKey(const Key('rename-title')),
        'Rye bread',
      );
      await tester.tap(find.text('Save'));
      await tester.pumpAndSettle();
      expect(find.text('Rye bread'), findsOneWidget);

      await tester.tap(find.byTooltip('Delete Rye bread'));
      await tester.pumpAndSettle();
      expect(find.text('Rye bread'), findsNothing);
      expect(find.text('2 open'), findsOneWidget);
    });

    testWidgets(
      "says why a write failed, in the provider's words, and changes nothing",
      (tester) async {
        final started = await openGroceries(tester);
        started.provider.failNext = failure(
          ErrorKind.unavailable,
          "Can't reach the server. Nothing was changed.",
        );
        await tester.tap(checkbox('Milk'));
        await tester.pumpAndSettle();
        expect(
          find.text("Can't reach the server. Nothing was changed."),
          findsOneWidget,
        );
        expect(tester.widget<Checkbox>(checkbox('Milk')).value, isFalse);
      },
    );

    testWidgets('goes to the login with a notice when the session has ended', (
      tester,
    ) async {
      final started = await openGroceries(tester);
      started.provider.token_ = null; // logged out elsewhere
      await tester.tap(checkbox('Milk'));
      await tester.pumpAndSettle();
      expect(find.text('Sign in'), findsOneWidget);
      expect(
        find.text('Your session has ended. Please sign in again.'),
        findsOneWidget,
      );
      expect(started.tokens.token, isNull);
    });
  });

  testWidgets('the screens meet the tap target and contrast guidelines', (
    tester,
  ) async {
    final handle = tester.ensureSemantics();
    await openGroceries(tester);
    await expectLater(tester, meetsGuideline(androidTapTargetGuideline));
    await expectLater(tester, meetsGuideline(textContrastGuideline));
    await expectLater(tester, meetsGuideline(labeledTapTargetGuideline));
    handle.dispose();
  });
}
