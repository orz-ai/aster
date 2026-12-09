# aster

Rust workspace for a local LLM/Agent harness.

## Crates

- `domain`: domain models and extension traits. It has no UI or runtime dependency.
- `runtime`: agent/tool execution, run timeouts, events, and evaluation.
- `backends`: model providers and agent adapters.
- `storage`: JSONL run results and conversation sessions.
- `ui`: GPUI desktop application scaffold.
- `cli`: command-line entry point for local runs and CI.

The interactive path is `cli → runtime → domain::ModelProvider`, with the
OpenAI-compatible implementation in `backends` and session files handled by
`storage`. Both the interactive CLI and `ask` use the same provider. The runtime
runner compares output with a case's `expected` value when present; a case
without an expected value passes if execution succeeds. Cancellation, retry,
batch scheduling, and SQLite remain future work.

## Quick start

```powershell
cargo run -p cli -- --help
cargo run -p cli -- ui
cargo test --workspace
```

To build the terminal CLI without the desktop UI dependencies:

```powershell
cargo build -p cli --no-default-features
```

## OpenAI-compatible backend

Create a local `.env` file (it is Git-ignored) with `OPENAI_API_KEY` and
`OPENAI_MODEL`; optionally set `OPENAI_BASE_URL` for a compatible provider:

```dotenv
OPENAI_API_KEY=your-api-key
OPENAI_MODEL=your-model-id
OPENAI_BASE_URL=https://api.openai.com/v1
```

Start an interactive coding session in the project directory:

```powershell
cargo run -p cli --
```

In a terminal this opens the interactive interface. Enter sends a message,
Alt+Enter (or Shift+Enter where supported) inserts a newline; the mouse wheel
or PageUp/PageDown scrolls the conversation, and Ctrl+C exits. `/help` shows
available commands.
The model response and tool activity appear as they arrive. The interface can
open before credentials are configured; sending requires the environment above.

Or run one prompt and exit:

```powershell
cargo run -p cli -- --print "Explain this repository"
git diff | cargo run -p cli -- --print "Review this change"
cargo run -p cli -- --mode json "Inspect this repository"
```

The default tools are `read`, `write`, `edit`, and `bash` (PowerShell on
Windows). The assistant can modify files and run commands with the current
user's permissions. Select a subset with `--tools read,bash` or disable tools
with `--no-tools`. Use `@path` in a prompt to include a UTF-8 file.

Sessions are stored under `.aster/sessions` in the current directory. Use
`--continue` to resume the latest session, `--session path/to/session.jsonl`
to open a specific one, or `--no-session` for an in-memory session. Interactive
commands include `/new`, `/help`, and `/exit`. `--model` overrides
`OPENAI_MODEL` for one invocation. Run `aster --help` for the complete list of
currently implemented options.

The existing one-shot backend command is also available:

```powershell
cargo run -p cli -- ask "Explain Rust ownership in one sentence."
```


