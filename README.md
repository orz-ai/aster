# aster

Rust workspace for a local LLM/Agent harness.

## Crates

- `domain`: domain models and extension traits. It has no UI or runtime dependency.
- `runtime`: agent/tool execution, run timeouts, events, and evaluation.
- `backends`: model providers and the mock agent.
- `storage`: JSONL run results and conversation sessions.
- `ui`: GPUI desktop application scaffold.
- `cli`: command-line entry point for local runs and CI.

The interactive path is `cli → runtime → domain::ModelProvider`, with the
OpenAI-compatible implementation in `backends` and session files handled by
`storage`. Both the interactive CLI and `ask` use `CodingAgent`; `ask` runs it
through `CodingAgentRunner` and `Runner` with a fresh in-memory session. It
enables the same tools as interactive mode by default; use `--no-tools` to
disable them. Evaluation callers choose the working directory and allowed tools;
an in-memory conversation does not isolate filesystem effects. The runtime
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
to open a specific one, or `--no-session` for an in-memory session. Older JSON
and version 1 JSONL sessions can be read and continued; new messages use typed
records that older Aster versions cannot read. Interactive commands include
`/sessions` (or `/resume`) to search and switch sessions,
`/session` for current session information, `/new`, `/help`, and `/exit`.
Type `/` to see available commands; Tab completes a matching command.
The session picker accepts a search query, arrow keys, Enter, and Escape.
Use `/connect` to choose **Custom** or **Continue with ChatGPT**. Custom adds
an OpenAI Chat Completions-compatible provider. Continue with ChatGPT opens the
browser for OpenAI authorization, fetches available models, and uses the
Responses API. `/connect NAME` edits a custom provider or reauthorizes a saved
ChatGPT account. `/providers` lists providers and `/providers delete
NAME` removes one. `/models` selects the current session's model; Shift+D sets
the selected model as the default for new sessions. `/settings` shows the active
and default models. In the provider form, Ctrl+A clears a field and Ctrl+K in
the API key field removes an existing credential. If the account was authorized
but the model list could not be fetched, restore network access and run
`/refresh-models`, then `/models`.

Provider configuration is saved to `~/.aster/providers.json` (override the
directory with `ASTER_HOME`). Credentials are stored separately in the system
credential store where available. On Unix, if the system credential store is
unavailable, credentials are stored as plaintext files in the `credentials`
subdirectory, accessible only to the current user (directory mode 0700 and
file mode 0600). Protect that directory and do not share or commit it.
ChatGPT browser sign-in is currently supported on Windows. Environment variables
remain available. Session logs contain
provider IDs and model IDs, never API keys. Explicit `--model` overrides the
model for the invocation; otherwise a restored session's selection takes
precedence, followed by the configured default, then the `OPENAI_*` environment
variables (including `.env`). Base URLs
must support the OpenAI Chat Completions protocol.

`--model` overrides
`OPENAI_MODEL` for one invocation. Run `aster --help` for the complete list of
currently implemented options.

The existing one-shot backend command is also available:

```powershell
cargo run -p cli -- ask "Explain Rust ownership in one sentence."
```


