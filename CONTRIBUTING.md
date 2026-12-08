# 贡献指南

感谢你愿意参与 Crewforge。下面是开发环境、测试和提交约定。

## 开发环境

- macOS、Rust（edition 2024，1.85 以上）、较新的 Node.js、git。
- 想跑端到端流程需要装好并登录 [Claude Code](https://docs.claude.com/en/docs/claude-code) CLI。

```sh
git clone <仓库地址> crewforge && cd crewforge
npm install
npm run tauri dev        # 开发运行（会启动 vite）
```

## 常用命令

```sh
cargo test --workspace                             # 全部测试（用假 CLI，不花额度）
cargo test -p crewforge-studio --test vibe         # 单个集成测试文件
cargo check -p crewforge-app                       # 改了 src-tauri 之后
cd ui && npx tsc --noEmit                          # 前端类型检查（没有 lint 和前端测试）
cargo deny check                                   # 依赖的许可证、漏洞和来源（需 cargo install cargo-deny）
python3 scripts/gen-third-party.py                 # 依赖有变化后重新生成 THIRD_PARTY_LICENSES.md
./scripts/install-mac.sh                           # 构建并装到 /Applications
```

小提示：

- `cargo test` 遇到第一个失败的测试二进制就会停；汇总用 `cargo test --workspace 2>&1 | grep "^test result"`。
- macOS 的 `sed -i` 必须带后缀参数（`sed -i.bak ...`）。
- 靠时间判断的测试要给足余量，机器忙时会偶发失败。

## 代码约定

- 界面、日志、提示文案和文档用**中文**；新增的用户可见文字也用中文。
- 不引入数据库：项目内容放项目仓库的 Markdown，应用数据用 TOML / JSONL。
- 加一个功能通常要同时改：`crates/studio` 的函数、`src-tauri/src/studio.rs` 的命令、`lib.rs` 的 `generate_handler!`、`ui/src/studio/api.ts` 与 `types.ts`。
- 测试里用 shell 脚本当假 CLI（见 `crates/studio/tests/`），不要依赖真实模型。
- 结构见 [架构说明](docs/architecture.md)。

## 提交与合并请求

- 一个提交只做一件事；提交信息写清「做了什么、为什么」。
- 提交前确认：`cargo test --workspace` 通过，`cd ui && npx tsc --noEmit` 通过，改了 Tauri 端的话 `cargo check -p crewforge-app` 通过。
- 做完功能后，在 `docs/target.md` 末尾追加一节：设计、**验证了什么、没验证什么**。没验证的要如实写。
- 改了界面请在合并请求里附截图或说明（项目目前没有前端测试）。

## 报告问题

请用 Issue 模板，附上：版本、macOS 版本、复现步骤、相关事件（应用数据目录 `v2/events.jsonl` 片段，注意去掉路径、令牌等隐私）。安全问题请看 [SECURITY.md](SECURITY.md)，不要公开提 Issue。
