# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Crewforge 是 macOS 本地桌面应用：架构师、测试、开发三个角色（Claude Code / GitHub Copilot / OpenAI Codex / Google Antigravity 的 CLI 子进程）按固定流程开发项目，项目知识全部放在项目仓库里。Rust + Tauri 2 + React/TS。界面、日志、提示文案和文档都是中文，新增的用户可见文字也用中文。

设计在 `docs/design-spec-vibe.md`（已采纳）。`docs/target.md` 第 20 章是按时间顺序的实现记录（§20.x 记录设计、验证了什么、**没验证什么**），做完功能后在末尾追加一节。2026-12 之前的版本已移除，代码在 git 标签 `legacy-v1`。

## 命令

```sh
cargo test --workspace                               # 全部测试（假 CLI，不花额度）
cargo test -p crewforge-studio --test vibe           # 单个集成测试文件
cargo check -p crewforge-app                         # 改了 src-tauri 之后
cd ui && npx tsc --noEmit                            # 前端类型检查（没有 lint 和前端测试）
npm run tauri dev                                    # 开发运行（beforeDevCommand 会启动 vite）
./scripts/install-mac.sh                             # 构建 → 退出旧应用 → 装到 /Applications → 重新签名 → 打开
```

- `cargo test` 遇到第一个失败的测试二进制就会停下；汇总用 `cargo test --workspace 2>&1 | grep "^test result"`。
- macOS 的 `sed -i` 必须带后缀参数（`sed -i.bak ...`）。
- 重装必须走脚本（要重新做完整签名）。脚本在退出旧应用前会等 Crewforge 里没有正在执行的会话和检查（`scripts/wait-idle.sh`，最多 1 小时，`CREWFORGE_FORCE=1` 跳过）。

## 架构

结构和一次执行的流程见 `docs/architecture.md`。四个 crate + 外壳 + 前端：`crates/engine`（CLI 进程与协议、审批、进程登记、git 工作区）、`crates/store`（应用数据与项目文档、模板、地图）、`crates/studio`（角色、流程、对话模式、用量）、`crates/cli`、`src-tauri`（`studio.rs` 薄封装）、`ui/src/studio/`（`ModelsView`、`SettingsView`、`UsageView` 在上一级）。加一个功能通常要同时改：studio 的函数、`src-tauri/src/studio.rs` 的命令、`lib.rs` 的 `generate_handler!`、`ui/src/studio/api.ts` 与 `types.ts`。

- 没有数据库。进度状态写在项目的需求文件里，只由系统改；其他视图从 `v2/events.jsonl` 读取时汇总。
- 角色能改哪些文件是事后核对的（`role.rs`、`session.rs` 的 `Mode`）。
- 内置 `agent-playbook` 副本（`crates/store/templates/agent-playbook/`）不在这里改：先改框架仓库（`~/Documents/agent-playbook/framework`，改动要用户同意），再同步并更新 `scaffold.rs` 的版本和清单。
- 机器要检查的文档格式，要同时写进角色提示和项目模板，否则写文档的角色不知道。

## 约定

- 测试用 shell 脚本当假 CLI（输出 stream-json），见 `crates/studio/tests/`；git、python、项目检查用真的（`tempfile`）。靠时间判断的测试要给足余量。
- 默认数据目录 `~/Library/Application Support/Crewforge/v2`，环境变量 `CREWFORGE_HOME` 可改上一级。上一级里的旧版数据新版不读不改。
- 提交信息用中文，结尾加 `Co-Authored-By` 署名行；一个提交一件事。
