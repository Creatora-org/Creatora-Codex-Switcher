# Validation record

Performed on a Debian 13 x86_64 build environment with Rust 1.101.0, using synthetic test credentials only.

- `cargo check --locked`: passed.
- `cargo build --locked`: passed (native Linux debug executable linked).
- `cargo test --locked`: 5 passed, 0 failed.
- `cargo test --locked --no-default-features`: 4 passed, 0 failed.
- `cargo fmt --all -- --check`: passed before final formatting; sources formatted again afterward.
- Native Linux package script built DEB and compressed Arch package from a stripped debug build; package control and archive contents inspected. Packages were not installed, and the actual release packages must be built on the CI runner.
- Signing script produced a signed manifest with an ephemeral test Ed25519 key. OpenSSL verified the signature; dummy Windows/macOS assets were used exclusively in the smoke test and are not included. Rust signature-tampering unit test passed.

Not verified: interactive desktop rendering, real OpenAI sign-in/account switching, Windows and macOS compile/run, native installers on their target OS, CachyOS and Ubuntu installation, release-mode size/performance, GitHub Actions execution, production signing and network update delivery. Only source is included. An existing Codex installation, file-backed authentication, release repository and signing keys are required for corresponding features.
