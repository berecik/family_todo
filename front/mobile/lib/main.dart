import 'package:flutter/widgets.dart';

import 'app.dart';
import 'config.dart';
import 'src/rust/frb_generated.dart';
import 'src/rust/provider.dart';
import 'state.dart';
import 'token_store.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  final provider = await Provider.open(baseUrl: apiUrl());
  final state = AppState(provider, const SecureTokenStore());
  runApp(FamilyTodoApp(state: state));
  await state.start();
}
