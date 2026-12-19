# Identity processor example

A minimal Abner processor that returns each input frame unchanged and reports
progress. Use its `Factory` and `Session` implementations as a starting point
for a new plugin. It is outside Abner's default plugin discovery.

From Abner's root, compile it with:

```sh
cargo check --manifest-path examples/identity/Cargo.toml
```

To try it as a plugin library, link `examples/identity` directly under
`plugins/` and run `cargo build-plugins` (or `cargo build-plugins --dylib
identity` for it alone); a plain `cargo run` then loads it. See
[docs/DYLIB-PLUGINS.md](../../docs/DYLIB-PLUGINS.md).
