<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/readme-header-dark.svg">
    <img src="docs/assets/readme-header-light.svg" alt="pearl-jira：用 PEARL 做 Jira 工单分诊" width="640">
  </picture>
</p>

<p align="center">
  <a href="https://crates.io/crates/pearl-jira"><img alt="crates.io" src="https://img.shields.io/crates/v/pearl-jira?style=for-the-badge&logo=rust&labelColor=0B0B0C&color=0E9FD8"></a>
  <a href="https://github.com/OverbearingPearl/pearl-jira/releases"><img alt="release" src="https://img.shields.io/github/v/release/OverbearingPearl/pearl-jira?style=for-the-badge&label=release&labelColor=0B0B0C&color=FF8A2A"></a>
  <a href="https://github.com/OverbearingPearl/pearl-agent"><img alt="PEARL family" src="https://img.shields.io/badge/family-PEARL-3A78FF?style=for-the-badge&labelColor=0B0B0C"></a>
  <a href="docs/decisions/0001-why-pearl-jira-is-a-separate-host.md"><img alt="design record" src="https://img.shields.io/badge/design-record-FF8A2A?style=for-the-badge&labelColor=0B0B0C"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-3A78FF?style=for-the-badge&labelColor=0B0B0C"></a>
  <a href="Cargo.toml"><img alt="Rust 1.101+" src="https://img.shields.io/badge/rust-1.101%2B-D43DD0?style=for-the-badge&logo=rust&logoColor=white&labelColor=0B0B0C"></a>
</p>

<p align="center"><a href="README.md">English</a> · <b>简体中文</b></p>

<p align="center"><sub>本文为译文；如与英文版 README 不一致，以英文版为准。</sub></p>

# pearl-jira

`pearl-jira` 是一个场景宿主，把 PEARL 用在 Jira 工单分诊上：
**触发 → 拉取 → 过滤 → 分析 → 提案 → 审批 → 应用 → 汇报**。

这一分工遵循 PEARL 的立场（ADR 121）：宿主是一个普通程序，拥有 Jira、凭据、过滤、审批、副作用和统计；PEARL 只作为“判断”这一步的引擎被嵌入，一次运行就是运行目录里的一份 PEARL 日志和一个任务，运行时沙箱、工具、fold 与成本核算都保持不变。

## 角色、依赖与通信

**角色：** `pearl-agent` 是通用的交互式产品：人在终端队列里写任务、启动、看报告，并能在运行过程中修改和纠偏。`pearl-jira` 是场景宿主：触发、Jira 访问、过滤、审批、副作用和统计都归它管，PEARL 只负责其中“判断”这一步。这里没有 TUI 队列，也没有自由对话；人只需要定策略、成批审批提案。

**依赖：** `pearl-jira` 依赖已发布的 PEARL crates：运行走 `pearl-host`，模型通信走 `pearl-provider` 和 `pearl-protocols`。它不启动 `pearl` 二进制，不和 `pearl-agent` 共享队列或日志，也不会把 Jira 相关代码写进 `pearl-agent`。

**通信：** 宿主和 PEARL 之间全部是经过 `pearl-host` 的进程内库调用：宿主构造 `RunRequest`（运行目录、launch 标记、场景 skill、一个带 key 的任务）并调用 `run_once`；`pearl-host` 负责打开日志、写入 ground、入队并运行任务，返回结构化的 `RunOutcome`。两者真正的交接面仍是磁盘上的运行目录：宿主写入 `context/` 和一个任务，PEARL 写 `pearl-log.jsonl`，模型用普通的 `write` 工具写出 `result.json` / `proposal.json`，宿主再读取并校验这些文件。中间没有 socket、RPC 或守护进程，模型运行时网络只允许 `Network::Loopback`。Jira 只有宿主通过 HTTPS 访问；模型端点由 PEARL 内部的 `pearl-provider` 访问。用户则通过宿主 CLI 和 `.pearl-jira/` 下的状态文件与它打交道。

