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

## OpenAI-compatible backend

Create a local `.env` file (it is Git-ignored) with `OPENAI_API_KEY` and
`OPENAI_MODEL`; optionally set `OPENAI_BASE_URL` for a compatible provider:

```dotenv
OPENAI_API_KEY=your-api-key
OPENAI_MODEL=your-model-id
OPENAI_BASE_URL=https://api.openai.com/v1
```

Then run a prompt from the CLI:

```powershell
cargo run -p cli -- ask "Explain Rust ownership in one sentence."
```

`harness ui` opens the initial GPUI dashboard. It currently provides a visual overview;
connecting its controls and event feed to the runner is the next increment.

