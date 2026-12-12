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
| **[01] Work in context**<br>Streamed responses, Markdown, file tools, and shell commands. | **[02] Stay in control**<br>Tool approvals, configurable file access, and an optional Linux shell sandbox. |
| **[03] Keep the thread**<br>Persistent sessions, context usage estimates, and conversation compaction. | **[04] Bring your model**<br>OpenAI-compatible providers, model discovery, and Windows ChatGPT sign-in. |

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

Use `/connect` to add an OpenAI Chat Completions-compatible provider, then use `/models` to search and select a model. Model IDs can be left empty to attempt discovery after saving, or entered manually. In the picker, `Ctrl+R` refreshes the selected model's provider and `Shift+D` sets the default for new sessions. `/connect NAME` edits an existing provider. Windows users can also choose **Continue with ChatGPT** in `/connect`.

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

Interactive writes, edits, and shell commands require approval by default. Shell sandboxing is off by default: approved commands run locally with the current user's permissions, can access files and networking available to that user, and are not constrained by `--read-dir` / `--write-dir`. The Linux sandbox below can be enabled explicitly when isolation is needed.

<details>
<summary><strong>Approval policies and file access</strong></summary>

The agent's tools operate with the current user's permissions. By default, the interactive interface asks before `write`, `edit`, or `bash`: allow once, allow the same tool and arguments for the current session, or deny. Session approvals are cleared when switching or starting a session. Read operations do not require approval. The dialog shows the working directory and arguments; use PageUp/PageDown to inspect long requests. Esc stops the turn.

Use `--approval deny` to reject these operations or `--approval allow` to run them without asking. In non-interactive mode, the default `ask` policy denies operations that require approval; use `--approval allow` only when unattended execution is intended. These policies are not a sandbox: approved commands run with the current user's permissions. Limit tools with `--tools read,bash` or disable them with `--no-tools`. Include a UTF-8 file in a prompt with `@path`.

Press Esc to stop the current turn. Shell commands are terminated as a process group on Unix or with `taskkill /T` on Windows; the tool result reports cleanup failures and the command PID. Processes that detach from the group or tree cannot always be identified or stopped, so verify any background tasks separately.

### File-tool directory access

The built-in `read`, `write`, and `edit` tools default to the directory where Aster was started. Set read and write roots independently with repeatable `--read-dir` and `--write-dir` options. Specifying a list replaces the default for that access type; use `.` explicitly if the starting directory should remain accessible:

```sh
cargo run --locked -p cli -- --read-dir . --read-dir /shared/docs --write-dir ./src
```

Roots must already exist and are resolved to their actual paths at startup. Use those actual paths for absolute file requests. `edit` requires both read and write access. File-tool paths containing `..` are rejected, and symlinks cannot escape the selected root. On Unix, files with multiple hard links are rejected. System file permissions still apply. These checks apply to file tools and project instructions read by the agent; they do not constrain explicitly supplied `@path` input, session storage, or approved shell commands. They are not an OS sandbox and do not defend against every concurrent filesystem change or platform-specific hard-link behavior.

</details>

## Terminal commands

In the terminal interface, Enter sends a message and Shift+Enter inserts a newline when the terminal reports the modifier. If your terminal cannot distinguish Shift+Enter, use Ctrl+J instead. Press Esc while a response is running to stop it and continue the conversation; already executed tool effects remain, and detached or child processes may continue running. Use the mouse wheel or PageUp/PageDown to scroll, and Ctrl+C to exit. Type `/` to discover commands; Tab completes a matching command.

The footer adapts to terminal width. Counts are compact estimates (`*` marks the fallback threshold and `+` indicates compaction); use `/status` for exact displayed values and the full model name.

| Command | Purpose |
| --- | --- |
| `/connect` | Add or edit a provider, or sign in with ChatGPT on Windows. |
| `/providers` | List providers; `/providers delete NAME` removes one. |
| `/models` | Search and select a model; Ctrl+R refreshes its provider and Shift+D sets the default. |
| `/settings` | Show the active and default models. |
| `/status` | Show the full model name and context usage details. |
| `/sessions` or `/resume` | Search and switch sessions. |
| `/session`, `/new`, `/help`, `/exit` | Inspect the current session, start a new one, show help, or exit. |
| `/refresh-models [provider]` | Refresh the named provider, or the current provider when omitted. |