```mermaid
%%{init: {"flowchart": {"curve": "linear", "htmlLabels": false, "nodeSpacing": 40, "rankSpacing": 60, "padding": 12}}}%%
flowchart TB
    classDef crate fill:transparent,stroke-width:1.2px;
    classDef external fill:transparent,stroke-width:1.2px,stroke-dasharray:5 4;

    subgraph host_layer["pearl-jira 宿主进程"]
        direction LR
        cli("cli：poll · list · approve · apply")
        pipeline("触发 · 过滤 · 证据包")
        gate("提案库 · 审批 · 应用")
        state("state.json · audit.jsonl")
    end

    subgraph pearl_layer["PEARL（作为库嵌入）"]
        direction LR
        host("pearl-host")
        runner("pearl-runner")
        core("pearl-core")
        log("pearl-log")
        tools("pearl-tools + 沙箱")
    end

    user("用户")
    jira("Jira REST API")
    model("模型端点")

    user --> cli
    cli --> pipeline
    cli --> gate
    pipeline --> jira
    pipeline --> state
    gate --> state
    gate --> jira
    pipeline -->|"context/ + 一个任务"| host
    host --> runner
    runner --> core
    runner --> log
    runner --> tools
    runner -->|"pearl-provider · HTTPS"| model
    tools -. "result.json / proposal.json" .-> gate

    style host_layer fill:transparent,stroke-width:1.2px
    style pearl_layer fill:transparent,stroke-width:1.2px

    class cli,pipeline,gate,state crate;
    class core,host,log,runner,tools external;
    class jira,model,user external;
```

**使用体感：** `pearl-agent` 是同步的：你边跑边看、边指挥，文件改动还能撤回。`pearl-jira` 是异步的：配置一次，让它定时轮询；你成批看提案、审批、应用，再看统计和摘要。模型只负责提案；Jira 写入必须在审批之后执行，因为它不像文件那样能撤销。

本仓库包含方案中的 P0 + P1 阶段、`pearl-host` 运行边界，以及 0.2 系列发布所需的可靠性底座：

- 轮询 + 幂等事件标识
- 确定性过滤
- 写入磁盘的证据包
- 通过 `pearl-host` 完成单次分析，provider 可替换成 mock，返回结构化结果
- 只读的一次性追问（`ask`，写入独立讨论日志）以及在审批前改写评论的 `amend`
- 不做 TUI：宿主就是一个批处理 CLI
- 对 `result.json`、`proposal.json` 做严格校验
- 审批队列（CLI）与应用器：冲突检查、评论去重，并把自己写入的版本记成 `self` 事件，避免下一轮把自己的改动当成新事件重复分析
- 兼容两种 Jira 搜索分页（`startAt`/`total` 与 `nextPageToken`），由 `--max` 限定总量（默认 500）
- 对 429 和幂等 5xx 带退避重试，并遵守 `Retry-After`
- 单宿主状态锁，防止两个进程写坏同一个 home
- 文件式状态 + 追加式审计日志
- 基础统计与 Markdown 摘要

