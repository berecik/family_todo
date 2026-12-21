import 'package:material_ui/material_ui.dart';

import '../account.dart';
import '../generated/models.dart';
import '../generated/scope.dart';
import '../src/rust/generated/error.dart';
import '../src/rust/generated/views.dart';
import '../src/rust/views.dart';
import '../theme.dart';
import 'people.dart';
import 'todos.dart';

/// `open_count` as the screens say it (the number is the provider's, from Django's member).
String openText(int openCount) =>
    openCount == 0 ? 'All done' : '$openCount open';

class ListsScreen extends StatefulWidget {
  const ListsScreen({super.key});

  @override
  State<ListsScreen> createState() => _ListsScreenState();
}

class _ListsScreenState extends State<ListsScreen> {
  ProviderError? _error;

  Future<void> _refresh() async {
    setState(() => _error = null);
    try {
      // a write of nothing: every read runs again (and the service is asked who is signed in)
      await DataScope.read(context).writes.call((session) => session.me());
    } catch (thrown) {
      if (mounted) setState(() => _error = visible(thrown));
    }
  }

  @override
  Widget build(BuildContext context) {
    final state = AccountScope.of(context);
    final user = state.user;
    return Scaffold(
      appBar: AppBar(
        titleSpacing: 16,
        title: Row(
          children: [
            const Mark(),
            const SizedBox(width: 10),
            Text('Family Todo', style: titleStyle(context, size: 19)),
          ],
        ),
        actions: [
          if (user != null)
            Center(
              child: Text(
                user.firstName.isEmpty ? user.username : user.firstName,
                style: TextStyle(
                  color: Palette.of(context).muted,
                  fontSize: 15,
                ),
              ),
            ),
          TextButton(onPressed: state.logout, child: const Text('Sign out')),
          const SizedBox(width: 4),
        ],
      ),
      body: RefreshIndicator(
        onRefresh: _refresh,
        child: Reading(
          create: (data) => QueryListing(data, Family.objects),
          builder: (context, listing) {
            final families = listing.rows;
            final shown = _error ?? listing.error;
            return ListView(
              physics: const AlwaysScrollableScrollPhysics(),
              padding: const EdgeInsets.fromLTRB(16, 20, 16, 40),
              children: [
                Row(
                  children: [
                    Expanded(
                      child: Semantics(
                        header: true,
                        child: Text('Lists', style: titleStyle(context)),
                      ),
                    ),
                    TextButton(
                      onPressed: _refresh,
                      child: const Text('Refresh'),
                    ),
                  ],
                ),
                if (state.offer != null) ...[
                  const SizedBox(height: 12),
                  _Offer(offer: state.offer!),
                ],
                if (state.linkNotice != null) ...[
                  const SizedBox(height: 12),
                  if (state.linkRefused)
                    ErrorNotice(state.linkNotice!)
                  else
                    InfoNotice(
                      state.linkNotice!,
                      onDismiss: state.dismissLinkNotice,
                    ),
                ],
                if (shown != null) ...[
                  const SizedBox(height: 12),
                  ErrorNotice(shown.message),
                ],
                if (families != null && families.isEmpty) ...[
                  const SizedBox(height: 12),
                  const Sheet(
                    child: Text(
                      'You are not in a family yet. Ask an organiser of your '
                      "family to invite you: the invitation's link brings you in.",
                    ),
                  ),
                ],
                for (final family in families ?? const <FamilyView>[])
                  _FamilyLists(key: ValueKey(family.id), family: family),
              ],
            );
          },
        ),
      ),
    );
  }
}

/// The question an invitation link asks: nobody joins before "Join" is pressed. The family's
/// and the inviter's names are text somebody typed, shown as text.
class _Offer extends StatefulWidget {
  const _Offer({required this.offer});

  final InvitationOffer offer;

  @override
  State<_Offer> createState() => _OfferState();
}

class _OfferState extends State<_Offer> {
  bool _busy = false;

  @override
  Widget build(BuildContext context) {
    final state = AccountScope.of(context);
    return Sheet(
      padding: const EdgeInsets.all(16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Text(
            widget.offer.question,
            key: const Key('offer-question'),
            style: const TextStyle(fontSize: 16.5, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 12),
          Wrap(
            spacing: 12,
            children: [
              FilledButton(
                key: const Key('offer-join'),
                onPressed: _busy
                    ? null
                    : () async {
                        setState(() => _busy = true);
                        // the yes is for the offer on the screen
                        await state.acceptInvitation(widget.offer);
                        if (mounted) setState(() => _busy = false);
                      },
                child: Text(_busy ? 'Joining…' : 'Join'),
              ),
              OutlinedButton(
                key: const Key('offer-decline'),
                onPressed: _busy ? null : state.declineInvitation,
                child: const Text('Not now'),
              ),
            ],
          ),
        ],
      ),
    );
  }
}

class _FamilyLists extends StatelessWidget {
  const _FamilyLists({super.key, required this.family});

  final FamilyView family;

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    return Reading(
      create: (data) => QueryListing(
        data,
        TodoList.objects.filter(TodoList.fields.familyId.exact(family.id)),
      ),
      builder: (context, listing) => Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 12),
            // the button goes under the name on a narrow screen
            child: Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Semantics(
                  header: true,
                  child: Text(
                    family.name.toUpperCase(),
                    style: TextStyle(
                      color: p.muted,
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      letterSpacing: 1.1,
                    ),
                  ),
                ),
                TextButton(
                  key: ValueKey('people-${family.id}'),
                  onPressed: () => Navigator.of(context).push(
                    MaterialPageRoute<void>(
                      builder: (_) => PeopleScreen(family: family),
                    ),
                  ),
                  child: const Text('Members and invitations'),
                ),
              ],
            ),
          ),
          if (listing.error case final error?) ErrorNotice(error.message),
          if (listing.rows case final lists? when lists.isEmpty)
            const Sheet(
              child: Text('No lists yet. A parent can add one in the admin.'),
            ),
          for (final list in listing.rows ?? const <TodoListView>[])
            Padding(
              padding: const EdgeInsets.only(bottom: 10),
              child: Material(
                color: p.surface,
                shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(radius),
                  side: BorderSide(color: p.line),
                ),
                clipBehavior: Clip.antiAlias,
                child: InkWell(
                  key: ValueKey('list-${list.id}'),
                  onTap: () => Navigator.of(context).push(
                    MaterialPageRoute<void>(
                      builder: (_) =>
                          TodosScreen(familyId: family.id, listId: list.id),
                    ),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 16,
                      vertical: 16,
                    ),
                    child: Row(
                      children: [
                        Expanded(
                          child: Text(
                            list.title,
                            style: const TextStyle(
                              fontSize: 16.5,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                        Pill(
                          openText(list.openCount.toInt()),
                          quiet: list.openCount == 0,
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }
}
