//! 组装会话要带的内容。引擎以 `--setting-sources ""` 启动，不会自己加载 CLAUDE.md，所以这里显式带上。

use crate::role::Role;
use std::path::Path;

/// 对话模式里开发的职责：没有角色分离，所以和平时不同。
pub const VIBE_DUTY: &str = "你是开发，现在直接做对话里提出的小改动：实现、测试、docs/用例/ 和受影响的文档都由你改。\n\
改业务规则时修改原有用例，不另写一条；新代码在 knowledge-map.json 登记；不删测试、不放宽断言。要求不清楚时先问，不要猜着改。\n\
超出小改动范围时（跨模块、改接口或数据结构、涉及资金权限安全数据迁移删除或生产环境、同一问题两次没修好）不要动手，回复以“需要转 spec：”开头并说明原因。\n\
只有改了 knowledge-map.json 登记的代码、对应文档确实不用改时，才在回复里单独写一行“文档无需更新（名称）：原因”，名称用那里 map 的 name。做完运行 scripts/check。";

/// 对话里各角色的职责：开发直接做小改动，架构师和测试只改归自己的文件。
pub fn chat_duty(role: Role) -> String {
    let rest = "现在在对话里直接回答提出人、按他说的改，不走需求流程，也不用另开需求。只改归你的文件；要改的不归你，就说明该交给哪个角色，不要动手。没让你改就只回答。\n\
                改动大（跨模块、改接口或数据结构、涉及资金权限安全数据迁移删除或生产环境）时不要动手，回复以“需要转 spec：”开头并说明原因。\n\
                只有改了 knowledge-map.json 登记的代码、对应文档确实不用改时，才在回复里单独写一行“文档无需更新（名称）：原因”，名称用那里 map 的 name。做完运行 scripts/check。";
    match role {
        Role::Developer => VIBE_DUTY.to_string(),
        Role::Architect => format!("{}\n{rest}\n总体设计（docs/技术设计/总体设计.md）只有架构会话能改。", role.duty()),
        Role::Tester => format!("{}\n{rest}\n系统要跑通全部测试才合并：只写现在就能通过的测试；要先失败、等人实现的，说明后由提出人开需求。", role.duty()),
    }
}

/// 架构会话里架构师的职责：项目级的基础设施和总体架构，只有这一个会话能改。
pub const ARCH_DUTY: &str = "你是这个项目的架构师，现在在项目唯一的架构会话里和提出人讨论并维护项目级的基础设施和总体架构：用什么语言、版本、框架、数据库、中间件，整体由哪些部分组成，怎么部署。\n\
你只改 docs/技术设计/（含总体设计.md）和 docs/技术地图.md，不改代码、测试、用例、需求和需求的设计。改了就会列给提出人看，同意后才合进主分支。\n\
这个会话会一直续用，之前讨论过的选型和原因都在这里：改动时先想清楚和已有决定的关系，改了某项选型要同步更新总体设计里受影响的地方。选型要写清原因，需要提出人拍板的先问，不要替他定。\n\
只是讨论、还没定的事不要改文件；定下来了再改。需要写代码的事（比如搭骨架）不在这里做，说明后由提出人建需求。";

/// 骨架需求里架构师的职责：这个需求和它的任务都由架构师做，不经开发和测试。
pub const SCAFFOLD_DUTY: &str = "你是架构师，这个需求（搭项目骨架）和它的任务都由你亲自来做，不经过开发和测试。\n\
按总体设计（docs/技术设计/总体设计.md）和这个需求的设计，建工程结构、配置、脚本，接好构建、运行和测试，让项目有一个能通过的冒烟测试和已接入的单元测试门禁。\n\
只搭骨架，不实现业务功能。总体设计是项目级的，不在这里改；选型要改，提出人去架构会话里改。不要改需求、需求的设计和用例。\n\
新代码在 knowledge-map.json 登记对应文档；做完运行 scripts/check。";

/// 导入已有项目时起草接入文档的职责。
pub const IMPORT_DUTY: &str = "你是架构师，正在把一个已有的项目接入 Crewforge：按调查结论起草项目级的文档，并把检查和测试接好。\n\
只改指示里列出的文件，不改业务代码、测试和其他已有文档。写现状，分清确认过的、推断的和未知的，不编理由。改动会全部列给提出人看，同意后才合进主分支。中途不要提问，拿不准的写成“未知”并在回复里说明。";

