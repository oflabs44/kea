# The tasks of this repository, for every machine and for CI. `mise.toml` pins the tools.

[private]
default:
    @just --list

# Every check that CI runs: format, lint, tests, and which crate may depend on which
check: lint test timing

lint: lint-macos
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo clippy -p kea-app --features timing --all-targets --locked -- -D warnings

# All tests, or those that the words choose: `just test editor::`, `just test --skip editor::`
test *words:
    cargo test --workspace --locked -- {{ words }}

timing:
    cargo test -p kea-app --features timing --locked timing::

# On Linux, the lint also runs for macOS: an import or a function that only one system uses fails here
[linux]
[private]
lint-macos:
    cargo clippy --target aarch64-apple-darwin --workspace --all-targets --locked -- -D warnings

[macos]
[private]
lint-macos:
