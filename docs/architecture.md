# 架构说明（给贡献者）

## 模块

![模块与依赖](images/architecture.svg)

| 模块 | 负责 | 不负责 |
|---|---|---|
| `crates/engine` | 启动 Claude / Copilot / Codex / Antigravity CLI 并解析事件流、审批策略、进程登记、git 工作区、沙箱域名、运行项目命令、防睡眠、各工作区自己的产品服务和虚拟 iPhone、项目共享的浏览器（`debug/`，见[产品服务](design-workspace-debug.md)、[浏览器](design-shared-browser.md)、[模拟器](design-simulator-debug.md)） | 业务流程、存储 |
| `crates/store` | 应用数据（TOML / JSONL）、项目模板、需求与任务等文档的读写、地图解析与出图 | 启动模型 |
| `crates/studio` | 三个角色、一次执行、需求流程、实施、对话模式、已有目录的预检、登记和导入（`import.rs`）、地图页数据、用量汇总 | 界面 |
| `src-tauri` | 把 studio 的函数包成命令，后台跑流程并通知界面；应用内终端（`terminal.rs`） | 业务判断 |
| `ui` | 界面。`studio/api.ts` 是 `invoke` 封装，`studio/types.ts` 是后端结构的镜像 | — |
| `crates/cli` | `crewforge v2` 命令行 | — |

图中箭头表示依赖方向。没有数据库：项目内容在项目仓库的 Markdown 里，应用数据是普通文件，只有应用主进程写。

## 一次执行

入口是 `crates/studio/src/session.rs` 的 `run`。

1. 按角色读引擎和模型（`roles.toml`），检查暂停、额度线、并发名额。
2. 准备工作区：一个需求一个分支 `req/<编号>`，一个对话一个分支 `vibe/<n>`；完成后的需求接着说，用的还是它自己的。
3. 组装提示：角色职责和协议章节；新会话再带项目目标、公司规范、`AGENTS.md`、需求和相关文档路径。
4. 启动 CLI，逐个处理事件；审批先过策略，需要人时由宿主弹窗。
5. 核对改动的文件是否在该角色的范围内，越界不提交；否则提交到分支。
6. 记事件（用量、审批、结果）。

需求流程在 `flow.rs`（到任务清单）和 `implement.rs`（实施），对话模式在 `vibe.rs`。测试跑到哪了由 `progress.rs` 边跑边认输出得出，只在内存里，不存输出原文。进度状态写在需求文件里，只由系统改；页面上的其他信息从事件读取时汇总。

## 约定

- 合并一律走 `flow::merge`：冲突时撤销，合并后按地图文字重新生成 SVG。
- 放进项目的检查脚本在 `crates/store/templates/scripts/`（自测在它的 `tests/`），项目里是 `scripts/crewforge/`。给角色的默认规范在 `crates/store/templates/规范/`。
- 测试用 shell 脚本当假 CLI（输出 stream-json），git、python 和项目检查用真的。
