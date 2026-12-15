import 'package:material_ui/material_ui.dart';

import '../src/rust/error.dart';
import '../state.dart';
import '../theme.dart';

class LoginScreen extends StatefulWidget {
  const LoginScreen({super.key});

  @override
  State<LoginScreen> createState() => _LoginScreenState();
}

class _LoginScreenState extends State<LoginScreen> {
  final _username = TextEditingController();
  final _password = TextEditingController();
  bool _busy = false;
  ProviderError? _error;

  @override
  void dispose() {
    _username.dispose();
    _password.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    if (_busy || _username.text.isEmpty || _password.text.isEmpty) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await AppScope.of(context).login(_username.text, _password.text);
    } on ProviderError catch (error) {
      if (!mounted) return;
      setState(() {
        _busy = false;
        _error = visible(error);
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final shown = _error ?? AppScope.of(context).notice;
    return Scaffold(
      body: SafeArea(
        child: Center(
          child: SingleChildScrollView(
            padding: const EdgeInsets.all(20),
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 380),
              child: AutofillGroup(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    const Mark(size: 44),
                    const SizedBox(height: 12),
                    Semantics(
                      header: true,
                      child: Text('Family Todo', style: titleStyle(context)),
                    ),
                    const SizedBox(height: 4),
                    Text(
                      'The lists your family shares.',
                      style: TextStyle(
                        color: Palette.of(context).muted,
                        fontSize: 16,
                      ),
                    ),
                    const SizedBox(height: 20),
                    Sheet(
                      padding: const EdgeInsets.all(20),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          TextField(
                            key: const Key('username'),
                            controller: _username,
                            decoration: const InputDecoration(
                              labelText: 'Username',
                            ),
                            autocorrect: false,
                            enableSuggestions: false,
                            textCapitalization: TextCapitalization.none,
                            autofillHints: const [AutofillHints.username],
                            textInputAction: TextInputAction.next,
                          ),
                          const SizedBox(height: 14),
                          TextField(
                            key: const Key('password'),
                            controller: _password,
                            decoration: const InputDecoration(
                              labelText: 'Password',
                            ),
                            obscureText: true,
                            autofillHints: const [AutofillHints.password],
                            textInputAction: TextInputAction.done,
                            onSubmitted: (_) => _submit(),
                          ),
                          if (shown != null) ...[
                            const SizedBox(height: 14),
                            ErrorNotice(shown.message),
                          ],
                          const SizedBox(height: 16),
                          FilledButton(
                            onPressed: _busy ? null : _submit,
                            child: Text(_busy ? 'Signing in…' : 'Sign in'),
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
      ),
    );
  }
}
