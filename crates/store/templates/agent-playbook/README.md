# AI Agent 工程协作框架

给人看的说明。一句话：**不指望模型可控，而是让环境可控。** AI 做错时，要么做不到，要么被检查拦住，要么在人审时看得见。

> 状态：初版，尚未在项目上完整跑过一轮。数字（行数、次数、周期）是起始值，按实际数据调整。

## 文件

| 文件 | 谁读 | 什么时候读 |
|---|---|---|
| `SKILL.md` | Claude Code | 输入 `/agent-init` 时 |
| `CHANGELOG.md` | 人和 agent | 升级或体检时 |
| `core.md` | agent | 每个会话常驻（相当于 system prompt） |
| `playbooks/onboard.md` | agent 和人 | 项目第一次接入时 |
| `playbooks/standards.md` | agent 和人 | 接入、体检时；新建文档或测试时读对应章节 |
| `playbooks/spec.md` | agent 和人 | 可选结构（试用）：接入时选了它才读 |
| `playbooks/alignment.md` | agent 和人 | 配置对齐检查、写豁免、做对齐审查时 |
| `playbooks/maintain.md` | agent | 要写入或修改知识、规则、脚本时；定期巡检时 |
| `playbooks/evolve.md` | 人和 agent | 复盘框架、换模型、换工具时 |
| `templates.md` | agent | 需要新建某类文件时，只读对应一节 |
| `scripts/check_knowledge.py` | 机器 | 知识检查和文档对齐：本地、提交时、CI |
| `scripts/guard.py` | 机器 | 规则守卫：本地、提交时、CI |
| `scripts/check_gates.py` | 机器 | 核对五类门禁的接入和执行 |
| `scripts/check_links.py` | 机器 | spec 结构的用例编号和链接检查 |
| `scripts/check_unit_gate.py` | 机器 | 空仓库起步时：有代码而单测未接入就失败 |

## 怎么用

**Claude Code**：把本目录软链接为用户级 skill（每台机器做一次）：

```bash
ln -s ~/Documents/agent-playbook ~/.claude/skills/agent-init
```

之后在任意项目里输入 `/agent-init`。新项目、首次接管、已接入项目的体检用同一个命令。移动本目录后要重建链接。

**其他工具**：把 `core.md`、`templates.md`、`README.md`、`CHANGELOG.md`、`playbooks/`、`scripts/` 复制到项目的 `agent-playbook/`，让 agent 按 `agent-playbook/playbooks/onboard.md` 接入。

接入完成后，`core.md` 的内容通过项目入口文件常驻加载，其余按需读取。日常开发直接开会话，不需要再运行初始化。

项目事实写进项目自己的文件，**不写进本目录**。本目录保持通用，才能跨项目升级。

## 五条原理

1. **约束有强弱，尽量往强处放。**

   | 级别 | 手段 | AI 能否违反 |
   |---|---|---|
   | 1 提示 | 入口文件、rules | 能，且可能没读到 |
   | 2 流程 | skill、清单、任务卡 | 能，但遗漏看得见 |
   | 3 机检 | 类型、测试、lint、hook、CI | 做了会被发现（前提是 AI 改不了检查本身） |
   | 4 权限 | 沙箱、deny 规则、分支保护、无生产凭据 | 配置正确时做不到 |

2. **知识是负债。** 每多一条，就多一份过期、冲突和占用上下文的风险。
3. **证据代替声明。** “已完成”不算数，命令输出、测试结果、截图才算。
4. **仪式随风险变化。** 改错别字不需要方案，改资金逻辑需要。
5. **约束的修改权在人。** agent 可以提议修改规则和检查，不能自己批准。

## 框架管不了什么

- **需求本身错了。** 目标和完成条件必须由人确认。
- **业务逻辑是否正确。** 机检只能覆盖写成检查的部分。
- **人不审。** 如果审批变成无脑点同意，第 5 条就失效。控制改动大小，是为了让人审得动。
