<div align="center">

<img src="aster.webp" alt="Aster 在 Windows、Linux 和 macOS 上的界面" width="100%">

**为终端而生的 Rust AI 编程助手。**

[![Release](https://img.shields.io/github/v/release/orz-ai/aster?style=flat-square&label=release&color=3b82f6)](https://github.com/orz-ai/aster/releases) [![Tests](https://img.shields.io/github/actions/workflow/status/orz-ai/aster/terminal-tests.yml?branch=main&style=flat-square&label=tests)](https://github.com/orz-ai/aster/actions/workflows/terminal-tests.yml) [![Stars](https://img.shields.io/github/stars/orz-ai/aster?style=flat-square&label=stars&color=7c83fd)](https://github.com/orz-ai/aster/stargazers) [![Downloads](https://img.shields.io/github/downloads/orz-ai/aster/total?style=flat-square&label=downloads&color=14b8a6)](https://github.com/orz-ai/aster/releases) [![Rust](https://img.shields.io/badge/rust-stable-1f2937?style=flat-square)](https://www.rust-lang.org/)

[English](README.md)  /  [简体中文](README.zh-CN.md)

[快速开始](#快速开始) · [使用方法](#使用方法) · [终端命令](#终端命令) · [开发](#开发)



</div>

---

在终端里连接模型、探索项目并处理任务。Aster 将对话、工作区工具和持久化会话放在一起，让你在开发过程中掌握操作的主动权。

> **项目状态：**终端工作流已实现，项目仍在开发中；GPUI 桌面应用目前仅为空白骨架。

## 一览

| | |
| --- | --- |
| **[01] 面向工作区**<br>流式回复、Markdown、文件工具与命令执行。 | **[02] 操作可控**<br>工具确认、可配置文件权限，以及可选的 Linux 命令沙箱。 |
| **[03] 延续上下文**<br>持久化会话、上下文用量估算与对话压缩。 | **[04] 连接你的模型**<br>OpenAI 兼容供应商、模型发现和 Windows ChatGPT 登录。 |

```text
  YOUR TASK  -->  ASTER  -->  READ / EDIT / RUN
                    |                |
                 SESSION       APPROVE CHANGES
```

交互模式下，文件写入、编辑和命令执行默认需要确认。具体范围见[安全与权限](#安全与权限)。

## 快速开始

[下载发布包](https://github.com/orz-ai/aster/releases/latest)，或按照下面的步骤从源码构建。

### 环境要求

安装 [Rust 工具链](https://rustup.rs/)和 Git。仓库使用 stable Rust 工具链。默认启用桌面功能并引入 GPUI 依赖；仅构建终端版本时可以使用 `--no-default-features`。

```sh
git clone https://github.com/orz-ai/aster.git
cd aster
cargo build --locked -p cli
cargo run --locked -p cli -- --help
```

仅构建终端版本：

```sh
cargo build --locked -p cli --no-default-features
```

### 配置供应商

在交互式终端中启动 Aster：

```sh
cargo run --locked -p cli --
```

使用 `/connect` 添加兼容 OpenAI Chat Completions 的供应商，再通过 `/models` 搜索和选择模型。添加供应商时模型 ID 可留空，保存后会尝试自动获取；也可以手动填写。在模型选择界面，`Ctrl+R` 刷新选中模型所属服务商，`Shift+D` 将模型设为新会话的默认模型。`/connect NAME` 可以编辑已有供应商。Windows 用户也可以在 `/connect` 中选择 **Continue with ChatGPT**。

<details>
<summary><strong>使用环境变量配置</strong></summary>

也可以在项目目录创建 Git 已忽略的 `.env` 文件：

```dotenv
OPENAI_API_KEY=your-api-key
OPENAI_MODEL=your-model-id
OPENAI_BASE_URL=https://api.openai.com/v1
```

`OPENAI_BASE_URL` 可省略，默认使用 OpenAI API。没有选择已保存供应商时，程序使用环境变量配置。显式指定的 `--model` 覆盖本次调用的模型；否则，恢复会话时的模型选择优先于已保存的默认模型和环境变量。

</details>

供应商配置保存在 `~/.aster/providers.json`，可通过 `ASTER_HOME` 更改目录。凭据与供应商配置分开保存，优先使用系统凭据库。在 Unix 上，如果系统凭据库不可用，凭据会以**明文**保存在 `credentials` 子目录中，目录权限为 `0700`，文件权限为 `0600`。请保护该目录，不要提交或分享。会话日志记录供应商和模型 ID，不记录 API Key。

## 使用方法

单次提问、通过标准输入传入差异，或使用 JSON 输出：

```sh
cargo run --locked -p cli -- --print "解释这个仓库"
git diff | cargo run --locked -p cli -- --print "审查这些更改"
cargo run --locked -p cli -- --mode json "检查这个仓库"
cargo run --locked -p cli -- ask "用一句话解释 Rust 所有权。"
```

## 安全与权限

交互模式下，写入、编辑和命令执行默认需要确认。默认不启用命令沙箱：获准的 shell 命令在本机以当前用户权限运行，可读写用户有权限访问的目录并使用网络，`--read-dir` / `--write-dir` 不限制 shell。需要隔离时，可显式启用下方的 Linux 沙箱。

<details>
<summary><strong>审批策略与文件访问范围</strong></summary>

Agent 工具以当前用户的权限运行。默认情况下，交互界面会在执行 `write`、`edit` 或 `bash` 前询问：仅允许本次、在当前会话允许完全相同的工具和参数，或拒绝。切换或新建会话会清除会话授权；读取文件无需审批。确认窗口显示工作目录和参数，可使用 PageUp/PageDown 查看长内容，Esc 停止本轮回复。

使用 `--approval deny` 拒绝这些操作，或使用 `--approval allow` 免询问执行。在非交互模式下，默认 `ask` 策略会拒绝需要确认的操作；仅在确实需要无人值守执行时使用 `--approval allow`。审批不是沙箱：获准的命令仍以当前用户权限运行。使用 `--tools read,bash` 限制允许的工具，或使用 `--no-tools` 禁用工具。在提示词中使用 `@path` 可引入 UTF-8 文件。

按 Esc 可停止当前回复。Unix 上会终止命令进程组，Windows 上使用 `taskkill /T` 清理进程树；清理失败时工具结果会显示警告和命令 PID。脱离进程组或进程树的后台任务不一定能被发现或停止，需要另行检查。

### 文件工具目录权限

内置的 `read`、`write` 和 `edit` 默认只能访问启动 Aster 时所在的目录。可以分别使用可重复指定的 `--read-dir` 和 `--write-dir` 配置读、写目录。指定某类目录后，该列表会替代对应的默认目录；如果仍需访问启动目录，请显式加入 `.`：

```sh
cargo run --locked -p cli -- --read-dir . --read-dir /shared/docs --write-dir ./src
```

授权目录必须已存在，启动时会解析为实际路径；使用绝对路径访问时请使用实际路径。`edit` 同时需要读取和写入权限。文件工具会拒绝包含 `..` 的路径，符号链接不能跳出所选授权目录；在 Unix 上还会拒绝具有多个硬链接的文件。系统本身的文件权限仍然生效。

这些限制适用于文件工具及 Agent 读取的项目指令，不限制用户明确提供的 `@path` 输入、会话存储或获准执行的 shell 命令。它们不是操作系统沙箱，不能防御所有并发文件系统变更或各平台的硬链接行为。

</details>

## 终端命令

终端界面中，Enter 发送消息，Shift+Enter 换行；如果终端无法区分 Shift+Enter，可以使用 Ctrl+J 换行。回复过程中按 Esc 可停止当前回复并继续对话；工具已产生的更改不会撤销，子进程或后台进程也可能继续运行。使用鼠标滚轮或 PageUp/PageDown 滚动，Ctrl+C 退出。输入 `/` 查看命令，Tab 补全匹配的命令。

底部状态栏会根据终端宽度精简显示；token 数以缩写形式显示估算值，`*` 表示使用保守阈值，`+` 表示已压缩。输入 `/status` 查看完整数字和模型名称。

| 命令 | 用途 |
| --- | --- |
| `/connect` | 添加或编辑供应商，或在 Windows 上登录 ChatGPT。 |
| `/providers` | 列出供应商；`/providers delete NAME` 删除指定供应商。 |
| `/models` | 搜索和选择模型；Ctrl+R 刷新所选服务商，Shift+D 设置默认模型。 |
| `/settings` | 查看当前模型和默认模型。 |
| `/status` | 查看完整模型名称和上下文用量详情。 |
| `/sessions` 或 `/resume` | 搜索并切换会话。 |
| `/session`、`/new`、`/help`、`/exit` | 查看当前会话、新建会话、显示帮助或退出。 |
| `/refresh-models [服务商名称]` | 刷新指定服务商；省略名称时使用当前服务商。 |

<details>
<summary><strong>模型发现与会话存储</strong></summary>

模型刷新支持 ChatGPT 授权和提供 OpenAI 兼容 `GET /models` 接口的供应商。刷新结果会合并到已有列表，不删除手动添加或先前缓存的模型，也不会改变当前模型或默认模型；自定义供应商可以通过 `/connect NAME` 编辑旧模型；ChatGPT 账号的已缓存模型不会由刷新操作删除。部分服务商没有兼容的模型列表接口，或返回的列表包含不能用于聊天的模型；获取失败时可以手动填写模型 ID。仅使用环境变量、尚未保存为服务商时，请先通过 `/connect` 添加，再使用模型选择器。

会话保存在当前目录的 `.aster/sessions` 下。使用 `--continue` 恢复最近的会话，使用 `--session path/to/session.jsonl` 打开指定会话，或使用 `--no-session` 创建内存会话。旧版 JSON 和版本 1 JSONL 会话可以读取和继续；新版本写入的类型化记录不能由旧版 Aster 读取。

供应商表单中，Ctrl+A 清空当前字段；选中 API Key 字段时，Ctrl+K 可移除已保存的密钥。

</details>

<details>
<summary><strong>网络错误与重试</strong></summary>

### 网络错误与重试

模型请求会区分认证失败、限流、超时、连接错误和服务端错误。收到响应之前，Aster 对超时、连接失败、HTTP 408/429 和 500/502/503/504 最多重试两次，使用指数退避。它会遵守 `Retry-After`；若服务端要求等待超过 30 秒，则直接报告错误，不会提前重试。认证错误和证书错误不会重试。开始接收响应后发生错误时不会重放请求，避免重复显示流式内容或重复生成工具调用。Esc 可取消请求或重试等待。此前的请求即使连接失败，也可能已被供应商处理并计费。

</details>

<details>
<summary><strong>上下文用量与对话压缩</strong></summary>

### 长对话上下文

状态栏分别显示当前上下文的**估算值**，以及供应商为上一次请求返回的输入和输出 token。供应商返回用量时，Aster 以其为基准估算后续新增消息；没有用量时则只能粗略估算全部内容。这不是模型专用 tokenizer，不能用作计费依据。ChatGPT Responses 及非流式 OpenAI 兼容接口返回用量时会被读取；流式 Chat Completions 对 OpenAI 官方地址主动请求用量。兼容接口若支持 `stream_options.include_usage`，可以设置 `ASTER_REQUEST_USAGE=1`；有些供应商不返回用量或不支持此选项。PowerShell 中可执行 `$env:ASTER_REQUEST_USAGE="1"` 后启动 Aster。

Aster 优先使用供应商模型元数据中的上下文窗口；`--context-window 128000` 可以显式覆盖。两者都没有时，使用 32,768 token 作为**保守压缩阈值**，状态栏会标明；它不是对模型真实窗口大小的断言。达到所选窗口或保守阈值的 75% 时尝试压缩。若模型真实窗口更小，供应商仍可能在此前拒绝请求。

供应商在流式输出前返回可识别的结构化上下文超限错误时，Aster 会尝试概括较早的完整对话并重试一次。如果没有可压缩的旧对话、摘要失败，或供应商使用了无法识别的错误格式，请求会报错，完整会话仍会保留。压缩保留首条用户消息和近期完整对话，但摘要可能遗漏细节，也会产生额外模型请求。ChatGPT 模型列表返回的窗口会按模型保存；其他供应商可根据其文档使用参数覆盖。

</details>

<details>
<summary><strong>Linux 命令沙箱</strong></summary>

### 命令沙箱

Linux 上安装 `bubblewrap` 后，可用 `--sandbox restricted` 为 `bash` 工具启用隔离；默认禁止创建 IP 和 Unix 套接字，使用 `--sandbox-network on` 允许 IPv4/IPv6 网络；Unix 套接字始终禁用。例：

```sh
aster --sandbox restricted
aster --sandbox restricted --sandbox-network on --read-dir . --write-dir ./src
```

沙箱只影响 shell 工具，不影响模型供应商连接、内置文件工具、会话或 `@path` 输入；操作确认策略仍然生效。命令可读取配置的读写目录，但所有宿主目录均以只读方式挂载；只能写入沙箱内的临时 `/tmp`，命令结束后临时内容不会保留。即使设置了 `--write-dir`，受限 shell 也不能写入该目录；需要修改项目文件时请使用内置 `write` / `edit` 工具，并通过对应审批。沙箱还只读挂载 `/usr` 和系统程序目录，提供临时 `/tmp`，清空原有环境变量；因此部分开发工具、凭据和代理需要另行配置。沙箱根目录不得与系统目录冲突，也不能是 `/tmp` 本身。

网络关闭时使用 Linux 网络命名空间和 seccomp 禁止套接字操作（包括 Unix 套接字与 socketpair）及 io_uring，因此依赖本地套接字的工具也可能无法运行；仅支持 x86_64 和 aarch64，其他架构会安全失败。网络开启时仅允许 IPv4/IPv6 套接字，Unix 套接字仍被禁止；IP 网络（包括本机服务）可能提供外部访问。该选项只控制工具命令，不影响模型供应商连接。

挂载源固定到启动时打开的目录句柄，避免授权根路径在启动期间被替换；但授权目录内部的并发变更仍无法完全隔离。只读挂载阻止通过硬链接修改宿主文件，包括沙箱启动后新建的硬链接；但目录内指向其他位置的硬链接仍然可被读取，且宿主进程对目录内容的并发更改对沙箱可见。授权目录中的敏感文件也对命令可见，不应将其视为保密边界。该功能不是容器或虚拟机。需要 root 拥有且不可被组或其他用户写入的 `/usr/bin/bwrap`、`/bin/bash`、内核命名空间、seccomp 和相应权限；不可用时命令失败，不会回退到无隔离执行。

macOS 和 Windows 尚不支持受限模式，会拒绝执行。macOS 的系统沙箱能力与 Windows 的 AppContainer、受限令牌和 Job Object 可作为后续方案评估，但目前未实现文件、进程及网络隔离，不能视为已支持。

</details>

## 开发

```sh
cargo test --locked --workspace
cargo run --locked -p cli -- run    # 内置 smoke 测试
cargo run --locked -p cli -- ui     # 桌面应用骨架
```

每次推送到 `main`，GitHub Actions 会分别构建 Linux x64、Windows x64、
macOS Intel 和 macOS Apple Silicon 的默认 CLI。四个平台全部构建成功后，
工作流会将压缩包和 SHA-256 校验文件发布到名为 `Aster v1.0.0`、标签为 `v1.0.0` 的
GitHub Release。压缩包命名为 `Aster-v1.0.0-<目标平台>`；每次成功构建会将标签和文件更新到最新的 `main` 提交。这些构建没有代码签名或公证。

如需在对应平台本地打包，请安装 Python 3 和相应 Rust target，然后运行
`python scripts/package.py --target <Rust target triple> --version <版本标识>`。
压缩包输出到 `dist/`。

工作区包含六个 crate：

| Crate | 职责 |
| --- | --- |
| `domain` | 领域模型和扩展 trait。 |
| `runtime` | Agent 和工具执行、超时、事件与评估。 |
| `backends` | 模型供应商和模拟 Agent。 |
| `storage` | JSONL 运行结果和会话存储。 |
| `ui` | GPUI 桌面应用骨架。 |
| `cli` | 终端界面和命令行入口。 |

交互模式和 `ask` 都使用编码 Agent；`ask` 使用全新的内存会话。内存会话不会隔离对文件系统的操作。评估用例提供 `expected` 时会比较输出；未提供时，执行成功即视为通过。评估重试、批量调度和 SQLite 尚未实现。