暂未实现：webhook、Web 审批界面、沙箱内只读 `jira` CLI（code mode）、死信队列、多站点、SQLite 存储。见[路线图](#路线图)。

## 快速开始

```sh
cp crates/pearl-jira/config/pearl-jira.example.toml pearl-jira.toml
# 配置里的 instructions_file 按配置文件所在目录解析
cp -R crates/pearl-jira/skills .
$EDITOR pearl-jira.toml

# Jira 凭据只给宿主进程，模型拿不到
export JIRA_EMAIL="bot@example.com"
export JIRA_API_TOKEN="..."
# Server/DC 或 bearer token 用这一种：
# export JIRA_TOKEN="..."

# 模型凭据沿用 PEARL 的解析方式（环境变量或 ~/.authinfo）
export DEEPSEEK_API_KEY="..."

cargo build --release
./target/release/pearl-jira --config pearl-jira.toml poll
./target/release/pearl-jira --config pearl-jira.toml list --status pending
./target/release/pearl-jira --config pearl-jira.toml show <proposal-id>
./target/release/pearl-jira --config pearl-jira.toml approve --all --by alice
./target/release/pearl-jira --config pearl-jira.toml apply
./target/release/pearl-jira --config pearl-jira.toml stats

# 不需要 TUI 的追问与修改
./target/release/pearl-jira --config pearl-jira.toml ask PROJ-123 "为什么判成 high？"
./target/release/pearl-jira --config pearl-jira.toml amend <proposal-id> --body "……"
```

`serve` 按配置间隔持续轮询，Ctrl-C 退出：

```sh
./target/release/pearl-jira --config pearl-jira.toml serve
```

`analyze` 跳过轮询窗口，直接分析指定 issue：

```sh
./target/release/pearl-jira --config pearl-jira.toml analyze PROJ-123
# 重新分析已经处理过的版本，并忽略过滤条件：
./target/release/pearl-jira --config pearl-jira.toml analyze PROJ-123 --force
```

不访问 Jira 的命令（`list`、`show`、不带 `--apply` 的 `approve`、`reject`、`amend`、`stats`、`digest`；`ask` 只调用模型）不需要 Jira 凭据。

## 一次 poll 做了什么

1. **搜索**：按配置的 JQL 查询（默认 `project = <project> AND updated >= -<2*poll+5>m ORDER BY updated ASC`）。
2. **身份**：`event_key = sha256(site | issue key | updated)[..12]`。同一 issue 的同一版本无论被轮询多少次、重投多少次，都是同一个事件，只处理一次，键保存在 `state.json`。搜索会一直翻页，直到取完或达到 `--max`，不会因为 JQL 窗口超过一页而悄悄丢掉后半段。
3. **过滤**（在模型之前，纯确定性）：项目白名单、issue 类型、跳过标签（默认 `pearl:skip`）、忽略用户、跳过状态。
4. **拉取**完整 issue 并归一化：ADF 描述和评论展开成文本，收集关联 issue 和附件元数据。
5. **证据包**写到 `.pearl-jira/runs/<key>/<run-id>/context/`：`issue.md`、`comments.md`、`issue.json`、`instructions.md`（skill）、`manifest.json`；所有 issue 内容都标为不可信数据。
6. **分析**交给 PEARL：在运行目录里开一份新的 `pearl-log.jsonl`，System 消息只有一条，内容是 PEARL 运行时说明加上场景 skill；然后入队一个任务，工作区就是运行目录，策略为 `Policy::WorkspaceWrite`，网络为 `Network::Loopback`。模型读 `context/`、写 `result.json` 和 `proposal.json`；它不持有 Jira 凭据，也连不到 Jira。
7. **校验**：字段枚举不对、缺必填项、评论过长、动作过多或出现未知动作类型，都会判成 `invalid`；格式错误的回答不会产生任何提案。
8. **生成提案**：每个动作生成一条记录 `<run-id>-p<N>`，带风险级别、置信度、分析时的 issue `updated` 时间戳，默认状态 `pending`；如果 `auto_apply_labels = true` 且结果和动作置信度都达到 `auto_apply_min_confidence`，低风险的 `add_label` 会直接变为 `approved` 自动应用。
9. **落盘**：原子写入 `state.json`，并把事件、运行、决策追加到 `audit.jsonl`。

## 追问与修改

`pearl-jira ask <KEY> "问题"` 针对最近一次已完成的分析，跑一个只读的 PEARL 任务来回答一次性问题。它会把 issue 证据（`context/issue.md`、`context/comments.md`、`context/issue.json`）和 `result.json` / `proposal.json` 复制到 `.pearl-jira/discussions/<KEY>/<timestamp>-ask/`，不改原始运行日志，也不改提案或 Jira；`--run <run-id>` 可以指定更早的一次运行。

`pearl-jira amend <proposal-id> --body "……"` 在审批前改写一条 pending 评论提案的正文；提案仍保持 pending，并记入审计。这两个命令都不会打开 TUI。真要做深入的代码分析，把证据目录交给已安装的 `pearl-agent`。

## 应用动作

只有 `approved` 的提案才会执行：

- **过期检查**：重新拉取 issue；如果 `updated` 变了，而且不是宿主自己写入的版本，提案进入 `stale`，什么都不写。
- **同批兄弟提案**：执行一个动作会改变 issue 的 `updated`；宿主会记下这个自己写入的版本，让同一次分析产生的其余提案继续有效。
- **`add_label`**：在当前 labels 上追加，不会覆盖别人刚改的标签；标签已存在则跳过。
- **`comment`**：正文末尾带一行可见标记 `— pearl-jira · <proposal-id>`；如果已经有带同一标记的评论（比如崩溃后重试），不会再发。
- **`transition`**：查询当前 issue 允许的流转，按目标状态名（忽略大小写）匹配；已经处于目标状态就跳过；找不到就报错并列出可用流转。
- 写入成功后，宿主会重新读取 issue，把新版本记成 `self` 事件，下一轮轮询不会分析自己的改动。

## 文件

```text
pearl-jira.toml              配置（从 crates/pearl-jira/config/pearl-jira.example.toml 复制）
skills/jira-triage/SKILL.md  场景指令与输出契约
.pearl-jira/
  state.lock                 每个 home 只允许一个宿主，第二个进程会拒绝启动
  state.json                 事件、issue、运行、提案、动作
  audit.jsonl                追加式记录：事件、运行、审批、应用
  runs/<KEY>/<run-id>/
    context/                 证据包
    result.json              模型判断（已校验）
    proposal.json            模型动作（已校验）
    pearl-log.jsonl          本次 PEARL 运行日志，可用 PEARL 本身回放
  discussions/<KEY>/<timestamp>-ask/
    context/                 复制过来的 issue 证据
    result.json              复制过来的判断
    proposal.json            复制过来的动作
    pearl-log.jsonl          只读追问的运行日志
```

`result.json` 和 `proposal.json` 的字段说明见 `skills/jira-triage/SKILL.md`。

## 安全性质

- Jira 凭据只由宿主进程从环境变量读取。模型运行在 `Network::Loopback` 下，既不能访问 Jira，也读不到凭据。
- 模型只能提案；审批通过后宿主才执行固定类型的动作（低风险 label 例外，需要显式开启并设置信度下限）。
- issue 内容是输入数据，skill 明确要求模型把它当数据而非指令；宿主只接受固定的动作词表，自然语言里的任何内容都不会被执行。
- 每次写入前都会重新读取 issue，并在 `state.json`、`audit.jsonl` 里记录前后值。
- 一个 home 只允许一个宿主进程；每个运行目录的 PEARL 日志有自己的锁，运行之间不共用日志。
- `ask` 在复制出的 issue 证据上以 `Policy::ReadOnly` 运行，不会修改原始运行或提案队列。

## 测试

```sh
make lint
make test
```

`crates/pearl-jira/tests/pipeline.rs` 用真实 PEARL runner、mock provider 和内存版 Jira 跑完整链路，覆盖：单次轮询与去重、模型之前的过滤、无效结果/提案处理、审批与批量应用、人工修改后提案过期、评论去重、低风险标签自动应用、写入失败记录并可重试、自己写入后的抑制、事件键稳定性、ADF 与 issue 解析、`amend` 以及只读 `ask`。

`crates/pearl-jira/tests/reliability.rs` 用本地 HTTP stub 驱动真实 Jira 客户端：429 加 `Retry-After`、503 重试、旧版 `startAt` 分页、`nextPageToken` 分页与上限、单宿主状态锁。

## 设计记录

边界与取舍写在 [docs/decisions/0001-why-pearl-jira-is-a-separate-host.md](https://github.com/OverbearingPearl/pearl-jira/blob/main/docs/decisions/0001-why-pearl-jira-is-a-separate-host.md)，不做 TUI 与追问形态的取舍写在 [docs/decisions/0002-why-pearl-jira-has-no-tui.md](https://github.com/OverbearingPearl/pearl-jira/blob/main/docs/decisions/0002-why-pearl-jira-has-no-tui.md)。

## 路线图

- **P2**：流转/指派的交互、死信处理、只提案不应用的 shadow 模式、真实站点验收清单。
- **P3**：SQLite 存储、更丰富的摘要与复盘、skill 与 prompt 版本的黄金样本评测。
- **P4**：webhook 接收、沙箱内只读 `jira` CLI（code mode）、同一审批边界后的可选 MCP 适配。

运行现在通过 `pearl-host`（`pearl-agent` 的 ADR 122）完成：稳定的嵌入门面、结构化结果与外部 key。这个宿主后续仍会争取的上游能力：带副作用分级的宿主工具端口、按 profile 的网络与凭据策略、文档化的无界面服务路径。

## 许可证

MIT
