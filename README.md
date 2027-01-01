<div align="center">

<img src="aster.webp" alt="Aster on Windows, Linux, and macOS" width="100%">

**A terminal-first AI coding assistant, built with Rust.**

[![Release](https://img.shields.io/github/v/release/orz-ai/aster?style=flat-square&label=release&color=3b82f6)](https://github.com/orz-ai/aster/releases) [![Tests](https://img.shields.io/github/actions/workflow/status/orz-ai/aster/terminal-tests.yml?branch=main&style=flat-square&label=tests)](https://github.com/orz-ai/aster/actions/workflows/terminal-tests.yml) [![Stars](https://img.shields.io/github/stars/orz-ai/aster?style=flat-square&label=stars&color=7c83fd)](https://github.com/orz-ai/aster/stargazers) [![Downloads](https://img.shields.io/github/downloads/orz-ai/aster/total?style=flat-square&label=downloads&color=14b8a6)](https://github.com/orz-ai/aster/releases) [![Rust](https://img.shields.io/badge/rust-stable-1f2937?style=flat-square)](https://www.rust-lang.org/)

[English](README.md)  /  [简体中文](README.zh-CN.md)

[Get started](#getting-started) · [Usage](#usage) · [Commands](#terminal-commands) · [Development](#development)



</div>

---

Aster brings model conversations, workspace tools, and persistent sessions into one terminal workflow. Connect an OpenAI-compatible provider, inspect your project, and keep control over changes as you work.

> **Project status:** The terminal workflow is implemented and under active development. The GPUI desktop application is currently an empty scaffold.

## At a glance

| | |
| --- | --- |
| **[01] Work in context**<br>Streamed responses, Markdown, file tools, and shell commands. | **[02] Stay in control**<br>Tool approvals, configurable file access, and local shell execution. |
| **[03] Keep the thread**<br>Persistent sessions, context usage estimates, and conversation compaction. | **[04] Bring your model**<br>OpenAI-compatible providers, model discovery, and ChatGPT sign-in on Linux, macOS and Windows. |

```text
  YOUR TASK  -->  ASTER  -->  READ / EDIT / RUN
                    |                |
                 SESSION       APPROVE CHANGES
```

File writes, edits, and shell commands require approval by default in interactive mode. See [safety and permissions](#safety-and-permissions) for the exact scope.

## Getting started

[Download a release package](https://github.com/orz-ai/aster/releases/latest), or build from source below.

### Prerequisites

Install the [Rust toolchain](https://rustup.rs/) and Git. The repository selects the stable Rust toolchain. Desktop support is enabled by default and brings in GPUI dependencies; use `--no-default-features` for the terminal-only build.

```sh
git clone https://github.com/orz-ai/aster.git
cd aster
cargo build --locked -p cli
cargo run --locked -p cli -- --help
```

For a terminal-only build:

```sh
cargo build --locked -p cli --no-default-features
```

### Configure a provider

Start Aster in an interactive terminal:

```sh
cargo run --locked -p cli --
```

Use `/providers` to add an OpenAI Chat Completions-compatible provider, then open `/models` to choose a provider and search its models. Model IDs can be left empty to attempt discovery after saving, or entered manually. In the picker, select a custom provider and press `Ctrl+N` to add a model ID; `Ctrl+R` refreshes that provider and `Shift+D` sets the default for new sessions. Press Enter on an existing provider to edit it. On Linux, macOS and Windows, choose **登录 ChatGPT** (Sign in with ChatGPT) in `/providers` to sign in using your default browser.

Linux desktops use `xdg-open` or `gio open`. For SSH or headless Linux, forward the displayed port to the same local port using the SSH command shown in Aster. Replace the user and host, keep the tunnel running, and open the temporary link locally within three minutes. Do not share the link.

<details>
<summary><strong>Configure with environment variables</strong></summary>

Alternatively, create a Git-ignored `.env` file in the project directory:

```dotenv
OPENAI_API_KEY=your-api-key
OPENAI_MODEL=your-model-id
OPENAI_BASE_URL=https://api.openai.com/v1
```

`OPENAI_BASE_URL` is optional and defaults to the OpenAI API. Environment variables provide the fallback when no saved provider is selected. An explicit `--model` overrides the model for that invocation; otherwise a resumed session's selection takes precedence over the saved default and environment variables.

</details>

Provider settings are stored in `~/.aster/providers.json`; set `ASTER_HOME` to use another directory. Credentials are stored separately in the system credential store when available. On Unix, if that store is unavailable, credentials are saved as **plaintext** files in the `credentials` subdirectory, with directory permissions `0700` and file permissions `0600`. Keep this directory private and do not commit or share it. Session logs record provider and model IDs, not API keys.

## Usage

Send a single prompt, read a diff from standard input, or request JSON output:

```sh
cargo run --locked -p cli -- --print "Explain this repository"
git diff | cargo run --locked -p cli -- --print "Review this change"
cargo run --locked -p cli -- --mode json "Inspect this repository"
cargo run --locked -p cli -- ask "Explain Rust ownership in one sentence."
```

## Safety and permissions

Interactive writes, edits, and shell commands require approval by default. Aster does not provide a built-in command sandbox: approved commands run locally with the current user's permissions, can access files and networking available to that user, and are not constrained by `--read-dir` / `--write-dir`.

<details>
<summary><strong>Approval policies and file access</strong></summary>

The agent's tools operate with the current user's permissions. By default, the interactive interface asks before `write`, `edit`, or `bash`: allow once, allow the same tool and arguments for the current session, deny, or press `4` to trust all commands and file changes for this session. Tool selection and file access rules still apply. Session approvals are cleared when switching or starting a session. Read operations do not require approval. The dialog shows the working directory and arguments; use PageUp/PageDown to inspect long requests. Esc stops the turn.

Use `--approval deny` to reject these operations or `--approval allow` to run them without asking. In non-interactive mode, the default `ask` policy denies operations that require approval; use `--approval allow` only when unattended execution is intended. These policies are not a sandbox: approved commands run with the current user's permissions. Limit tools with `--tools read,bash` or disable them with `--no-tools`. Include a UTF-8 file in a prompt with `@path`.

Press Esc to stop the current turn. Shell commands are terminated as a process group on Unix or with `taskkill /T` on Windows; the tool result reports cleanup failures and the command PID. Processes that detach from the group or tree cannot always be identified or stopped, so verify any background tasks separately.

### File-tool directory access

The built-in `read`, `write`, and `edit` tools default to the directory where Aster was started. Set read and write roots independently with repeatable `--read-dir` and `--write-dir` options. Specifying a list replaces the default for that access type; use `.` explicitly if the starting directory should remain accessible:

```sh
cargo run --locked -p cli -- --read-dir . --read-dir /shared/docs --write-dir ./src
```

**Project instructions**. Aster loads the optional user file `$ASTER_HOME/AGENTS.md` (default `~/.aster/AGENTS.md`) only when its path is already readable. It never grants access to your home or credentials automatically. It then walks from the nearest Git root inside the allowed read tree (otherwise the readable root) to the working directory. Entering a child scope through a file tool, a search directory or an explicit path loads that directory’s `AGENTS.md` for the turn. More specific rules take priority only in their subtree. If a file change discovers new instructions, Aster defers the change so the model can review them before retrying. Missing, ignored or unauthorized instructions are skipped. Open `/status` to inspect sources.

**Choose context in chat**. Type `@` at the start of a word or run `/context` to search. Enter adds a file or a directory, Tab opens the selected list, Enter removes a selected file, and Esc returns to the editor. The editor shows the selected count. Each file is checked again before sending, and a changed or inaccessible file must be selected again. Directories must contain at most 20 readable UTF-8 files, each at most 100 KB, and a request may include at most 200 KB total. Search shows up to 200 results per query. All paths obey the read roots and ignore rules.

**Native search**. Use `glob` with `{"pattern":"**/*.rs"}` or `grep` with `{"pattern":"fn main","glob":"**/*.rs"}`. Both accept a directory `path` (default `.`), `limit` (50 by default, maximum 200) and `offset`. Pass `next_offset` back as `offset` until null. Results are sorted by directory traversal and paged by matches. Regex search returns one excerpt per matching line (1-based, up to 400 characters). Binary, unreadable or non-UTF-8 files and files over 2 MiB are skipped and counted.

**Context exclusions**. From the outermost allowed read root, Aster applies defaults, then each directory’s `.gitignore` and `.asterignore` in that order. Git-style patterns closer to the file win. Use `!.env.example` to include a sample. Re-include excluded parent directories first. Defaults skip `.env`, `.env.*`, `.git/`, `.aster/`, `node_modules/`, `target/`, `dist/`, `build/`, `.venv/` and `__pycache__/`. Ignored reads report the rule, including explicit references. Negation cannot grant access. File reads reject symbolic links.

Roots must already exist and are resolved to their actual paths at startup. Use those actual paths for absolute file requests. `edit` requires both read and write access. File-tool paths containing `..` are rejected, and symlinks cannot escape the selected root. On Unix, files with multiple hard links are rejected. System file permissions still apply. These checks apply to file tools, project instructions and explicit CLI `@path` input. Session storage and approved shell commands are separate. They are not an OS sandbox and do not defend against every concurrent filesystem change or platform-specific hard-link behavior.

</details>

## Terminal commands

In the terminal interface, Enter sends a message and Shift+Enter inserts a newline when the terminal reports the modifier. If your terminal cannot distinguish Shift+Enter, use Ctrl+J instead. Press Esc while a response is running to stop it and continue the conversation; already executed tool effects remain, and detached or child processes may continue running. Use the mouse wheel or PageUp/PageDown to scroll, and Ctrl+C to exit. Type `/` to discover commands; Tab completes a matching command.

The footer adapts to terminal width. Counts are compact estimates; use `/status` for exact displayed values and the full model name.

| Command | Purpose |
| --- | --- |
| `/providers` | Manage providers. Enter edits or reauthorizes, Ctrl+R refreshes models, and Delete followed by Y confirms removal. |
| `/models` | Choose a provider, then a model. Esc goes back, Ctrl+N adds a custom model, Ctrl+R refreshes that provider’s models and Shift+D sets the default. |
| `/settings` | Show the active and default models. |
| `/status` | Show the full model name and context usage details. |
| `/sessions` or `/resume` | Search and switch sessions. |
| `/session`, `/new`, `/help`, `/exit` | Inspect the current session, start a new one, show help, or exit. |

<details>
<summary><strong>Model discovery and session storage</strong></summary>

Model discovery supports ChatGPT authorization and providers exposing an OpenAI-compatible `GET /models` endpoint. Results are merged with the existing list; manual and previously cached models, the current model, and the default are preserved. For custom providers, remove old models by editing the provider with `/providers`; refreshing a ChatGPT account does not delete cached models. Some providers do not expose a compatible listing endpoint or may list models that cannot be used for chat; enter model IDs manually if discovery fails. When using environment variables without a saved provider, first add the provider through `/providers` to use the picker.

Sessions are saved under `.aster/sessions` in the current directory. Use `--continue` to resume the latest session, `--session path/to/session.jsonl` to open a specific session, or `--no-session` for an in-memory session. Older JSON and version 1 JSONL sessions can be read and continued; new typed records are not readable by older Aster versions.

In the provider form, Ctrl+A clears the current field and Ctrl+K removes an existing API key when the key field is selected.

</details>

<details>
<summary><strong>Network errors and retries</strong></summary>

### Network retries

Model requests distinguish authentication failures, rate limits, timeouts, connection errors, and server errors. Before a response starts, Aster retries timeouts, connection failures, HTTP 408/429 and 500/502/503/504 up to twice with exponential backoff. It respects `Retry-After`; if the requested wait exceeds 30 seconds, it reports the error instead of retrying early. Authentication and certificate errors are not retried. Once a response begins, failures are reported without replaying the request, avoiding duplicate streamed text or tool calls. Esc can cancel a request or a retry wait. A retry may still incur provider charges if the earlier request was processed before the connection failed.

</details>

<details>
<summary><strong>Context usage and compaction</strong></summary>

### Long conversations

The footer estimates the current context. Use `/status` to see the latest recorded provider input and output counts. Aster saves them with the reply and estimates only subsequent messages. Reopening a session restores this baseline if the model, request history, system prompt and tools still match. Older logs without usage use a local estimate of the active context, including any summary. These estimates are unsuitable for billing. Streaming Chat Completions request usage by default. If the endpoint explicitly rejects the option, Aster retries without it. Set `ASTER_REQUEST_USAGE=0` to disable it.

**Usage and cost** · `/status` shows the last request, current turn and session totals across models. Each completed model response counts once, including tool loops and summaries. Cache hits are part of input. If a value is missing, its cumulative total is unknown. Older logs may lack summary usage. Cancelled or failed requests may still appear on your invoice.

Aster prefers `usage.cost_usd` or `usage.cost` with USD currency. Otherwise Chat Completions estimates cost using exact endpoint and model matches in `ASTER_PRICES`, then a [flat-rate snapshot](crates/backends/src/prices.json) from [models.dev](https://models.dev/). Rates may change. No price is inferred for subscriptions or unlisted proxies. Estimates use reported tokens only and are saved with the request.

Set USD per million tokens using the base URL without a trailing slash. Omit `cache_read` only for uniform input pricing. A separate cache price requires a reported hit count.

```sh
export ASTER_PRICES='{"https://example.com/v1":{"my-model":{"input":2,"output":8,"cache_read":0.5}}}'
```

Aster uses the context window supplied by model metadata when available. `--context-window 128000` overrides it. Each turn saves the known window for that provider and model. If neither source nor the session provides a window, Aster uses 128,000 tokens as a **conservative compaction threshold**, shown in `/status`. The footer shows usage, window and percentage. The `/status` dialog shows the window source and cache hit rate (cached input divided by total input). Scroll with the mouse wheel or arrow keys and close with Esc or Enter. The configured or fallback threshold triggers compaction at 90% of its value. A model with a smaller actual window may still reject a request before that point.

If a provider returns a recognized structured context-window overflow error before streaming output, Aster attempts to summarize older complete turns and retries once. If there are no eligible turns, summarization fails, or the provider uses an unrecognized error format, the request fails and the full session remains available. Compaction preserves the first user message and the current turn, retaining the preceding turn when space permits. Long histories and oversized saved summaries are processed in chunks that may require multiple requests. If a generated summary still exceeds its budget, Aster keeps both ends and marks the omission. Some details may be lost. The original history remains in the session log. When the provider/model has a stable identity, Aster stores a derived summary in that same log and reuses it only after verifying the model identity and original history; a mismatch triggers new compaction when needed. New session logs and logs receiving a summary are made private on Unix. An oversized current turn cannot be compacted away and may need to be shortened. Model windows obtained from the ChatGPT model list are stored per model; for other providers, set the override to the documented limit.

</details>



## Development

```sh
cargo test --locked --workspace
cargo run --locked -p cli -- run    # Built-in smoke case
cargo run --locked -p cli -- ui     # Desktop scaffold
```

Every push to `main` builds the default CLI for Linux x64, Windows x64,
macOS Intel, and macOS Apple Silicon. After all four builds pass, GitHub
Actions publishes their archives and SHA-256 checksums to a GitHub Release
named `Aster v1.0.0` with the tag `v1.0.0`. Archives are named `Aster-v1.0.0-<target>`. Each successful build updates the tag and assets to the latest `main` commit.
These builds are not code-signed or notarized.

To build and package locally on a matching host, install Python 3 and the Rust
target, then run `python scripts/package.py --target <rust-target-triple>
--version <version>`. Archives are written to `dist/`.

The workspace is organized into six crates:

| Crate | Responsibility |
| --- | --- |
| `domain` | Domain models and extension traits. |
| `runtime` | Agent and tool execution, timeouts, events, and evaluation. |
| `backends` | Model providers and the mock agent. |
| `storage` | JSONL run results and conversation sessions. |
| `ui` | GPUI desktop scaffold. |
| `cli` | Terminal interface and command-line entry point. |

Both interactive mode and `ask` use the coding agent; `ask` runs with a fresh in-memory session. An in-memory session does not isolate filesystem effects. Evaluation compares output with a case's `expected` value when provided; otherwise successful execution passes. Evaluation retries, batch scheduling, and SQLite are not yet implemented.

### Task plans

The agent can create and update a plan with `update_plan`. Each step is pending, in progress, completed, blocked or cancelled. Blocked steps include a reason, and only one step can be in progress. Use `/plan` to view the latest plan. Plans are saved in the session and included in the context after compaction. A stopped or failed turn marks in-progress work blocked, so inspect actual changes before resuming.

### Pasting content

Paste text, multiline text, or an image file path. Text longer than 1,000 characters is collapsed in the editor and expanded when sent; each text paste is limited to 4 MB. Use Ctrl+V, Alt+V or right-click in the editor to paste from the system clipboard, or paste a PNG, JPEG, GIF, or WebP file path. Non-image files are pasted as paths; their contents are not read automatically. Backspace or Delete removes a nearby placeholder. Images are limited to 10 MB and 16 million pixels each, with at most four images and 20 MB per message. Images are saved in the session and sent to the selected model, which must support image input. Try Alt+V if your terminal intercepts Ctrl+V.

### Copy a reply

Drag directly over the conversation to select text, then press Ctrl+C or Enter to copy, or Esc to clear. Scroll while dragging to extend the selection across the viewport. Enter `/copy` to open the latest assistant reply as its original Markdown. Use ↑/↓ to move by source line, hold Shift with ↑/↓ or PageUp/PageDown to extend the selection across the reply, or press Ctrl+A to select all. Enter copies the selection and Esc closes the panel. Mouse wheel moves through lines, and Shift+wheel extends the selection where the terminal sends the modifier. The system clipboard needs `wl-copy`, `xclip` or `xsel` on Linux, `pbcopy` on macOS, or PowerShell on Windows. Aster reports a failure if none is available. Terminal-native selection remains available according to your terminal’s own mouse-selection shortcut.

### Tool output

Expand a tool call in the execution record to inspect its output and elapsed time. Live foreground command output is kept up to 1 MiB and marked when truncated. The model receives up to 100 KB. Expandable output is saved in the session, including after reopening. Tool output may contain sensitive data and is not redacted.

### Background tasks

Set `background: true` on the `bash` tool to start a managed process. It requires the same command approval as a foreground command. `timeout_seconds` defaults to 3600 and is limited to 86400 seconds. Use `task_list`, `task_output`, `task_input` and `task_stop` from the agent. Task input requires approval. Add `tty: true` together with `background: true` to allocate a virtual terminal for terminal applications.

In the interactive CLI, `/tasks start nano notes.txt` starts a terminal task and `/tasks attach 1` opens it. Keyboard input, colors and resizing are forwarded. Ctrl+] detaches without stopping the task. Mouse input and some advanced terminal protocols are not forwarded. Direct starts obey `--approval deny` and require the `bash` tool. `/tasks` lists tasks, `/tasks output ID` shows the last 128 KiB, `/tasks input ID text` writes a line, `/tasks close ID` closes stdin, and `/tasks stop ID` stops it. Include a newline in agent input when a command waits for a line. Tasks end on timeout, session switch, new session or normal exit. Aster reports cleanup failures. Detached descendants can survive and require manual inspection.

### File review

`apply_patch` accepts `{"files":[{"path":"src/a.rs","patch":"@@ -1 +1 @@\n-old\n+new\n"}]}`. Provide one unified diff per existing UTF-8 file (up to 32 files), with exact old lines and context for insertions. The batch shares a preview and approval. All baselines are checked before writing. A write failure triggers reverse rollback and reports any incomplete recovery. This is not crash-atomic. Use `/undo` to revert the turn.

Review the diff with PgUp / PgDn. Press 1 to apply once or 3 to deny. Option 2 remembers identical arguments and original contents. Full trust and allow mode skip prompts. Overwrites require read and write access. A changed baseline stops the operation. Opt into deletion with `--tools read,write,edit,delete,bash`.

### Undo

`/undo` reverts the latest turn with successful file changes, including work completed before an interruption. A content conflict stops preflight. Multi-file undo is non-atomic and reports partial progress on failure. Checkpoints live in memory until session switch or exit. Shell side effects and newly created parent directories are excluded.

### Activity

Use `/activity` for the latest turn or `/activity all` for the entire conversation, including sessions reopened via `/sessions`. The report pairs calls with results and flags failures, interruptions, denials, unknown outcomes and completed undos. It shows known command names and selected subcommands, hiding arguments, file contents, raw output and paths matching sensitive patterns. Treat the original session logs and chat transcript as sensitive.

### Terminal formatting

Replies support heading levels, emphasis, strikethrough, links, nested quotes, task lists, definition lists, footnotes and tables. GitHub alerts use distinct colors. Fenced `diff` and `patch` blocks highlight additions and deletions. Wrapped list items keep their indentation, and narrow tables switch to labeled fields.

Images display alt text and the destination without downloading files. Math retains its LaTeX source. HTML is shown as text, with inline `<br>` rendered as a line break.

### Inspect execution

During execution, Aster shows progress, commands and the latest four lines of output. The group folds when the turn finishes unless you opened details. Click a summary or command to expand or collapse it. Press `Ctrl+O` to open the latest group or ↑ in an empty editor to select it. Use ↑ / ↓ to navigate, Enter to toggle details and PgUp / PgDn to scroll. Press `Ctrl+O` again to return to the bottom. Esc still stops an active turn. Live previews and expanded details can include sensitive commands and output.
