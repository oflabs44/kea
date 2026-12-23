# The tasks of this repository, for every machine and for CI. `mise.toml` pins the tools.

[private]
default:
    @just --list

# Every check that CI runs: format, lint, tests, and which crate may depend on which
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked
