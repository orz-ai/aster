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
| **[01] 面向工作区**<br>流式回复、Markdown、文件工具与命令执行。 | **[02] 操作可控**<br>工具确认、可配置文件权限，以及本地命令执行。 |
| **[03] 延续上下文**<br>持久化会话、上下文用量估算与对话压缩。 | **[04] 连接你的模型**<br>OpenAI 兼容供应商、模型发现和 Linux、macOS 和 Windows 上的 ChatGPT 登录。 |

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

使用 `/providers` 添加兼容 OpenAI Chat Completions 的供应商，再打开 `/models`，先选择服务商，再搜索和选择该服务商的模型。添加供应商时模型 ID 可留空，保存后会尝试自动获取；也可以手动填写。在模型选择界面，选择自定义服务商后按 `Ctrl+N` 添加模型 ID；`Ctrl+R` 刷新当前服务商，`Shift+D` 将模型设为新会话的默认模型。选中已有供应商后按 Enter 编辑。在 Linux、macOS 和 Windows 上，也可以在 `/providers` 中选择 **登录 ChatGPT**，通过默认浏览器完成授权。

Linux 桌面使用 `xdg-open` 或 `gio open`。通过 SSH 或无桌面 Linux 登录时，在本机按提示执行端口转发命令，替换用户名和主机名，保持隧道开启，并在三分钟内用本机浏览器打开临时链接。请勿分享该链接。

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

交互模式下，写入、编辑和命令执行默认需要确认。Aster 不提供内置命令沙箱：获准的 shell 命令在本机以当前用户权限运行，可读写用户有权限访问的目录并使用网络，`--read-dir` / `--write-dir` 不限制 shell。

<details>
<summary><strong>审批策略与文件访问范围</strong></summary>

Agent 工具以当前用户的权限运行。默认情况下，交互界面会在执行 `write`、`edit` 或 `bash` 前询问：仅允许本次、在当前会话允许完全相同的工具和参数、拒绝，或按 `4` 完全信任本会话。完全信任后，所有命令和文件修改都免审批，工具开关和文件工具目录限制仍然生效。切换或新建会话会清除会话授权；读取文件无需审批。确认窗口显示工作目录和参数，可使用 PageUp/PageDown 查看长内容，Esc 停止本轮回复。

使用 `--approval deny` 拒绝这些操作，或使用 `--approval allow` 免询问执行。在非交互模式下，默认 `ask` 策略会拒绝需要确认的操作；仅在确实需要无人值守执行时使用 `--approval allow`。审批不是沙箱：获准的命令仍以当前用户权限运行。使用 `--tools read,bash` 限制允许的工具，或使用 `--no-tools` 禁用工具。在提示词中使用 `@path` 可引入 UTF-8 文件。

按 Esc 可停止当前回复。Unix 上会终止命令进程组，Windows 上使用 `taskkill /T` 清理进程树；清理失败时工具结果会显示警告和命令 PID。脱离进程组或进程树的后台任务不一定能被发现或停止，需要另行检查。

### 文件工具目录权限

内置的 `read`、`write` 和 `edit` 默认只能访问启动 Aster 时所在的目录。可以分别使用可重复指定的 `--read-dir` 和 `--write-dir` 配置读、写目录。指定某类目录后，该列表会替代对应的默认目录；如果仍需访问启动目录，请显式加入 `.`：

```sh
cargo run --locked -p cli -- --read-dir . --read-dir /shared/docs --write-dir ./src
```

**分层项目指令**。用户级指令位于 `$ASTER_HOME/AGENTS.md`（默认 `~/.aster/AGENTS.md`），只在已有读取权限内加载，不会自动授权主目录或凭据目录。项目指令从可读范围内最近的 Git 根目录开始，逐层加载到工作目录。找不到 Git 根目录时从可读根目录开始。本轮通过文件工具、搜索目录或显式路径进入子目录时，会按需加载该目录的 `AGENTS.md`。冲突时就近优先，只作用于对应目录树。若修改前发现新指令，先暂停该操作，让模型读取指令后重新发起。不存在、被忽略或越权的指令文件会跳过。在 `/status` 查看生效来源。

**在聊天中选择上下文**。在词首输入 `@` 或使用 `/context` 搜索。Enter 添加文件或目录，Tab 查看已选文件，Enter 移除选中文件，Esc 返回输入框。输入框会显示已选数量。发送前会重新检查文件；若内容发生变化或文件不可读取，需要重新选择。目录最多包含 20 个可读取的 UTF-8 文件，每个文件不超过 100 KB，一次总共不超过 200 KB。搜索每次最多显示 200 条结果。所有路径遵循读取目录权限和忽略规则。

**原生搜索**。用 `glob` 查找文件，例如 `{"pattern":"**/*.rs"}`。用 `grep` 搜索正则表达式，例如 `{"pattern":"fn main","glob":"**/*.rs"}`。两者可指定目录 `path`（默认 `.`），每页 `limit` 默认 50 条，最多 200 条。将返回的 `next_offset` 作为下一次 `offset`，直到返回 null。命中行从 1 开始编号，摘要最长 400 字符。内容搜索跳过二进制、不可读、非 UTF-8 或超过 2 MiB 的文件并统计跳过数。

**上下文忽略规则**。从最外层可读根目录开始，先应用默认规则，再逐层加载 `.gitignore` 和 `.asterignore`，后匹配的规则优先。支持 Git 风格的 `!` 重新包含，例如 `!.env.example`。被忽略的父目录也需要先重新包含。默认排除 `.env`、`.env.*`、`.git/`、`.aster/`、`node_modules/`、`target/`、`dist/`、`build/`、`.venv/` 和 `__pycache__/`。显式引用也会提示忽略原因。规则不能扩大目录权限，读取拒绝符号链接。

授权目录必须已存在，启动时会解析为实际路径；使用绝对路径访问时请使用实际路径。`edit` 同时需要读取和写入权限。文件工具会拒绝包含 `..` 的路径，符号链接不能跳出所选授权目录；在 Unix 上还会拒绝具有多个硬链接的文件。系统本身的文件权限仍然生效。

这些限制适用于文件工具、项目指令和命令行显式引用的 `@path`，不限制会话存储或获准执行的 shell 命令。它们不是操作系统沙箱，不能防御所有并发文件系统变更或各平台的硬链接行为。

</details>

## 终端命令

终端界面中，Enter 发送消息，Shift+Enter 换行；如果终端无法区分 Shift+Enter，可以使用 Ctrl+J 换行。回复过程中按 Esc 可停止当前回复并继续对话；工具已产生的更改不会撤销，子进程或后台进程也可能继续运行。使用鼠标滚轮或 PageUp/PageDown 滚动，Ctrl+C 退出。输入 `/` 查看命令，Tab 补全匹配的命令。

底部状态栏会根据终端宽度精简显示；token 数以缩写形式显示估算值。输入 `/status` 查看完整数字和模型名称。

| 命令 | 用途 |
| --- | --- |
| `/providers` | 管理服务商。Enter 编辑或重新授权，Ctrl+R 刷新模型，Delete 后按 Y 确认删除。 |
| `/models` | 先选服务商，再选模型。Esc 返回上一级，Ctrl+N 添加自定义模型，Ctrl+R 刷新当前服务商的模型，Shift+D 设置默认模型。 |
| `/settings` | 查看当前模型和默认模型。 |
| `/status` | 查看完整模型名称和上下文用量详情。 |
| `/sessions` 或 `/resume` | 搜索并切换会话。 |
| `/session`、`/new`、`/help`、`/exit` | 查看当前会话、新建会话、显示帮助或退出。 |

<details>
<summary><strong>模型发现与会话存储</strong></summary>

模型刷新支持 ChatGPT 授权和提供 OpenAI 兼容 `GET /models` 接口的供应商。刷新结果会合并到已有列表，不删除手动添加或先前缓存的模型，也不会改变当前模型或默认模型；自定义供应商可以通过 `/providers` 编辑旧模型；ChatGPT 账号的已缓存模型不会由刷新操作删除。部分服务商没有兼容的模型列表接口，或返回的列表包含不能用于聊天的模型；获取失败时可以手动填写模型 ID。仅使用环境变量、尚未保存为服务商时，请先通过 `/providers` 添加，再使用模型选择器。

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

底部显示当前上下文估算值，`/status` 可查看最近一次有记录的供应商输入和输出 token。Aster 将用量随回复保存，以最近一次输入和输出之和为基准，仅估算后续新增消息。恢复会话时会校验模型、请求历史、系统提示和工具定义。旧日志缺少用量或校验不符时，按当前有效上下文（含压缩摘要）重新估算。估算值不能用于计费。流式 Chat Completions 默认请求用量，接口明确拒绝该参数时自动移除后重试。设置 `ASTER_REQUEST_USAGE=0` 可关闭用量请求。

**用量与费用** · `/status` 分别显示最近请求、本轮和跨模型的会话累计。每次完成的模型请求只统计一次，包括工具调用循环和摘要请求。缓存命中已包含在输入中。某项数据缺失时，该项累计显示未知。旧日志可能缺少摘要用量。取消或失败的请求仍可能出现在供应商账单中。

优先采用供应商返回的 `usage.cost_usd` 或标注 USD 币种的 `usage.cost`。否则，Chat Completions 按接口地址和模型名精确匹配，优先使用 `ASTER_PRICES`，其次使用来自 [models.dev](https://models.dev/) 的[固定费率快照](crates/backends/src/prices.json)。价格可能变化。订阅账号和未配置的代理不会套用官方单价。估算费用只使用供应商返回的用量，随请求保存。

以下示例按每百万 token 的美元价格配置，接口地址末尾不加斜杠。缓存与普通输入同价时可省略 `cache_read`。若两者价格不同，缺少缓存命中量时费用显示未知。

```sh
export ASTER_PRICES='{"https://example.com/v1":{"my-model":{"input":2,"output":8,"cache_read":0.5}}}'
```

Aster 优先使用供应商模型元数据中的上下文窗口；`--context-window 128000` 可以显式覆盖。每轮对话会保存该供应商和模型的已知窗口。两者都缺失时先恢复会话保存的窗口，仍未知时使用 128,000 token 作为**保守压缩阈值**，可在 `/status` 查看。底栏显示用量、窗口和占比。`/status` 弹窗显示窗口来源和缓存命中率（缓存命中 token 数除以输入 token 总数）。用滚轮或方向键滚动，按 Esc 或 Enter 关闭。达到所选窗口或保守阈值的 90% 时尝试压缩。若模型真实窗口更小，供应商仍可能在此前拒绝请求。

供应商在流式输出前返回可识别的结构化上下文超限错误时，Aster 会尝试概括较早的完整对话并重试一次。如果没有可压缩的旧对话、摘要失败，或供应商使用了无法识别的错误格式，请求会报错，完整会话仍会保留。压缩保留首条用户消息和当前轮次，空间允许时保留上一轮。过长的历史和旧摘要会分段处理，可能产生多次模型请求。如果模型生成的摘要仍过长，会保留首尾并标记省略，可能损失部分细节。原始历史保留在会话日志中。供应商和模型具备稳定标识时，派生摘要保存在同一日志中；恢复时仅在模型身份和原始历史校验一致后复用，否则按需重新压缩。Unix 上新建会话日志及写入摘要的旧日志会限制为仅所有者可访问。当前单轮内容过大时无法直接压缩掉，可能需要缩短输入。ChatGPT 模型列表返回的窗口会按模型保存；其他供应商可根据其文档使用参数覆盖。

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

### 任务计划

Agent 可以使用 `update_plan` 创建和更新计划。步骤状态包括待处理、进行中、已完成、受阻和已取消。受阻时填写原因，同时最多有一个步骤进行中。输入 `/plan` 查看计划。计划随会话保存，上下文压缩后仍会提供给模型。回复中断或失败时，进行中的步骤标记为受阻，恢复前需检查实际执行情况。

### 粘贴内容

支持粘贴普通文本、多行文本和图片路径；超过 1000 字符的文本会折叠成占位项，发送时恢复原文，单次文本粘贴不超过 4 MB。可在输入框使用 Ctrl+V、Alt+V 或鼠标右键从系统剪贴板粘贴，也可粘贴 PNG、JPEG、GIF、WebP 文件路径。非图片文件以路径文本粘贴，不自动读取文件内容。选中占位项附近按 Backspace 或 Delete 可移除。每张图片不超过 10 MB、1600 万像素，每条消息最多 4 张且合计不超过 20 MB；图片会随会话保存并发送给所选模型，需要模型支持图像输入。终端如果拦截 Ctrl+V，可尝试 Alt+V。

### 复制回复

在对话区直接拖动鼠标选择内容，松开后按 Ctrl+C 或 Enter 复制，Esc 取消；拖动时可用滚轮跨屏扩展选区。输入 `/copy` 可以打开上一条助手回复的 Markdown 原文。用 ↑↓ 按原文行移动，按住 Shift 配合 ↑↓ 或 PageUp/PageDown 扩展选区，可跨屏选择。Ctrl+A 全选，Enter 复制，Esc 关闭。鼠标滚轮可移动，终端支持时 Shift+滚轮可扩展选区。Linux 需要 `wl-copy`、`xclip` 或 `xsel`，macOS 使用 `pbcopy`，Windows 使用 PowerShell。剪贴板不可用时会显示失败原因。终端自带的鼠标选取快捷键仍可使用。

### 工具输出

在执行记录中展开工具调用，可以查看输出和耗时。前台命令在当前界面最多保留 1 MiB，超过时明确标记截断。发送给模型的内容限制为 100 KB，展开后的输出随会话保存，重新打开会话后仍可查看。工具输出可能包含敏感数据，不会自动脱敏。

### 后台任务

Agent 可通过 `bash` 的 `background: true` 启动受管理进程，与普通命令使用同样的审批。`timeout_seconds` 默认 3600 秒，最多 86400 秒。Agent 可以用 `task_list`、`task_output`、`task_input`、`task_stop` 管理任务，其中写入输入需要审批。需要终端界面的程序可同时设置 `background: true` 和 `tty: true`，使用虚拟终端。

交互界面输入 `/tasks start nano notes.txt` 启动终端任务，再输入 `/tasks attach 1` 进入。支持键盘输入、颜色和窗口尺寸变化，Ctrl+] 返回 Aster 且不会停止任务。鼠标输入和部分高级终端协议暂不转发。直接启动仍受 `--approval deny` 及 `bash` 工具开关约束。输入 `/tasks` 查看列表，`/tasks output ID` 查看最近 128 KiB 输出，`/tasks input ID 内容` 写入一行输入，`/tasks close ID` 关闭输入，`/tasks stop ID` 停止任务。等待一行输入的程序需要换行，Agent 可在输入中提供 `\n`。超时、切换或新建会话、正常退出时会清理任务，清理失败会显示。脱离进程组或进程树的子进程可能仍然运行，需要自行检查。

### 文件审阅

`apply_patch` 示例为 `{"files":[{"path":"src/a.rs","patch":"@@ -1 +1 @@\n-old\n+new\n"}]}`。每个已有 UTF-8 文件提供一份统一差异补丁，一次最多 32 个文件。按原始行号精确校验，插入时需包含原文上下文。整批合并预览和审批，写入前复查全部文件。写入失败时逆序回滚，未能恢复的文件会明确列出。进程崩溃时不保证原子性，可用 `/undo` 撤销已完成的轮次。

单文件操作默认逐次审批。用 PgUp / PgDn 查看完整差异，按 1 允许本次，3 拒绝。选项 2 仅复用参数和原内容均相同的授权。完全信任和允许策略会跳过弹窗。覆盖已有文件需要读写权限，审批期间内容变化会中止操作。删除工具需显式启用，例如 `--tools read,write,edit,delete,bash`。

### 撤销

`/undo` 撤销最近一轮成功的文件工具修改，包括中断前完成的操作。先检查整轮内容，有外部修改时停止。多文件回退并非原子操作，执行中若失败会报告进度。检查点仅存于内存，切换会话或退出后清除。不会撤销 Shell 副作用或移除新建的父目录。

### 操作记录

`/activity` 查看本轮工具操作，`/activity all` 查看全部轮次。通过 `/sessions` 恢复历史会话后同样可用。汇总按调用和结果配对，标明失败、中断、拒绝、未知结果与已完成的撤销。仅展示已知命令名及部分子命令，隐藏参数、文件内容、原始输出及匹配敏感规则的路径。原始会话日志和聊天内容可能含敏感数据，请勿直接分享。

### 终端排版

回复支持分级标题、强调、删除线、链接、嵌套引用、任务列表、定义列表、脚注和表格。GitHub 提示块按类型配色，`diff` 和 `patch` 代码块区分增删行。窗口变窄时，列表续行保留缩进，表格空间不足时改为逐项显示。

图片显示说明和地址，不自动下载。数学公式保留 LaTeX 源文，HTML 以文本显示，行内 `<br>` 会换行。

### 查看执行过程

执行时自动展示进度说明、命令和最新四行输出。本轮结束后自动折叠，手动展开的详情会保留。左键单击摘要或命令行可展开，再次单击可收起。按 `Ctrl+O` 展开最近一轮，或在空输入框按 ↑ 选择记录。用 ↑ / ↓ 选择轮次或操作，Enter 展开或收起，PgUp / PgDn 滚动。再次按 `Ctrl+O` 回到底部。执行中 Esc 仍会停止任务。实时预览和展开详情会显示原始命令和工具返回的内容，分享前请检查敏感信息。
