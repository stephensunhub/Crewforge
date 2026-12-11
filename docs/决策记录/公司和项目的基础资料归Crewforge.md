# 公司和项目的基础资料归 Crewforge

状态：已采纳（2026-12-11，用户确认：“公司管理和项目管理的基础资料是属于 crewforge，具体项目的文档是在项目目录内”）

## 症状

公司和项目只能新建：公司名称、简介，项目名称、简介都改不了，也不能删除；项目的“边界”没有地方填，新建出来的 docs/范围.md 里“做 / 不做”一直是“待补充”。

## 根因层级

设计层：基础资料该放在哪、谁维护没有说清。AI 起草的第一版方案把“边界”放到项目里的 docs/范围.md、交给架构会话改，把 Crewforge 的管理数据和项目文档混在了一起。

## 决定

1. 公司（名称、简介）和项目（名称、简介、边界、所属公司、仓库路径）是 Crewforge 的基础资料，存在 Crewforge 数据目录（companies.toml、projects.toml）里，增删改查都在 Crewforge 里做，不碰项目仓库。
2. 项目自己的文档（docs/范围.md、总体设计、需求、用例等）在项目目录里，由角色按流程维护；Crewforge 只读取和驱动。
3. 新建项目时用填的简介和边界生成项目第一版 docs/范围.md（模板 `{{目标}}`、`{{边界}}`）；之后两边各自维护，改基础资料不写项目文件。
4. 删公司：名下还有项目时拒绝（先删掉或移走项目），公司规范一起删。删项目：只是从 Crewforge 移除，清掉 Crewforge 建的工作区（从仓库注销、没提交的改动丢弃、分支保留），仓库文件、分支、提交都不动；有东西在执行或终端接管时拒绝；事件和执行记录保留。

## 放弃的做法

- 边界写进 docs/范围.md、由架构会话维护：那是项目文档，不是 Crewforge 管理用的资料（用户纠正）。
- 删项目时连仓库一起删：不可恢复，而且仓库是用户的。

## 影响

- `store`：`Project.scope`；`update_company`、`delete_company`、`create_project_with_scope`、`update_project`、`delete_project`；模板 `范围.md` 的 `{{边界}}`。`studio`：`manage::delete_project`（清工作区）。Tauri：`studio_update_company`、`studio_delete_company`、`studio_update_project`、`studio_delete_project`，`studio_create_project` 多了 `scope`。界面：左下角“公司”打开的“公司和项目”弹窗（`Companies.tsx`），增删改查和切换都在这里；新建项目填边界。
