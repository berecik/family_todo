import 'package:flutter_secure_storage/flutter_secure_storage.dart';

/// Where the session's token is kept between starts of the app.
abstract class TokenStore {
  Future<String?> read();
  Future<void> write(String token);
  Future<void> clear();
}

/// The platform's secure storage: the Keychain on iOS, encrypted preferences on Android.
class SecureTokenStore implements TokenStore {
  static const _key = 'family_todo.token';
  final FlutterSecureStorage _storage;

  const SecureTokenStore([this._storage = const FlutterSecureStorage()]);

  @override
  Future<String?> read() => _storage.read(key: _key);

  @override
  Future<void> write(String token) => _storage.write(key: _key, value: token);

  @override
  Future<void> clear() => _storage.delete(key: _key);
}

/// Keeps the token for the life of the process only (tests).
class MemoryTokenStore implements TokenStore {
  String? token;

  MemoryTokenStore([this.token]);

  @override
  Future<String?> read() async => token;

  @override
  Future<void> write(String token) async => this.token = token;

  @override
  Future<void> clear() async => token = null;
}
