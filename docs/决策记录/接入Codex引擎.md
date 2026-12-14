# 接入 Codex 引擎

状态：提议（2026-12-14，AI 起草）

## 背景

用户要求接入 Codex 作为第三个执行引擎。Codex 有两种程序接口：

| 接口 | 能力 | 代价 |
|---|---|---|
| `codex exec --json` | 事件流、续接、系统沙箱；没有审批和提问 | 和现有适配器同一个形状 |
| `codex app-server` | 审批请求、向人提问 | 标着 experimental，要实现一套双向协议 |

## 决定

先用 `codex exec --json`。审批和提问等确实需要时再换 `app-server`。

- 权限靠系统沙箱：可写目录同 Claude；网络走 Codex 的域名名单。
- 内置名单去掉 `github.com`：实测沙箱内 `git push --dry-run` 能用本机凭据通过认证，没有审批能拦。
- `allow_local_binding` 打开：Claude 沙箱本来就允许本机端口；另外代理软件把域名解析到 `198.18.x` 时，不开它名单内的域名也会被 403。
- 不带用户自己的配置（`--ignore-user-config`、关掉 apps 和 plugins），账号仍用 `codex login` 的。
- 会话编号以 Codex 返回的为准；用量是会话累计值，减去事件里记过的部分。

## 影响

- 依赖直接来自 GitHub 仓库的项目，Codex 角色装不上；要在设置里加 `github.com`，同时等于允许它推送。
- 中途失败、没有返回用量的那次，用量并进同一会话的下一次。
