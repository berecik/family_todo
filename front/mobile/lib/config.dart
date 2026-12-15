import 'dart:io' show Platform;

/// Where the Rust service is: `--dart-define=API_URL=https://...` at build time. Without it,
/// the service of `make run-api` on the machine the simulator runs on (an Android emulator
/// reaches its host at 10.0.2.2).
String apiUrl() {
  const given = String.fromEnvironment('API_URL');
  if (given.isNotEmpty) return given;
  return Platform.isAndroid ? 'http://10.0.2.2:8088' : 'http://127.0.0.1:8088';
}