<details>
<summary><strong>Model discovery and session storage</strong></summary>

Model discovery supports ChatGPT authorization and providers exposing an OpenAI-compatible `GET /models` endpoint. Results are merged with the existing list; manual and previously cached models, the current model, and the default are preserved. For custom providers, remove old models by editing the provider with `/connect NAME`; refreshing a ChatGPT account does not delete cached models. Some providers do not expose a compatible listing endpoint or may list models that cannot be used for chat; enter model IDs manually if discovery fails. When using environment variables without a saved provider, first add the provider through `/connect` to use the picker.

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

The status line distinguishes estimated current context from the input and output token counts reported by the provider for the last request. When usage is available, Aster uses it as a baseline and estimates subsequent messages; without it, the entire count is a rough estimate. This is not a model-specific tokenizer and is not a billing figure. ChatGPT Responses usage and non-streaming OpenAI-compatible usage are captured when returned. For streaming Chat Completions, Aster requests usage on the official OpenAI endpoint; set `ASTER_REQUEST_USAGE=1` for compatible providers that support `stream_options.include_usage`. Some providers omit usage or reject this option. In PowerShell, set it with `$env:ASTER_REQUEST_USAGE="1"` before starting Aster.

Aster uses the context window supplied by model metadata when available. `--context-window 128000` overrides it. When neither is available, Aster uses 32,768 tokens as a **conservative compaction threshold**, not as a claim about the model's real limit, and labels it in the status line. The configured or fallback threshold triggers compaction at 75% of its value. A model with a smaller actual window may still reject a request before that point.

If a provider returns a recognized structured context-window overflow error before streaming output, Aster attempts to summarize older complete turns and retries once. If there are no eligible turns, summarization fails, or the provider uses an unrecognized error format, the request fails and the full session remains available. Compaction preserves the first user message and recent complete turns but summaries can omit details; it also incurs an extra model request. Model windows obtained from the ChatGPT model list are stored per model; for other providers, set the override to the documented limit.

</details>

<details>
<summary><strong>Linux shell sandbox</strong></summary>

### Shell sandbox

On Linux, install `bubblewrap` and use `--sandbox restricted` to isolate the `bash` tool. IP and Unix sockets are disabled by default; `--sandbox-network on` enables IPv4/IPv6 networking while Unix sockets remain disabled. For example:

```sh
aster --sandbox restricted
aster --sandbox restricted --sandbox-network on --read-dir . --write-dir ./src
```

The sandbox applies only to shell commands, not model-provider connections, built-in file tools, sessions, or explicit `@path` input. Approval policies still apply. Commands can read the configured read and write roots, but every host directory is mounted read-only; only the sandbox’s temporary `/tmp` is writable, and its contents do not persist after the command. Even when `--write-dir` is set, a restricted shell cannot write there. Use the built-in `write` / `edit` tools and the applicable approvals for project changes. The sandbox also mounts `/usr` and system executable directories read-only, provides a temporary `/tmp`, and clears the inherited environment, so some development tools, credentials, and proxies require separate setup. Sandbox roots cannot overlap system directories or be `/tmp` itself.

Offline mode combines a Linux network namespace with seccomp to block socket operations (including Unix sockets and socketpair) and io_uring, so programs that depend on local sockets may not work. It supports x86_64 and aarch64; other architectures fail closed. With networking enabled, only IPv4/IPv6 sockets are permitted; Unix sockets remain blocked. IP networking, including local services, may provide external access. This option applies to tool commands, not model-provider connections.

Mount sources are pinned to directory handles opened at configuration time to prevent root-path replacement during startup; concurrent changes inside an authorized directory are not fully isolated. Read-only mounts prevent writes through hard links, including links created after the sandbox starts. A hard link inside an authorized root can still be read even when its other name is outside the root, and host-side changes within that directory remain visible. Sensitive files inside authorized roots are visible, so this is not a confidentiality boundary. This is not a container or VM. It requires a root-owned `/usr/bin/bwrap` that is not group/world writable, `/bin/bash`, kernel namespaces, seccomp, and sufficient permissions. If unavailable, commands fail without an unsandboxed fallback.

Restricted mode is unsupported on macOS and Windows and fails rather than running without isolation. macOS system sandboxing and Windows AppContainer, restricted tokens, and Job Objects are possible directions for future evaluation; file, process, and network isolation are not implemented on those platforms.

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
