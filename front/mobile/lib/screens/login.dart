import 'package:material_ui/material_ui.dart';

import '../account.dart';
import '../src/rust/generated/error.dart';
import '../src/rust/views.dart';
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

  /// Which providers the service is configured for; null until it has answered (or when it
  /// could not be asked: the demo users' login is then all there is).
  SignInConfig? _config;
  bool _asked = false;
  bool _answered = false;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    if (_asked) return;
    _asked = true;
    AccountScope.of(context).signInConfig().then((config) {
      if (!mounted) return;
      setState(() {
        _config = config;
        _answered = true;
      });
    });
  }

  /// The providers to offer: configured at the service, and possible on this device.
  List<SignInProvider> _offered(Account state) {
    final config = _config;
    if (config == null) return const [];
    return [
      if (config.googleConfigured) SignInProvider.google,
      if (config.appleConfigured && state.sdks.hasApple) SignInProvider.apple,
      if (config.facebookConfigured && state.sdks.hasFacebook)
        SignInProvider.facebook,
    ];
  }

  Future<void> _continueWith(SignInProvider which) async {
    final config = _config;
    if (_busy || config == null) return;
    setState(() {
      _busy = true;
      _error = null;
    });
    try {
      await AccountScope.of(context).signInWith(which, config);
      if (mounted) setState(() => _busy = false);
    } on ProviderError catch (error) {
      if (!mounted) return;
      setState(() {
        _busy = false;
        _error = visible(error);
      });
    }
  }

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
      await AccountScope.of(context).login(_username.text, _password.text);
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
    final state = AccountScope.of(context);
    final shown = _error ?? state.notice;
    final offered = _offered(state);
    final config = _config;
    final muted = TextStyle(color: Palette.of(context).muted, fontSize: 14);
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
                    if (state.invited) ...[
                      const SizedBox(height: 16),
                      const InfoNotice('Sign in to accept your invitation.'),
                    ],
                    const SizedBox(height: 20),
                    Sheet(
                      padding: const EdgeInsets.all(20),
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.stretch,
                        children: [
                          for (final which in offered) ...[
                            OutlinedButton(
                              key: Key('continue-${which.name}'),
                              onPressed: _busy
                                  ? null
                                  : () => _continueWith(which),
                              child: Text('Continue with ${which.label}'),
                            ),
                            const SizedBox(height: 10),
                          ],
                          if (config != null &&
                              config.notConfigured.isNotEmpty) ...[
                            Text(
                              'Not configured on this server: '
                              '${config.notConfigured.join(', ')}.',
                              style: muted,
                            ),
                            const SizedBox(height: 10),
                          ],
                          if (_asked && config == null && _answered)
                            const ErrorNotice(
                              "Can't reach the server to ask how to sign in. "
                              'Check your connection and try again.',
                            ),
                          if (config != null &&
                              !config.passwordLogin &&
                              offered.isEmpty)
                            Text(
                              'No way to sign in is configured on this server yet.',
                              style: muted,
                            ),
                          // a development service (the demo): its users have passwords
                          if (config != null && config.passwordLogin) ...[
                            Text(
                              'Demo users sign in with a password.',
                              style: muted,
                            ),
                            const SizedBox(height: 10),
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
                          ],
                          if (shown != null) ...[
                            const SizedBox(height: 14),
                            ErrorNotice(shown.message),
                          ],
                          if (config != null && config.passwordLogin) ...[
                            const SizedBox(height: 16),
                            FilledButton(
                              onPressed: _busy ? null : _submit,
                              child: Text(_busy ? 'Signing in…' : 'Sign in'),
                            ),
                          ],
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