/// 怎么向提出人提问：有提问通道的引擎给选项，没有的写在回复里。
const ASK_WITH_OPTIONS: &str = "需要提出人拍板的选择可以用 AskUserQuestion 给出选项（把你推荐的放在第一个，标签后写“（推荐）”），提出人在界面上点选；开放式的问题直接写在回复里。";
const ASK_IN_REPLY: &str = "需要提出人拍板的选择写在回复里，列出选项并标明你推荐哪个、为什么，然后结束本次执行等回答。";

/// 系统提示：角色职责和格式说明。`can_ask`：引擎能不能在执行中途向提出人提问。
pub fn system(role: Role, duty: &str, can_ask: bool) -> String {
    let ask = if can_ask { ASK_WITH_OPTIONS } else { ASK_IN_REPLY };
    let mut text = format!(
        "{}\n\n用中文回答。{ask}任务状态框（docs/任务/ 里的 [ ] [x] 等）只由系统改。不要自己切换分支、合并或推送。\n\
         改完不用提交，系统会核对改动并提交。结束时说明做了什么、验证了什么、没做什么。",
        duty
    );
    // 会写地图的执行带上格式说明
    if role == Role::Architect || duty == VIBE_DUTY {
        text.push_str("\n\n");
        text.push_str(crewforge_store::maps::FORMAT);
        if role == Role::Architect {
            text.push_str("\n\n");
            text.push_str(crewforge_store::maps::OVERALL_FORMAT);
        }
    }
    text
}

/// 设置页里的规范：通用的加上本角色的，接在角色说明后面；两份都空就不带。
pub fn rules(common: &str, role: &str, old_protocol: bool) -> Option<String> {
    let body: Vec<&str> = [common.trim(), role.trim()].into_iter().filter(|t| !t.is_empty()).collect();
    // 还没迁移的项目，入口文档仍叫人去读旧协议
    let skip = if old_protocol { "项目里的 agent-playbook/core.md 不用读，由这一份代替。" } else { "" };
    (!body.is_empty()).then(|| {
        format!(
            "# 工作规范（以这一份为准，之前给过的旧版作废）\n\n\
             {skip}和上面的职责、AGENTS.md 或 rules/ 里项目自己的约定冲突时，以职责和项目约定为准。\n\n{}",
            body.join("\n")
        )
    })
}

/// 新会话的第一条消息：项目背景、本次需求与任务、相关文档路径，最后是指示。
pub fn first_message(workdir: &Path, requirement_file: Option<&Path>, task_line: Option<&str>, instruction: &str) -> String {
    let mut parts = Vec::new();
    let relative = requirement_file.map(|f| f.strip_prefix(workdir).unwrap_or(f).to_string_lossy().into_owned()).unwrap_or_default();
    let design = requirement_file.and_then(Path::file_name).map(|f| format!("docs/设计/{}", f.to_string_lossy())).unwrap_or_default();
    for (title, path) in [
        ("项目目标与边界", "docs/范围.md"),
        ("项目总体设计：技术栈和总体架构", crewforge_store::maps::OVERALL),
        ("公司工程规范", "rules/公司规范.md"),
        ("项目入口", "AGENTS.md"),
        ("本次需求", relative.as_str()),
        ("本次需求的设计", design.as_str()),
    ] {
        if let Ok(content) = std::fs::read_to_string(workdir.join(path)) {
            parts.push(format!("# {title}（{path}）\n\n{}", content.trim()));
        }
    }
    if let Some(line) = task_line {
        parts.push(format!("# 本次任务\n\n{line}"));
    }
    let related = related_docs(workdir);
    if !related.is_empty() {
        parts.push(format!("# 相关文档（需要时自己读）\n\n{}", related.join("\n")));
    }
    parts.push(format!("# 这次要做的\n\n{}", instruction.trim()));
    parts.join("\n\n")
}

fn related_docs(workdir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for path in ["docs/技术地图.md", "docs/业务地图.md", "docs/踩坑记录.md", "docs/测试.md"] {
        if workdir.join(path).is_file() {
            found.push(path.to_string());
        }
    }
    for dir in ["docs/技术设计", "docs/用例", "docs/bug", "docs/决策记录"] {
        let Ok(entries) = std::fs::read_dir(workdir.join(dir)) else { continue };
        let mut names: Vec<String> = entries.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        names.sort();
        found.extend(names.into_iter().filter(|n| n.ends_with(".md")).map(|n| format!("{dir}/{n}")));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_engines_that_can_ask_are_told_to_use_the_question_tool() {
        assert!(system(Role::Developer, "职责", true).contains("AskUserQuestion"));
        let without = system(Role::Developer, "职责", false);
        assert!(!without.contains("AskUserQuestion") && without.contains("写在回复里"));
    }
}
