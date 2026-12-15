import 'package:material_ui/material_ui.dart';

import '../src/rust/error.dart';
import '../src/rust/views.dart';
import '../state.dart';
import '../theme.dart';
import 'lists.dart' show openText;

/// A due date (Django's `2026-12-24`) as a day.
String dueText(BuildContext context, String due) {
  final day = DateTime.parse(due);
  return MaterialLocalizations.of(context).formatShortMonthDay(day);
}

class TodosScreen extends StatefulWidget {
  const TodosScreen({super.key, required this.familyId, required this.listId});

  final int familyId, listId;

  @override
  State<TodosScreen> createState() => _TodosScreenState();
}

class _TodosScreenState extends State<TodosScreen> {
  final _title = TextEditingController();
  bool _adding = false;
  ProviderError? _error;

  @override
  void initState() {
    super.initState();
    _title.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _title.dispose();
    super.dispose();
  }

  void _failed(ProviderError? error) {
    if (mounted) setState(() => _error = error);
  }

  Future<void> _add() async {
    if (_adding || _title.text.trim().isEmpty) return;
    setState(() {
      _adding = true;
      _error = null;
    });
    try {
      await AppScope.of(context).addTodo(widget.listId, _title.text);
      _title.clear();
    } on ProviderError catch (error) {
      _failed(error);
    } finally {
      if (mounted) setState(() => _adding = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: Text('All lists', style: titleStyle(context, size: 19)),
      ),
      body: ReadBuilder<List<TodoList>>(
        read: (provider) => provider.lists(familyId: widget.familyId),
        builder: (context, lists, listsError) {
          final list = lists?.where((l) => l.id == widget.listId).firstOrNull;
          return ReadBuilder<List<Todo>>(
            read: (provider) => provider.todos(listId: widget.listId),
            builder: (context, todos, todosError) {
              final shown = _error ?? todosError ?? listsError;
              return ListView(
                padding: const EdgeInsets.fromLTRB(16, 20, 16, 40),
                children: [
                  Row(
                    children: [
                      Expanded(
                        child: Semantics(
                          header: true,
                          child: Text(
                            list?.title ?? 'List',
                            style: titleStyle(context),
                          ),
                        ),
                      ),
                      if (list != null)
                        Pill(
                          openText(list.openCount),
                          quiet: list.openCount == 0,
                        ),
                    ],
                  ),
                  const SizedBox(height: 14),
                  Row(
                    children: [
                      Expanded(
                        child: TextField(
                          key: const Key('new-todo'),
                          controller: _title,
                          decoration: const InputDecoration(
                            hintText: 'Add a todo…',
                          ),
                          textCapitalization: TextCapitalization.sentences,
                          textInputAction: TextInputAction.done,
                          onSubmitted: (_) => _add(),
                        ),
                      ),
                      const SizedBox(width: 8),
                      FilledButton(
                        onPressed: _adding || _title.text.trim().isEmpty
                            ? null
                            : _add,
                        child: const Text('Add'),
                      ),
                    ],
                  ),
                  if (shown != null) ...[
                    const SizedBox(height: 12),
                    ErrorNotice(shown.message),
                  ],
                  const SizedBox(height: 14),
                  if (todos != null && todos.isEmpty)
                    const Sheet(
                      child: Text(
                        'Nothing here yet. Add the first todo above.',
                      ),
                    ),
                  for (final todo in todos ?? const <Todo>[])
                    Padding(
                      padding: const EdgeInsets.only(bottom: 10),
                      child: _TodoRow(
                        key: ValueKey(todo.id),
                        todo: todo,
                        failed: _failed,
                      ),
                    ),
                ],
              );
            },
          );
        },
      ),
    );
  }
}

class _TodoRow extends StatefulWidget {
  const _TodoRow({super.key, required this.todo, required this.failed});

  final Todo todo;
  final void Function(ProviderError? error) failed;

  @override
  State<_TodoRow> createState() => _TodoRowState();
}

class _TodoRowState extends State<_TodoRow> {
  bool _busy = false;

  Future<void> _act(Future<void> Function(AppState state) work) async {
    setState(() => _busy = true);
    widget.failed(null);
    try {
      await work(AppScope.of(context));
    } on ProviderError catch (error) {
      widget.failed(error);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _rename() async {
    final title = await showDialog<String>(
      context: context,
      builder: (context) => _RenameDialog(title: widget.todo.title),
    );
    if (title != null && mounted) {
      await _act((state) => state.renameTodo(widget.todo.id, title));
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    final todo = widget.todo;
    final toggle = _busy
        ? null
        : () => _act((state) => state.setTodoDone(todo.id, !todo.done));
    return Sheet(
      padding: const EdgeInsets.fromLTRB(4, 4, 4, 4),
      child: Row(
        children: [
          Expanded(
            // one target for the check and its text, read as "<label>, checkbox, checked"
            child: MergeSemantics(
              child: InkWell(
                borderRadius: BorderRadius.circular(radius - 4),
                onTap: toggle,
                child: Padding(
                  padding: const EdgeInsets.symmetric(vertical: 4),
                  child: Row(
                    children: [
                      Checkbox(
                        key: ValueKey('done-${todo.id}'),
                        value: todo.done,
                        onChanged: toggle == null ? null : (_) => toggle(),
                      ),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            // the text is Django's `label` member, from the generated code
                            Text(
                              todo.label,
                              style: TextStyle(
                                fontSize: 16.5,
                                fontWeight: FontWeight.w600,
                                color: todo.done ? p.muted : p.ink,
                              ),
                            ),
                            if (todo.due != null || todo.isAssigned)
                              Padding(
                                padding: const EdgeInsets.only(top: 4),
                                child: Wrap(
                                  spacing: 6,
                                  children: [
                                    if (todo.due != null)
                                      Pill(
                                        'Due ${dueText(context, todo.due!)}',
                                        quiet: true,
                                        small: true,
                                      ),
                                    if (todo.isAssigned)
                                      const Pill('Assigned', small: true),
                                  ],
                                ),
                              ),
                          ],
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
          IconButton(
            tooltip: 'Rename ${todo.title}',
            onPressed: _busy ? null : _rename,
            icon: Icon(Icons.edit_outlined, color: p.accent),
          ),
          IconButton(
            tooltip: 'Delete ${todo.title}',
            onPressed: _busy
                ? null
                : () => _act((state) => state.deleteTodo(todo.id)),
            icon: Icon(Icons.delete_outline, color: p.danger),
          ),
        ],
      ),
    );
  }
}

class _RenameDialog extends StatefulWidget {
  const _RenameDialog({required this.title});

  final String title;

  @override
  State<_RenameDialog> createState() => _RenameDialogState();
}

class _RenameDialogState extends State<_RenameDialog> {
  late final _title = TextEditingController(text: widget.title);

  @override
  void dispose() {
    _title.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Rename'),
      content: TextField(
        key: const Key('rename-title'),
        controller: _title,
        autofocus: true,
        decoration: const InputDecoration(labelText: 'Title'),
        textCapitalization: TextCapitalization.sentences,
        onSubmitted: (value) => Navigator.of(context).pop(value),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          onPressed: () => Navigator.of(context).pop(_title.text),
          child: const Text('Save'),
        ),
      ],
    );
  }
}
