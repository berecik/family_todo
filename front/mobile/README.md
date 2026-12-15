# front/mobile: the Flutter app

Family Todo on iOS and Android. The data comes from the Rust provider (`../provider`) through
[flutter_rust_bridge](https://github.com/fzyzcjy/flutter_rust_bridge): `lib/src/rust/` is
generated from the Rust types (`make front-mobile-bindings`), never written by hand, and the app
declares no model and makes no request of its own.

- `lib/state.dart`: the one state layer (Flutter's own notifiers): the session, the writes, and
  `ReadBuilder` for the reads.
- `lib/screens/`: login, the lists, the todos of a list.
- `lib/token_store.dart`: the session's token in the platform's secure storage.
- `lib/theme.dart`: the look, the same values as the web app's `styles.css`.
- `rust_builder/`: glue that builds the provider for the device (cargokit).

Commands, from the repository root (see the README's "The front layer"):

```sh
make front-mobile DEVICE=<id>        # run it, on the service of `make run-api`
make front-test                      # analysis and widget tests (with the other fronts' tests)
make front-mobile-e2e DEVICE=<id>    # the real provider on a simulator, against a real stack
```
