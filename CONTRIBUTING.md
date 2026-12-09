# Contributing

## Prerequisites

Install Rust 1.85 or newer and the `rustfmt` and `clippy` components.

## Before opening a pull request

Run the same checks as CI:

```powershell
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Keep protocol parsing allocation-bounded, add a regression test for every bug,
and do not add `unsafe` code. Behaviour or compatibility changes must update
the relevant documentation and version matrix.
