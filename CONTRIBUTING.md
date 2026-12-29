# Contributing to ipwho-axum

Notes for maintainers. To use the package, see the [README](README.md).

## Development

```bash
cargo test                  # a real axum app against a stand-in API
cargo clippy --all-targets
cargo fmt
scripts/check-package.sh    # packs the crate and builds the example against the packed copy
IPWHO_API_KEY=... TRUSTED_PROXIES=1 cargo run --example server   # live lookups; never commit or paste the key
```

CI (`.github/workflows/ci.yml`) runs the tests on every pull request with Rust 1.85 and stable, clippy and rustfmt on stable, and `scripts/check-package.sh`. It has no API key and makes no calls to api.ipwho.org.

`tests/fixtures/reply-91.0.0.1.json` is a reply captured from the live API.

## Publishing to crates.io

From a fresh clone of `main`: `cargo test && cargo publish`. Before the first release, delete the "Until the first release" line from the README. The version is set in `Cargo.toml`.

## Layout

`src/client.rs` (settings, cache, lookups) · `src/layer.rs` (the middleware) · `src/info.rs` (the extractor) · `src/rules.rs` (country rules) · `src/address.rs` · `src/dns.rs` · `tests/` · `examples/server.rs` · `scripts/check-package.sh`.
