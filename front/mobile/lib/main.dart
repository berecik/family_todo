import 'package:flutter/widgets.dart';

import 'account.dart';
import 'app.dart';
import 'config.dart';
import 'src/rust/frb_generated.dart';
import 'src/rust/generated/data.dart';
import 'token_store.dart';

Future<void> main() async {
  WidgetsFlutterBinding.ensureInitialized();
  await RustLib.init();
  final data = Data.connect(baseUrl: apiUrl());
  final state = Account(DataState(data), const SecureTokenStore());
  runApp(FamilyTodoApp(state: state));
  await state.start();
}
