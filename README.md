# Crewforge

**在你的 Mac 上，用三个 AI 角色按“先设计、先测试、再实现”开发软件，项目知识全部留在仓库里。**

Crewforge 是一个 macOS 本地桌面应用。架构师、测试、开发三个角色是 [Claude Code](https://docs.claude.com/en/docs/claude-code) 或 GitHub Copilot 的命令行子进程。你提需求、批准设计和用例，其余按固定流程走；停用 Crewforge 后，只靠仓库里的文档和检查脚本就能接着开发。

> 状态：早期版本（0.1），仅在 macOS 上使用和验证。界面和文档以中文为主。

## 两种做法

![spec 与 vibe 的流程](docs/images/spec-vibe-flow.svg)

- **需求（spec）**：架构师写设计（一个需求一份）→ 开发复核 → 测试写用例 → **你批准** → 架构师拆任务 → 测试写测试并确认失败 → 开发实现（不能改测试）→ 检查通过后合并 → 架构师把设计并进现行设计、更新地图。
- **对话（vibe）**：小改动直接说，一个开发会话做完。检查通过就合并；改了用例或检查配置时先给你看。改到高风险路径、超出小改动范围或两次没过检查时，只能转成需求。

图中蓝色是架构师，橙色是测试，绿色是开发，灰色是系统或你；虚线是对话中途转成需求。

项目可以打开“自动推进”：需求按编号一个接一个往下走，只在需要你时停下并发系统通知。

## 项目里留下什么

![需求与四个产出](docs/images/requirement-outputs.svg)

需求是一次改动，做完就结束；每个需求只有一份设计，能各自上线的事分开提。现行技术设计、技术地图、业务地图、测试用例描述项目现状，随改动更新。业务规则就是测试用例，只写一处。两张地图按固定格式写成文字，图由系统生成。

新项目还会带上一份 [agent-playbook](crates/store/templates/agent-playbook/README.md) 协作规范和检查脚本（`scripts/check`、`scripts/verify`），合并前由系统运行。

## 快速开始

前置条件：macOS、git、python3、Rust（edition 2024，1.85 以上）、较新的 Node.js、已安装并登录的 Claude Code CLI。

```sh
git clone <本仓库地址> crewforge && cd crewforge
npm install
npm run tauri dev          # 开发运行
# 或者构建并安装到 /Applications：
./scripts/install-mac.sh
```

第一次启动后：创建公司 → 在公司下新建项目（一个空文件夹）→ 提一个需求。详细说明见 [使用指南](docs/user-guide.md)。

## 现在做不到的

- 导入已有代码的项目（只能新建）。
- 定时执行。
- 多个任务或需求并行实施。
- 停止正在执行的单个会话（退出应用会终止全部）。

## 文档

| 文档 | 内容 |
|---|---|
| [使用指南](docs/user-guide.md) | 每个页面能做什么、常见情况怎么办 |
| [架构说明](docs/architecture.md) | 给贡献者：代码结构和一次执行的流程 |
| [设计说明](docs/design-spec-vibe.md) | 需求、四个产出、两种做法的设计与理由 |
| [开发记录](docs/target.md) | 按时间顺序的实现记录，每节写明验证了什么、没验证什么 |
| [贡献指南](CONTRIBUTING.md) | 开发环境、测试、提交约定 |

2026-12 之前的版本（员工、会议、记忆、自主推进）已经移除，代码在 git 标签 `legacy-v1`。

## 项目结构

```
crates/engine  执行部件：CLI 进程与协议、审批策略、进程登记、git 工作区
crates/store   文件存储：公司与项目清单、设置、事件；项目文档的读写、模板、地图
crates/studio  角色与会话、需求流程、对话模式、用量汇总
crates/cli     crewforge v2 命令行
src-tauri      Tauri 2 外壳，只做桥接
ui             React + TypeScript 界面
```

## 安全说明

角色是会运行命令、改文件的 AI 进程。详见 [SECURITY.md](SECURITY.md)。

## 许可证

[MIT](LICENSE)。
