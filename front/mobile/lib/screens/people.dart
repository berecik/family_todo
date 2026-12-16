import 'package:material_ui/material_ui.dart';

import '../src/rust/error.dart';
import '../src/rust/views.dart';
import '../state.dart';
import '../theme.dart';

String _memberName(Member member) {
  final name = '${member.firstName} ${member.lastName}'.trim();
  return name.isEmpty ? member.username : '$name (${member.username})';
}

/// A family's members, and for an organiser its invitations: invite by email, revoke.
class PeopleScreen extends StatefulWidget {
  const PeopleScreen({super.key, required this.family});

  final Family family;

  @override
  State<PeopleScreen> createState() => _PeopleScreenState();
}

class _PeopleScreenState extends State<PeopleScreen> {
  final _email = TextEditingController();
  String _role = 'child';
  bool _busy = false;
  ProviderError? _error;
  String? _sent;

  @override
  void dispose() {
    _email.dispose();
    super.dispose();
  }

  Future<void> _act(Future<void> Function(AppState state) action) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _error = null;
      _sent = null;
    });
    try {
      await action(AppScope.of(context));
    } on ProviderError catch (error) {
      if (mounted) setState(() => _error = visible(error));
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// Leaving is the person's own to do, asked twice; the service refuses a family's last
  /// organiser, in its own words.
  Future<void> _leave() async {
    final sure = await showDialog<bool>(
      context: context,
      builder: (context) => AlertDialog(
        title: Text('Leave ${widget.family.name}?'),
        content: const Text(
          'You will no longer see its lists. To come back you need a new invitation.',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(context).pop(false),
            child: const Text('Stay'),
          ),
          TextButton(
            key: const Key('leave-confirm'),
            onPressed: () => Navigator.of(context).pop(true),
            child: const Text('Yes, leave'),
          ),
        ],
      ),
    );
    if (sure != true || !mounted) return;
    final navigator = Navigator.of(context);
    var left = false;
    await _act((state) async {
      await state.leaveFamily(widget.family.id);
      left = true;
    });
    if (left) navigator.popUntil((route) => route.isFirst);
  }

  Future<void> _invite() => _act((state) async {
    final email = _email.text.trim();
    if (email.isEmpty) return;
    await state.invite(widget.family.id, email, _role);
    if (!mounted) return;
    _email.clear();
    setState(() => _sent = email);
  });

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    final section = TextStyle(
      color: p.muted,
      fontSize: 13,
      fontWeight: FontWeight.w600,
      letterSpacing: 1.1,
    );
    return Scaffold(
      appBar: AppBar(title: Text(widget.family.name)),
      body: ReadBuilder<FamilyPeople>(
        read: (provider) => provider.people(familyId: widget.family.id),
        builder: (context, people, error) {
          final shown = _error ?? error;
          return ListView(
            padding: const EdgeInsets.fromLTRB(16, 20, 16, 40),
            children: [
              Semantics(
                header: true,
                child: Text(
                  'Members and invitations',
                  style: titleStyle(context),
                ),
              ),
              if (shown != null) ...[
                const SizedBox(height: 12),
                ErrorNotice(shown.message),
              ],
              if (people != null) ...[
                const SizedBox(height: 20),
                Semantics(header: true, child: Text('MEMBERS', style: section)),
                const SizedBox(height: 8),
                for (final member in people.members)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 10),
                    child: Sheet(
                      child: Row(
                        children: [
                          Expanded(child: Text(_memberName(member))),
                          Pill(member.role, quiet: true, small: true),
                        ],
                      ),
                    ),
                  ),
                const SizedBox(height: 12),
                Semantics(
                  header: true,
                  child: Text('INVITATIONS', style: section),
                ),
                const SizedBox(height: 8),
                if (!people.canInvite)
                  const Sheet(
                    child: Text('Only an organiser of the family invites.'),
                  )
                else ...[
                  Sheet(
                    padding: const EdgeInsets.all(16),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        TextField(
                          key: const Key('invite-email'),
                          controller: _email,
                          decoration: const InputDecoration(
                            labelText: 'Email address',
                          ),
                          keyboardType: TextInputType.emailAddress,
                          autocorrect: false,
                          enableSuggestions: false,
                          textCapitalization: TextCapitalization.none,
                          onSubmitted: (_) => _invite(),
                        ),
                        const SizedBox(height: 10),
                        SegmentedButton<String>(
                          segments: const [
                            ButtonSegment(value: 'child', label: Text('child')),
                            ButtonSegment(
                              value: 'parent',
                              label: Text('parent (may invite)'),
                            ),
                          ],
                          selected: {_role},
                          onSelectionChanged: (chosen) =>
                              setState(() => _role = chosen.first),
                        ),
                        if (_sent != null) ...[
                          const SizedBox(height: 12),
                          InfoNotice(
                            'An email with the link is on its way to $_sent. '
                            'The link works once, for 7 days.',
                          ),
                        ],
                        const SizedBox(height: 12),
                        FilledButton(
                          key: const Key('invite-send'),
                          onPressed: _busy ? null : _invite,
                          child: Text(_busy ? 'Sending…' : 'Send invitation'),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(height: 12),
                  if (people.invitations.isEmpty)
                    const Sheet(child: Text('No invitations yet.')),
                  for (final state in people.invitations)
                    Padding(
                      padding: const EdgeInsets.only(bottom: 10),
                      child: Sheet(
                        child: Row(
                          children: [
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Text(
                                    state.invitation.email,
                                    style: const TextStyle(
                                      fontWeight: FontWeight.w600,
                                    ),
                                  ),
                                  const SizedBox(height: 4),
                                  Text(
                                    '${state.invitation.role} · ${state.status}',
                                    style: TextStyle(color: p.muted),
                                  ),
                                ],
                              ),
                            ),
                            if (state.isOpen)
                              TextButton(
                                key: ValueKey('revoke-${state.invitation.id}'),
                                onPressed: _busy
                                    ? null
                                    : () => _act(
                                        (app) => app.revokeInvitation(
                                          widget.family.id,
                                          state.invitation.id,
                                        ),
                                      ),
                                child: Text(
                                  'Revoke',
                                  semanticsLabel:
                                      'Revoke the invitation of '
                                      '${state.invitation.email}',
                                ),
                              ),
                          ],
                        ),
                      ),
                    ),
                ],
                const SizedBox(height: 12),
                Semantics(header: true, child: Text('YOU', style: section)),
                const SizedBox(height: 8),
                Align(
                  alignment: Alignment.centerLeft,
                  child: TextButton(
                    key: const Key('leave-family'),
                    onPressed: _busy ? null : _leave,
                    child: Text(
                      'Leave family',
                      style: TextStyle(color: p.danger),
                    ),
                  ),
                ),
              ],
            ],
          );
        },
      ),
    );
  }
}
