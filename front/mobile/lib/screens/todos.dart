import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../account.dart';
import '../generated/models.dart';
import '../generated/scope.dart';
import '../src/rust/generated/error.dart';
import '../src/rust/generated/views.dart';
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

/// How long the rows stay inert after a change has been drawn. A write can move a row (a done
/// todo sorts last), so the second tap of a quick double tap would land on ANOTHER todo: no row
/// takes an action from the start of a write until this long after its result is on the screen.
const settle = Duration(milliseconds: 400);

class _TodosScreenState extends State<TodosScreen> {
  final _title = TextEditingController();
  bool _adding = false;
  ProviderError? _error;

  // The rows' gate (see [settle]). `_redrawn` is false from the end of a write until the todos
  // read again are built; then `_settling` for [settle].
  bool _writing = false;
  bool _redrawn = true;
  Timer? _settling;
  Object? _drawn;

  /// Whether a tap on a row may act now.
  bool _open() => !_writing && _redrawn && _settling == null;

  /// Runs a row's write, alone; false when it did not run or failed.
  Future<bool> _write(Future<void> Function(Writes writes) work) async {
    if (!_open()) return false;
    setState(() {
      _writing = true;
      _error = null;
    });
    try {
      await work(DataScope.read(context).writes);
      return true;
    } catch (thrown) {
      _failed(visible(thrown));
      return false;
    } finally {
      // the reads have been told (also after a failure: a row may be gone)
      _redrawn = false;
      if (mounted) setState(() => _writing = false);
    }
  }

  /// Called while building with what the todos' read gave: a new answer after a write is the
  /// write's result on the screen.
  void _drawing(Object? answer) {
    if (identical(answer, _drawn)) return;
    _drawn = answer;
    if (_redrawn) return;
    _redrawn = true;
    _settling?.cancel();
    _settling = Timer(settle, () => _settling = null);
  }

  @override
  void initState() {
    super.initState();
    _title.addListener(() => setState(() {}));
  }

  @override
  void dispose() {
    _settling?.cancel();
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
      final title = _title.text;
      await DataScope.read(context).writes.call(
        (session) => session.addTodo(listId: widget.listId, title: title),
      );
      _title.clear();
    } catch (thrown) {
      _failed(visible(thrown));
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
      body: Reading(
        create: (data) => QueryListing(
          data,
          TodoList.objects.filter(
            TodoList.fields.familyId.exact(widget.familyId),
          ),
        ),
        builder: (context, listsRead) {
          final listsError = listsRead.error;
          final list = listsRead.rows
              ?.where((l) => l.id == widget.listId)
              .firstOrNull;
          return Reading(
            create: (data) => QueryListing(
              data,
              Todo.objects.filter(Todo.fields.listId.exact(widget.listId)),
            ),
            builder: (context, todosRead) {
              final todos = todosRead.rows;
              final todosError = todosRead.error;
              // an error is an answer too, also when the rows read before are still shown
              _drawing(todosError ?? todos);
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
                          openText(list.openCount.toInt()),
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
                  for (final todo in todos ?? const <TodoView>[])
                    Padding(
                      padding: const EdgeInsets.only(bottom: 10),
                      // keyed by the todo: a row that moves keeps its own state
                      child: _TodoRow(
                        key: ValueKey(todo.id),
                        todo: todo,
                        writing: _writing,
                        open: _open,
                        write: _write,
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

class _TodoRow extends StatelessWidget {
  const _TodoRow({
    super.key,
    required this.todo,
    required this.writing,
    required this.open,
    required this.write,
  });

  final TodoView todo;

  /// A write of some row of the list is on its way: this row shows as disabled.
  final bool writing;

  /// The list's gate: whether a tap may act now, and a write through it.
  final bool Function() open;
  final Future<bool> Function(Future<void> Function(Writes writes) work) write;

  Future<void> _rename(BuildContext context) async {
    if (!open()) return;
    final title = await showDialog<String>(
      context: context,
      builder: (context) => _RenameDialog(title: todo.title),
    );
    if (title != null) {
      await write(
        (writes) => writes.call(
          (session) => session.renameTodo(todoId: todo.id, title: title),
        ),
      );
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    final toggle = writing
        ? null
        : () => write(
            (writes) => writes.update(
              Todo.model,
              todo.id,
              TodoChanges(done: !todo.done, setNull: const []),
            ),
          );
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
            onPressed: writing ? null : () => _rename(context),
            icon: Icon(Icons.edit_outlined, color: p.accent),
          ),
          IconButton(
            tooltip: 'Delete ${todo.title}',
            onPressed: writing
                ? null
                : () => write((writes) => writes.remove(Todo.model, todo.id)),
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
