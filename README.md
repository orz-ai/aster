# Harness

Rust workspace for a local LLM/Agent harness.

## Crates

- `domain`: domain models and extension traits. It has no UI or runtime dependency.
- `runtime`: scheduling, cancellation, timeout, and task execution.
- `backends`: model and agent adapters.
- `storage`: result persistence (JSONL first, SQLite later).
- `ui`: GPUI desktop application.
- `cli`: command-line entry point for local runs and CI.

## Quick start

```powershell
cargo run -p cli -- --help
cargo run -p cli -- ui
cargo test --workspace
```

`harness ui` opens the initial GPUI dashboard. It currently provides a visual overview;
connecting its controls and event feed to the runner is the next increment.

