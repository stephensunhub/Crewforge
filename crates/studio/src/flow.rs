//! spec 流程（设计第 5.1 节的 1～4 步）：架构师写设计 → 测试写用例和测试 → 人认可后架构师拆任务 → 三方核对。
//!
//! 一个需求只有一个设计（`docs/设计/` 下与需求同名）；`docs/技术设计/` 是按主题维护的现行设计，做完需求才并进去。
//! 架构师认为需求里有几件能各自上线的事时不写设计，列出建议的需求等人确认。
//!
//! 进度写在需求文件的“状态”里，只由系统改。各步在需求分支上进行；批准时设计和用例合进主分支，
//! 拆完任务后任务清单也合进主分支。每一步做完都停下，等人点继续（点继续就等于认可上一步）。

use crewforge_engine::workspace::git_as_system;
use crate::decisions::{self, Answer, Decisions};
use crate::role::Role;
use crate::session::{self, Approver, Mode, Outcome, Request, git, prepare_worktree};
use anyhow::{Context, Result, bail};
use crewforge_engine::provider::claude::AgentEvent;
use crewforge_engine::workspace::{Bulk, WorkspaceManager, read_git};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{NewRequirement, Repo, Requirement, Task, TaskState, Verify};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const DESIGN: &str = "设计";
/// 旧流程里“开发复核”的状态；现在没有这一步，读到时有用例当作“拆任务”，没有当作“用例”
pub(crate) const LEGACY_REVIEW: &str = "复核";
pub const CASES: &str = "用例";
/// 旧流程里“等人批准”的状态；现在没有这一步，读到时当作“拆任务”
pub(crate) const LEGACY_APPROVAL: &str = "待批准";
pub const SPLIT: &str = "拆任务";
/// 任务拆好了，下一步架构师、测试、开发一起核对（只看不改）
pub const CHECK: &str = "核对";
/// 核对有人提出问题，等人决定交给谁改，或不改继续
pub const CHECK_ISSUES: &str = "核对有问题";
/// 核对时角色回复的第一行：没有问题
pub const CHECK_PASS: &str = "核对通过";
pub const READY: &str = "待实施";
pub const BUILDING: &str = "实施中";
/// 所有任务做完，下一步跑完整的测试
pub const TEST: &str = "测试";
pub const MERGE_REVIEW: &str = "待审";
pub const DONE: &str = "完成";
/// 架构师建议拆成几个需求，等人确认
pub const CONFIRM_SPLIT: &str = "待确认拆分";
/// 已经拆成其他需求，这个不再继续
pub const DIVIDED: &str = "已拆分";
/// 人撤掉了这个需求（建错了、不再要了）：不再继续，主分支上只留占位，原内容在 git 历史里
pub const WITHDRAWN: &str = "已撤掉"; // 和 Repo::withdraw_requirement 写的一致
/// 架构师认为这个需求要先改架构（总体设计），等人去架构会话处理
pub const CONFIRM_ARCH: &str = "待确认架构";

/// 架构师认为缺前置需求（这个需求依赖的能力别的需求还没做出来），等人确认
pub const CONFIRM_PREREQ: &str = "待确认前置";
/// 前置需求建好了，等它们都完成才能继续
pub const WAITING: &str = "等前置";
/// 有要提出人定的事：定完才能往下走（见 decisions.rs）
pub const CONFIRM_DECISIONS: &str = "待你决定";

/// 回复以它开头表示缺前置需求，后面每行“- 名称：目标”。只在设计阶段。
pub const PREREQ_PREFIX: &str = "缺前置需求：";
/// 任务清单里架构师替人定下、要人确认的事项一节的标题
pub const DECISIONS: &str = decisions::HEADING;

/// 回复以它开头表示需要先改架构，后面写原因。设计阶段是架构师说，实施阶段是开发说。
pub const ARCH_PREFIX: &str = "需要改架构：";

/// 集成测试由谁做（docs/决策记录/集成测试只由AI驱动.md）。测试角色写用例时照此做；架构师写设计、拆任务、核对时也要知道，
/// 否则会在停止条件和任务里要求集成用例有自动测试、安排人写 e2e，和测试角色的分工对不上，核对时三方都报出来。
pub const INTEGRATION_RULE: &str = "集成测试的分工：类型是“集成”的用例只写用例文档，不写自动测试代码（不写 e2e 脚本），由 AI 测试员对照用例操作真实的产品来测；只有“单元”用例写单元测试。所以需求的停止条件里不要要求集成用例“有自动测试”，写成“AI 测试员按用例实测通过”；任务里也不要安排谁写 e2e 测试，验证写“AI 测试员按用例实测”。项目里已有的 e2e 脚本不用删，AI 测试员可以拿来用。";

/// 写用例和测试最多让测试角色做几次
const CASE_ATTEMPTS: usize = 3;
const SPLIT_PREFIX: &str = "需要拆需求：";

/// 搭项目骨架的需求：级别写“架构”，只能从“总体设计”里创建；需求和任务都由架构师做，不经开发和测试。
pub const ARCH_LEVEL: &str = "架构";
const SCAFFOLD_NAME: &str = "项目骨架";
const SCAFFOLD_GOAL: &str = "按总体设计搭好项目骨架：建工程结构、配置和脚本，接好构建、运行和测试，让项目有一个能通过的冒烟测试和已接入的单元测试门禁。只搭骨架，不实现业务功能。";

/// 这个状态的需求不会再往下走。
pub fn finished(status: &str) -> bool {
    status == DONE || status == DIVIDED || status == WITHDRAWN
}

/// 工作区里没提交的改动和是否停在合并中。读不出来时当作干净：这只是给人看的提示，不挡流程。
fn leftover_of(worktree: &Path) -> (Vec<String>, bool) {
    let dirty = read_git(worktree, &["status", "--porcelain"]).map(|out| out.lines().map(str::to_string).collect()).unwrap_or_default();
    let merging = read_git(worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok();
    (dirty, merging)
}

/// 没提交的只是系统自己记的进度（需求的状态和批准日期、任务的勾选），没有角色写的内容：丢掉也不损失什么，系统会重新记。
/// 拿不准就当作不是。
fn only_progress(worktree: &Path, id: &str, leftover: &[String]) -> bool {
    let ours = |path: &str| path.starts_with(&format!("docs/需求/{id}-")) || path.starts_with(&format!("docs/任务/{id}-"));
    if leftover.is_empty() || !leftover.iter().all(|line| line[..2.min(line.len())].trim() == "M" && line.get(3..).is_some_and(|p| ours(p.trim_matches('"')))) {
        return false;
    }
    let Ok(diff) = read_git(worktree, &["diff", "-U0", "--no-color", "--no-ext-diff", "HEAD"]) else { return false };
    // 任务行只看勾选以外的部分有没有变；阻塞原因也是系统写的
    let task = |line: &str| line.strip_prefix("- [").and_then(|l| l.split_once(']')).map(|(_, rest)| rest.split(" 阻塞：").next().unwrap_or_default().trim().to_string());
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for line in diff.lines().filter(|l| !l.starts_with("--- ") && !l.starts_with("+++ ")) {
        let (side, text) = match line.split_at_checked(1) {
            Some(("-", text)) => (&mut before, text),
            Some(("+", text)) => (&mut after, text),
            _ => continue,
        };
        if text.starts_with("状态：") || text.starts_with("批准：") {
            continue;
        }
        match task(text) {
            Some(task) => side.push(task),
            None => return false,
        }
    }
    before == after
}

/// 丢弃需求工作区里没提交的改动（执行中断、被停下或解决冲突到一半时留下的）：合并到一半的先中止，
/// 再把文件还原到最近一次提交、删掉没跟踪的新文件（.gitignore 忽略的不动）。返回丢掉的改动。
/// 只动这个需求的工作区，不动主目录；状态不变，之后点继续从最近一次提交接着走。调用方要先确认没有在执行。
pub async fn discard_leftover(app: &mut AppData, project: &Project, id: &str) -> Result<Vec<String>> {
    let worktree = current_dir(app.root(), project, id);
    if worktree == project.path {
        bail!("需求 {id} 还没有自己的工作区，没有要丢弃的改动");
    }
    let (dirty, merging) = leftover_of(&worktree);
    if dirty.is_empty() && !merging {
        bail!("工作区里没有没提交的改动");
    }
    if merging {
        git(&worktree, &["merge", "--abort"]).await?;
    }
    git(&worktree, &["reset", "-q", "--hard", "HEAD"]).await?;
    git(&worktree, &["clean", "-q", "-fd"]).await?;
    app.append_event("leftover_discarded", Some(&project.id), json!({"requirement": id, "files": dirty, "merging": merging}))?;
    // 停下的原因多半就是这些改动挡住了：清掉，点继续重新走
    app.append_event(STOP_RESOLVED, Some(&project.id), json!({"requirement": id}))?;
    Ok(dirty)
}

/// 需求或对话自己的工作区；还没有时是 None，绝不返回主目录。
fn own_worktree(app: &AppData, project: &Project, id: &str) -> Option<PathBuf> {
    let dir = if session::is_chat(id) { WorkspaceManager::new(app.root()).worktree_path(&project.path, id) } else { current_dir(app.root(), project, id) };
    (dir != project.path && dir.join(".git").exists()).then_some(dir)
}

/// 工作区里成批的缓存文件。读不出来时当作没有：只是给人看的提示。
pub(crate) fn caches_of(app: &AppData, project: &Project, id: &str) -> Vec<Bulk> {
    own_worktree(app, project, id).and_then(|dir| crewforge_engine::workspace::bulk(&dir).ok()).unwrap_or_default()
}

/// 只清掉需求或对话工作区里成批的缓存目录（人在界面上看过的那几个），写好的内容留着。
/// 状态不变，之后点继续接着走。调用方要先确认没有在执行。
pub async fn clear_caches(app: &mut AppData, project: &Project, id: &str, dirs: &[String]) -> Result<Vec<Bulk>> {
    let worktree = own_worktree(app, project, id).with_context(|| format!("{id} 还没有自己的工作区，没有要清的文件"))?;
    let cleared = crewforge_engine::workspace::clear_bulk(&worktree, dirs).await?;
    app.append_event(CACHES_CLEARED, Some(&project.id), json!({"requirement": id, "dirs": cleared}))?;
    app.append_event(STOP_RESOLVED, Some(&project.id), json!({"requirement": id}))?;
    Ok(cleared)
}

/// 需求的设计：与需求文件同名。
pub(crate) fn design_path(requirement: &Requirement) -> Result<String> {
    let file = requirement.path.file_name().context("需求文件名无效")?.to_string_lossy().into_owned();
    Ok(format!("docs/设计/{file}"))
}

/// 宿主（界面）看进度用。
pub trait Observer: Sync {
    fn event(&self, role: Role, event: &AgentEvent);
    /// 状态或文件有变化，可以重新读取。
    fn changed(&self);
}

#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    pub id: String,
    pub name: String,
    pub level: String,
    pub status: String,
    /// 任务进度（取消的不算）；只有 `list` 会填，其他地方是 0
    pub tasks_done: usize,
    pub tasks_total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Doc {
    /// 仓库内相对路径
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskItem {
    pub id: String,
    pub title: String,
    pub state: String,
    pub cases: Vec<String>,
    pub depends: Vec<String>,
    /// 进行中时：写测试 | 实现
    pub phase: String,
    /// 阻塞原因（完整的；任务文件里只存前 300 字）
    pub blocked: String,
}

/// 这个需求的一条用例。
#[derive(Debug, Clone, Serialize)]
pub struct CaseItem {
    pub id: String,
    pub title: String,
    /// 自动 | 人工
    pub verify: String,
    /// 所在文件
    pub path: String,
    pub body: String,
    /// 集成 | 单元（用例声明的类型）
    pub kind: String,
    /// 最近一次单元测试的结果：通过 | 失败 | 没有结果；还没运行过是空（集成用例由 AI 在用例页测）
    pub result: String,
}

/// 核对有问题后架构师的汇总：交给谁、带什么意见（docs/决策记录/核对有问题由架构师汇总推荐.md）。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CheckRoute {
    /// 交给架构师 | 交给测试 | 不用改；认不出是空
    pub verdict: String,
    /// 交给那个角色的修改意见（能直接照做）
    pub comment: String,
    pub reason: String,
    /// 汇总没做成的原因；做成了是空
    pub error: String,
}

pub const ROUTE_ARCHITECT: &str = "交给架构师";
pub const ROUTE_TESTER: &str = "交给测试";
pub const ROUTE_NONE: &str = "不用改";

/// 三方核对里一个角色的意见。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckItem {
    pub role: String,
    /// 回复第一行是“核对通过”
    pub ok: bool,
    pub text: String,
}

/// 合并冲突是怎么解决的。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MergeResolved {
    pub files: Vec<String>,
    pub reviewed: Vec<String>,
}

/// 架构师建议拆出的一个需求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub name: String,
    pub goal: String,
    /// 前置是已有的需求时，它的编号：不新建，只写进依赖需求。新需求是空
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub existing: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub summary: Summary,
    pub requirement: Doc,
    pub designs: Vec<Doc>,
    pub cases: Vec<Doc>,
    pub case_items: Vec<CaseItem>,
    /// 上次运行测试的时间（Unix 毫秒），没运行过是 0
    pub case_run_at: i64,
    /// 最近一次单元测试没跑成或没跑起来的原因；跑成了是空
    pub case_run_error: String,
    pub tasks: Vec<TaskItem>,
    /// 建议拆成的需求（待确认拆分）或建议补的前置需求（待确认前置）；其他状态是空
    pub proposals: Vec<Proposal>,
    /// 这个需求依赖的、还没完成的需求编号
    pub waiting_on: Vec<String>,
    /// 要先改架构的原因；只在待确认架构、或有任务因要改架构而阻塞时有
    pub arch_reason: String,
    /// 谁提出要改架构：架构师（写设计时）、测试（写用例时）或开发（做任务时）
    pub arch_by: String,
    /// 提出之后，架构会话里已经有改动合进了主分支
    pub arch_updated: bool,
    /// 架构师对提案的评估：测试或开发提出要改架构（待确认架构、因此阻塞的任务），或开发认为测试有误（因此阻塞的任务）。
    /// 架构师自己提的、还没评估过是 None
    pub retest: bool,
    pub assessment: Option<crate::assess::Assessment>,
    /// 最后合并时并主分支有冲突、开发解决了：有冲突的文件，和其中要人看的测试、用例和文档。
    /// 只在解决之后、再次点“继续：合并”之前给出；没有是 None
    pub merge_resolved: Option<MergeResolved>,
    /// 停在“待你决定”时：要定的事，含已经定过的
    pub asking: Option<Decisions>,
    /// 旧需求任务清单里“待提出人决定”一节的内容（Markdown）；没有是空
    pub decisions: String,
    /// 旧流程里开发对设计的复核意见（现在由三方核对取代，老需求还能看）
    pub review: String,
    /// 最近一轮三方核对的意见；还没核对过是空
    pub checks: Vec<CheckItem>,
    /// 核对有问题时架构师的汇总推荐；不在“核对有问题”或还没汇总是 None
    pub check_route: Option<CheckRoute>,
    /// 最近一次停下的原因；之后又开始执行就清掉
    pub error: String,
    /// 停下的原因是别的需求文档引用了主分支上还没有的用例：是哪些需求、哪些编号（可以让系统改掉）
    pub blocked_by: Vec<Blocker>,
    pub branch: String,
    /// 等人看过再合并时的改动内容
    pub diff: String,
    /// 本需求里用过的“文档无需更新”豁免，给人复核
    pub waivers: Vec<String>,
    /// 需求工作区里没提交的改动（`git status --porcelain` 的行）：执行中断或被停下时留下的。没有工作区或干净时是空
    pub leftover: Vec<String>,
    /// `leftover` 只是系统没存上的进度，没有角色写的内容
    pub leftover_progress: bool,
    /// 其中成批的缓存文件，按目录汇总（它们不再逐个列在 `leftover` 里）
    pub caches: Vec<Bulk>,
    /// 工作区停在合并到一半（解决冲突时被中断）
    pub merging: bool,
}

/// 文字里引用的用例编号，和项目检查脚本 check_links.py 的 CASE_ID 认法一致：前面不是字母数字的“C-”，
/// 接着是功能名（字母、数字、汉字、“-”“_”），以“-”加至少三位数字结尾，后面不再是数字（C-退款-001）。
pub fn case_refs(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found: Vec<String> = Vec::new();
    let mut i = 0;
    while i + 1 < chars.len() {
        let starts = chars[i] == 'C' && chars[i + 1] == '-' && (i == 0 || !chars[i - 1].is_ascii_alphanumeric());
        if !starts || !chars.get(i + 2).is_some_and(|c| word(*c)) {
            i += 1;
            continue;
        }
        // 最短的“…-数字”结尾：找第一个后面跟着至少三位数字、数字之后不再是数字的“-”
        let mut j = i + 3;
        let mut hit = None;
        while j < chars.len() && (word(chars[j]) || chars[j] == '-') {
            if chars[j] == '-' {
                let digits = chars[j + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
                if digits >= 3 {
                    hit = Some(j + 1 + digits);
                    break;
                }
            }
            j += 1;
        }
        match hit {
            Some(end) => {
                let id: String = chars[i..end].iter().collect();
                if !found.contains(&id) {
                    found.push(id);
                }
                i = end;
            }
            None => i += 2,
        }
    }
    found
}

/// 名称或目标里引用了主分支上还没有的用例：需求文件写在主分支上，引用的用例要在主分支上存在，
/// 否则项目的文档检查会挡住所有需求（docs/决策记录/需求文档不引用主分支上没有的用例.md）。
fn ensure_case_refs_exist(project: &Project, name: &str, goal: &str) -> Result<()> {
    let known: Vec<String> = Repo::open(&project.path)?.cases().unwrap_or_default().into_iter().map(|c| c.id).collect();
    let missing: Vec<String> = case_refs(&format!("{name}\n{goal}")).into_iter().filter(|c| !known.contains(c)).collect();
    if !missing.is_empty() {
        bail!(
            "需求“{name}”的名称或目标里引用了主分支上还没有的用例 {}。需求文件写在主分支上，这会挡住所有需求的文档检查；请改成不带编号的说法（比如把“C-功能-029”写成“功能 029”），用例由这个需求自己去写",
            missing.join("、")
        );
    }
    Ok(())
}

/// 建需求并提交到项目当前分支（会话的需求分支从这里拉出）。名称和目标里不能引用主分支上还没有的用例。
pub async fn create_requirement(project: &Project, name: &str, level: &str, goal: &str) -> Result<Summary> {
    if project.importing {
        bail!("{}", crate::session::IMPORTING);
    }
    ensure_case_refs_exist(project, name, goal)?;
    let requirement = Repo::open(&project.path)?.create_requirement(&NewRequirement {
        name: name.into(),
        level: level.into(),
        goal: goal.into(),
        ..Default::default()
    })?;
    commit_file(&project.path, &requirement.path, &format!("需求 {}：{}", requirement.id, requirement.name)).await?;
    Ok(summary(&requirement))
}

/// 按总体设计建骨架需求。要先有总体设计；一个项目只建一个。
pub async fn create_scaffold(project: &Project) -> Result<Summary> {
    if !project.path.join(crewforge_store::maps::OVERALL).is_file() {
        bail!("还没有总体设计。先在“总体设计”标签的架构会话里和架构师定下来，再建骨架需求");
    }
    if let Some(existing) = Repo::open(&project.path)?.requirements()?.into_iter().find(|r| r.level == ARCH_LEVEL && r.status != WITHDRAWN && r.status != DIVIDED) {
        bail!("已经有骨架需求 {} {}", existing.id, existing.name);
    }
    create_requirement(project, SCAFFOLD_NAME, ARCH_LEVEL, SCAFFOLD_GOAL).await
}

pub fn list(data_root: &Path, project: &Project) -> Result<Vec<Summary>> {
    Repo::open(&project.path)?
        .requirements()?
        .into_iter()
        .map(|r| {
            // 进行中的状态在需求分支上
            let repo = Repo::open(current_dir(data_root, project, &r.id))?;
            let r = repo.requirement(&r.id).unwrap_or(r);
            let tasks: Vec<_> = repo.tasks(&r.id)?.into_iter().filter(|t| t.state != TaskState::Cancelled).collect();
            Ok(Summary { tasks_done: tasks.iter().filter(|t| t.state == TaskState::Done).count(), tasks_total: tasks.len(), ..summary(&r) })
        })
        .collect()
}

pub fn view(app: &AppData, project: &Project, id: &str) -> Result<View> {
    let dir = current_dir(app.root(), project, id);
    let repo = Repo::open(&dir)?;
    let requirement = repo.requirement(id)?;
    let doc = |path: &Path| -> Result<Doc> {
        let relative = path.strip_prefix(&dir).unwrap_or(path).to_string_lossy().into_owned();
        let content = std::fs::read_to_string(path).with_context(|| format!("无法读取 {relative}"))?;
        Ok(Doc { path: relative, content })
    };
    // 只列这个需求自己的：设计是同名文件，旧需求用文件头记下的；用例看用例的“需求”和文件头
    let own = design_path(&requirement)?;
    let designs = if dir.join(&own).is_file() {
        vec![doc(&dir.join(&own))?]
    } else {
        markdown_in(&dir, "docs/技术设计")
            .into_iter()
            .filter(|p| p.file_name().and_then(|f| f.to_str()).is_some_and(|f| requirement.designs.iter().any(|l| l.ends_with(&format!("/{f})")))))
            .map(|p| doc(&p))
            .collect::<Result<_>>()?
    };
    // 用例格式写坏时别让整页打不开，原因显示在页面上
    let (all_cases, broken) = match repo.cases() {
        Ok(all) => (all, None),
        Err(e) => (Vec::new(), Some(format!("{e:#}"))),
    };
    let mine: Vec<_> = all_cases.into_iter().filter(|c| c.requirements.iter().any(|r| r == id) || requirement.cases.contains(&c.id)).collect();
    let case_files = markdown_in(&dir, "docs/用例").into_iter().map(|p| doc(&p)).collect::<Result<Vec<_>>>()?;
    let heading = |content: &str, case: &str| content.lines().any(|l| l.strip_prefix("## ").is_some_and(|h| h.split_whitespace().next() == Some(case)));
    // 需求分支上的单元测试记录；没有层的旧记录（两层混着跑的）、集成层的旧记录不用
    let runs: Vec<_> = app.events()?.events.into_iter().filter(|e| e.kind == "case_results" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id && e.data["layer"] == "unit").collect();
    let case_run_at = runs.last().map_or(0, |e| e.at);
    let case_run_error = runs.last().and_then(|e| e.data["error"].as_str().or_else(|| e.data["not_run"].as_str())).unwrap_or_default().to_string();
    let case_items: Vec<CaseItem> = mine
        .into_iter()
        .map(|c| CaseItem {
            kind: if c.kind == crewforge_store::repo::CaseKind::Integration { "集成" } else { "单元" }.into(),
            result: crate::cases::last_result(&runs, &c.id).result,
            path: case_files.iter().find(|d| heading(&d.content, &c.id)).map(|d| d.path.clone()).unwrap_or_default(),
            verify: if c.verify == Verify::Manual { "人工" } else { "自动" }.into(),
            id: c.id,
            title: c.title,
            body: c.body,
        })
        .collect();
    let cases = case_files.into_iter().filter(|d| case_items.iter().any(|c| c.path == d.path)).collect();
    let review = app
        .events()?
        .events
        .into_iter()
        .rev()
        .find(|e| e.kind == "review" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .and_then(|e| e.data["text"].as_str().map(str::to_string))
        .unwrap_or_default();
    let checks = latest_checks(app, project, id)?;
    let check_route = if requirement.status == CHECK_ISSUES { latest_route(app, project, id)? } else { None };
    // 已经结束（撤掉、拆分、完成）的需求不再显示之前停下的原因：已经不会再继续了
    let error = if finished(&requirement.status) { String::new() } else { stopped_because(app, project, id)?.or(broken).unwrap_or_default() };
    let blocked_by = if error.is_empty() { Vec::new() } else { blockers(&error, id, &Repo::open(&project.path)?.requirements()?) };
    let proposals = match requirement.status.as_str() {
        CONFIRM_SPLIT => proposed(app, project, id, "split_suggested")?,
        CONFIRM_PREREQ => proposed(app, project, id, "prereq_suggested")?,
        _ => Vec::new(),
    };
    let waiting_on = unmet(&project.path, &requirement)?;
    let (mut leftover, merging) = if dir == project.path { (Vec::new(), false) } else { leftover_of(&dir) };
    let caches = if leftover.is_empty() { Vec::new() } else { caches_of(app, project, id) };
    // 行首是两位状态和一个空格；路径里有空格时 git 会加引号
    leftover.retain(|line| {
        let path = line.get(3..).unwrap_or_default().trim_start_matches('"');
        !caches.iter().any(|b| path.strip_prefix(b.dir.as_str()).is_some_and(|rest| rest.starts_with('/')))
    });
    let leftover_progress = !merging && caches.is_empty() && only_progress(&dir, id, &leftover);
    let arch_task = repo.tasks(id)?.into_iter().find(|t| t.state == TaskState::Blocked && t.blocked.as_deref().is_some_and(|b| b.starts_with(ARCH_PREFIX)));
    let merge_resolved = {
        let events = app.events()?.events;
        let mine: Vec<_> = events.iter().filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id).collect();
        let resolved = mine.iter().rev().find(|e| e.kind == "merge_resolved");
        resolved.filter(|r| !mine.iter().any(|e| e.kind == "merge_accepted" && e.at > r.at)).map(|r| {
            let list = |key: &str| r.data[key].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default();
            MergeResolved { files: list("files"), reviewed: list("reviewed") }
        })
    };
    // 测试有误或其他原因阻塞的任务：都有架构师的评估（要改架构的另算；不改架构后要改设计的结论已经有了）
    let disputed = repo.tasks(id)?.into_iter().find(|t| t.state == TaskState::Blocked && t.blocked.as_deref().is_some_and(|b| !b.starts_with(ARCH_PREFIX) && !b.starts_with(crate::implement::REDESIGN_PREFIX)));
    let (arch_reason, arch_by, arch_updated, assessment) = if requirement.status == CONFIRM_ARCH {
        let (reason, by, updated) = arch_needed(app, project, id)?;
        (reason, by, updated, crate::assess::latest(app, project, id, None)?)
    } else if let Some(task) = arch_task {
        let (reason, by, updated) = task_arch_needed(app, project, id, &task)?;
        let assessment = crate::assess::latest(app, project, id, Some(&task.id))?;
        (reason, by, updated, assessment)
    } else if let Some(task) = disputed {
        (String::new(), String::new(), false, crate::assess::latest(app, project, id, Some(&task.id))?)
    } else {
        (String::new(), String::new(), false, None)
    };
    Ok(View {
        summary: summary(&requirement),
        requirement: doc(&requirement.path)?,
        designs,
        cases,
        case_items,
        case_run_at,
        case_run_error,
        proposals,
        waiting_on,
        arch_reason,
        arch_by,
        arch_updated,
        retest: crate::implement::retestable(&dir, id).is_some(),
        assessment,
        merge_resolved,
        leftover,
        leftover_progress,
        caches,
        merging,
        asking: if requirement.status == CONFIRM_DECISIONS { design_text(&dir, &requirement).ok().map(|(_, text)| decisions::parse(&text).0) } else { None },
        decisions: {
            let file = requirement.path.file_name().map(|f| dir.join("docs/任务").join(f));
            file.and_then(|f| std::fs::read_to_string(f).ok()).map(|t| section_after(&t, DECISIONS)).unwrap_or_default()
        },
        tasks: {
            let events = app.events()?.events;
            repo.tasks(id)?
                .into_iter()
                .map(|t| {
                    let mine = |e: &&crewforge_store::app::Event| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["task"] == t.id.as_str();
                    let phase = events.iter().rev().filter(mine).find(|e| e.kind == "task_phase").and_then(|e| e.data["phase"].as_str());
                    // 任务文件里的阻塞原因截到了 300 字：和它对得上的最近一次完整原因换上去
                    let full = t.blocked.as_deref().and_then(|line| {
                        events.iter().rev().filter(mine).filter(|e| e.kind == "task_blocked").filter_map(|e| e.data["reason"].as_str()).find(|r| crate::implement::short_reason(r) == line)
                    });
                    let mut item = task_item(t, phase);
                    if let Some(full) = full {
                        item.blocked = full.to_string();
                    }
                    item
                })
                .collect()
        },
        review,
        checks,
        check_route,
        error,
        blocked_by,
        branch: format!("req/{id}"),
        diff: String::new(),
        waivers: app
            .events()?
            .events
            .into_iter()
            .filter(|e| e.kind == "waiver" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
            .filter_map(|e| e.data["text"].as_str().map(str::to_string))
            .collect(),
    })
}

/// 最近一轮三方核对的意见。
fn latest_checks(app: &AppData, project: &Project, id: &str) -> Result<Vec<CheckItem>> {
    let found = app.events()?.events.into_iter().rev().find(|e| e.kind == "check" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id);
    match found {
        Some(event) => serde_json::from_value(event.data["results"].clone()).context("核对意见的记录读不出来"),
        None => Ok(Vec::new()),
    }
}

/// 最近一次核对之后的汇总（之前核对的汇总不算）。
fn latest_route(app: &AppData, project: &Project, id: &str) -> Result<Option<CheckRoute>> {
    let event = app
        .events()?
        .events
        .into_iter()
        .rev()
        .filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .find(|e| matches!(e.kind.as_str(), "check" | "check_routed" | "check_route_failed"));
    Ok(event.and_then(|e| match e.kind.as_str() {
        "check_routed" => Some(CheckRoute {
            verdict: e.data["verdict"].as_str().unwrap_or_default().into(),
            comment: e.data["comment"].as_str().unwrap_or_default().into(),
            reason: e.data["reason"].as_str().unwrap_or_default().into(),
            error: String::new(),
        }),
        "check_route_failed" => Some(CheckRoute { error: e.data["error"].as_str().unwrap_or_default().into(), ..Default::default() }),
        _ => None,
    }))
}

/// 核对有问题：让架构师（只看不改）把三方意见汇总成一个推荐，人在卡片里确认。汇总做不成只记原因，不影响已经停下的状态。
pub(crate) async fn route_check<A: Approver>(app: &mut AppData, project: &Project, id: &str, results: &[CheckItem], approver: &A, observer: &dyn Observer) -> Result<()> {
    let issues: Vec<String> = results.iter().filter(|c| !c.ok).map(|c| format!("## {}的意见\n\n{}", c.role, c.text)).collect();
    let instruction = format!(
        "三方核对发现了问题，下面是各方的意见。你是架构师，在提出人决定之前把它们汇总成一个推荐：只看不改任何文件，不裁决，由提出人定。\n\n\
         {INTEGRATION_RULE}按这条分工判断意见是否成立：要求集成用例写自动测试的意见不成立，问题在停止条件或任务写错了。\n\n\
         回复第一行写“结论：”加下面之一（只写一个）：\n\
         - {ROUTE_ARCHITECT}：要改设计、任务清单或需求的停止条件（同时涉及测试的，也先交给架构师，测试之后跟着改）。\n\
         - {ROUTE_TESTER}：只要改用例或单元测试。\n\
         - {ROUTE_NONE}：意见都不成立，或不影响实施。\n\n\
         之后写两段：\n\
         意见：交给那个角色的修改意见，逐条写清改哪份文件、改成什么，能直接照做（{ROUTE_NONE}的写“无”）。\n\
         理由：为什么这样推荐，哪些意见成立、哪些不成立。\n\n{}",
        issues.join("\n\n")
    );
    let request = Request { project, target: id, role: Role::Architect, instruction: &instruction, mode: Mode::ReadOnly, purpose: "check_route" };
    observer.changed();
    let outcome = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await;
    let failed = match &outcome {
        Err(e) => Some(format!("{e:#}")),
        Ok(out) if out.result.is_error => Some(format!("架构师的会话以错误结束：{}", out.result.error_reason())),
        Ok(out) if !out.forbidden.is_empty() => Some(format!("架构师改了文件（汇总只看不改）：{}", out.forbidden.join("、"))),
        Ok(_) => None,
    };
    if let Ok(out) = &outcome {
        discard(&prepare_worktree(app.root(), &project.path, id).await?.0, &out.forbidden).await?;
    }
    match (failed, outcome) {
        (Some(error), _) => app.append_event("check_route_failed", Some(&project.id), json!({"requirement": id, "error": error}))?,
        (None, Ok(out)) => {
            let text = out.result.text.trim().to_string();
            let first = text.lines().next().unwrap_or("").trim().trim_start_matches("结论").trim_start_matches(['：', ':']).trim();
            let verdict = [ROUTE_ARCHITECT, ROUTE_TESTER, ROUTE_NONE].into_iter().find(|v| first.starts_with(v)).unwrap_or("");
            let part = |name: &str, next: &str| {
                let after = text.split_once(&format!("{name}：")).or_else(|| text.split_once(&format!("{name}:"))).map(|(_, rest)| rest).unwrap_or("");
                let end = [format!("\n{next}："), format!("\n{next}:")].iter().filter_map(|m| after.find(m.as_str())).min().unwrap_or(after.len());
                after[..end].trim().to_string()
            };
            app.append_event("check_routed", Some(&project.id), json!({"requirement": id, "verdict": verdict, "comment": part("意见", "理由"), "reason": part("理由", "意见"), "text": text}))?
        }
        (None, Err(_)) => unreachable!("没出错就有结果"),
    }
    observer.changed();
    Ok(())
}

/// `heading` 那一行之后、下一个一级或二级标题之前的内容（去掉首尾空行）；没有这一节是空。
fn section_after(text: &str, heading: &str) -> String {
    let mut lines = text.lines().skip_while(|l| l.trim() != heading);
    if lines.next().is_none() {
        return String::new();
    }
    lines.take_while(|l| !(l.starts_with("# ") || l.starts_with("## "))).collect::<Vec<_>>().join("\n").trim().to_string()
}

fn markdown_in(root: &Path, dir: &str) -> Vec<PathBuf> {
    // 目录还没建时就是没有文档
    let Ok(entries) = std::fs::read_dir(root.join(dir)) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
    paths.sort();
    paths
}

/// 最近一次“需要改架构”的原因、谁提的，以及这之后架构会话有没有合并过改动。
fn arch_needed(app: &AppData, project: &Project, id: &str) -> Result<(String, String, bool)> {
    let events = app.events()?.events;
    let mine = |e: &&crewforge_store::app::Event| e.project_id.as_deref() == Some(project.id.as_str());
    let Some(asked) = events.iter().filter(mine).rev().find(|e| e.kind == "arch_needed" && e.data["requirement"] == id) else { return Ok((String::new(), String::new(), false)) };
    let updated = events.iter().filter(mine).any(|e| e.kind == "arch_merged" && e.at > asked.at);
    // 旧记录没有 by，都是写设计时架构师提的
    let by = asked.data["by"].as_str().unwrap_or(Role::Architect.name()).to_string();
    Ok((asked.data["reason"].as_str().unwrap_or_default().to_string(), by, updated))
}

/// 开发做任务时提出要改架构：原因、谁提的、之后架构会话有没有合并过改动。
/// 这个功能之前就阻塞的任务没有提出的记录，不知道什么时候提的，按已更新算，不把它卡住。
fn task_arch_needed(app: &AppData, project: &Project, id: &str, task: &Task) -> Result<(String, String, bool)> {
    let events = app.events()?.events;
    let mine = |e: &&crewforge_store::app::Event| e.project_id.as_deref() == Some(project.id.as_str());
    let reason = task.blocked.as_deref().unwrap_or_default().trim_start_matches(ARCH_PREFIX).to_string();
    let asked = events.iter().filter(mine).rev().find(|e| e.kind == "arch_needed" && e.data["requirement"] == id && e.data["task"] == task.id.as_str());
    let updated = asked.is_none_or(|asked| events.iter().filter(mine).any(|e| e.kind == "arch_merged" && e.at > asked.at));
    Ok((reason, Role::Developer.name().to_string(), updated))
}

fn proposed(app: &AppData, project: &Project, id: &str, kind: &str) -> Result<Vec<Proposal>> {
    let found = app
        .events()?
        .events
        .into_iter()
        .rev()
        .find(|e| e.kind == kind && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id);
    match found {
        Some(event) => serde_json::from_value(event.data["items"].clone()).context("拆分建议的记录读不出来"),
        None => Ok(Vec::new()),
    }
}

/// 名称要能进文件名：去掉不能出现的字符；名称或目标清理后为空就不成立。
fn clean_proposal(name: &str, goal: &str) -> Option<Proposal> {
    let name: String = name.chars().filter(|c| !"/\\`:()[]#*".contains(*c)).collect();
    let name = name.trim().trim_start_matches('.').to_string();
    let goal = goal.trim().to_string();
    (!name.is_empty() && !goal.is_empty()).then_some(Proposal { name, goal, existing: String::new() })
}

/// 回复第一行（“缺前置需求：”“需要拆需求：”）之后紧跟的那一段“- ”列表，遇到第一个不是列表项的行（含空行）就停。
/// 后面的说明里也常有“- 要点：说明”的行，不能当成需求（曾经把架构师的理由建成了十几个需求）。
fn list_items(reply: &str) -> impl Iterator<Item = &str> {
    reply
        .lines()
        .skip_while(|l| l.trim().is_empty())
        .skip(1)
        .skip_while(|l| l.trim().is_empty())
        .map_while(|l| l.trim().strip_prefix("- "))
}

/// 缺前置的回复：每行“- 名称：目标”是新需求，“- 需求 004”指已有的需求（找不到这个编号的不算）。
fn parse_prerequisites(reply: &str, all: &[Summary], id: &str) -> Vec<Proposal> {
    list_items(reply)
        .filter_map(|item| {
            if let Some(rest) = item.strip_prefix("需求") {
                let number: String = rest.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
                if !number.is_empty() {
                    let found = all.iter().find(|s| s.id == number && s.id != id)?;
                    return Some(already(found));
                }
            }
            let (name, goal) = item.split_once(['：', ':'])?;
            clean_proposal(name, goal)
        })
        .collect()
}

/// 前置是已有的需求：不新建，只登记依赖。
fn already(s: &Summary) -> Proposal {
    Proposal { name: s.name.clone(), goal: format!("已有需求 {}（{}）", s.id, s.status), existing: s.id.clone() }
}

/// 停在“待确认前置”、还等人确认的前置建议；不在这一步就是空。
pub(crate) fn pending_prereqs(app: &AppData, project: &Project, id: &str) -> Result<Vec<Proposal>> {
    if Repo::open(current_dir(app.root(), project, id))?.requirement(id)?.status != CONFIRM_PREREQ {
        return Ok(Vec::new());
    }
    proposed(app, project, id, "prereq_suggested")
}

/// 提出建议之后，别的需求把其中几项建出来了（架构师整理需求时核对的）：改成指向已有的需求，确认时不会再建一个。
/// `asked` 是核对时看到的建议；这期间人已经确认、或建议换过了的就不改。`found` 是（第几项，已有需求的编号），从 0 数。
pub(crate) fn link_prereqs(app: &mut AppData, project: &Project, id: &str, asked: &[Proposal], found: &[(usize, String)]) -> Result<()> {
    if found.is_empty() || pending_prereqs(app, project, id)? != asked {
        return Ok(());
    }
    let Some(event) = last_event(app, project, id, "prereq_suggested")? else { return Ok(()) };
    let all = list(app.root(), project)?;
    let mut items: Vec<Proposal> = Vec::new();
    for (n, p) in asked.iter().enumerate() {
        let linked = found.iter().find(|(i, _)| *i == n).and_then(|(_, e)| all.iter().find(|s| &s.id == e)).map(already);
        let item = linked.unwrap_or_else(|| p.clone());
        // 两项由同一个需求做：只留一项
        if item.existing.is_empty() || !items.iter().any(|i| i.existing == item.existing) {
            items.push(item);
        }
    }
    let mut data = event.data;
    data["items"] = json!(items);
    app.append_event("prereq_suggested", Some(&project.id), data)
}

/// 最近一次缺前置的建议是在哪一步提的：设计（design）或拆任务（split）。
fn prereq_stage(app: &AppData, project: &Project, id: &str) -> Result<String> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .find(|e| e.kind == "prereq_suggested" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .and_then(|e| e.data["stage"].as_str().map(str::to_string))
        .unwrap_or_else(|| "design".into()))
}

/// 回复里“- 名称：目标”的各行。
fn parse_proposals(reply: &str) -> Vec<Proposal> {
    list_items(reply)
        .filter_map(|item| {
            let (name, goal) = item.split_once(['：', ':'])?;
            clean_proposal(name, goal)
        })
        .collect()
}

/// 按建议拆：建出各个需求，原需求标为已拆分。返回新建的需求。
/// `edited` 是人改过的清单（可以改名称和目标、去掉几项，至少留两项）；不给就按架构师的原建议。
pub async fn confirm_split(app: &mut AppData, project: &Project, id: &str, edited: Option<Vec<Proposal>>) -> Result<Vec<Summary>> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    // 连点两次时第二次要看到已经拆过
    let _guard = LOCK.lock().await;
    let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
    let requirement = Repo::open(&worktree)?.requirement(id)?;
    if requirement.status != CONFIRM_SPLIT {
        bail!("现在的状态是“{}”，没有要确认的拆分", requirement.status);
    }
    let suggested = proposed(app, project, id, "split_suggested")?;
    if suggested.is_empty() {
        bail!("找不到拆分建议，请选“按一个需求写”");
    }
    let proposals = match &edited {
        None => suggested,
        Some(items) => {
            let mut cleaned = Vec::new();
            for (n, item) in items.iter().enumerate() {
                cleaned.push(clean_proposal(&item.name, &item.goal).with_context(|| format!("第 {} 项的名称或目标是空的", n + 1))?);
            }
            if cleaned.len() < 2 {
                bail!("拆分至少要两个需求；只要一个就选“按一个需求写”");
            }
            cleaned
        }
    };
    // 先确认后面记状态时能提交，再建新需求：建了一半才出错，再点一次会建出重复的需求
    ensure_clean(&project.path).await?;
    ensure_clean(&worktree).await?;
    let dependents = dependents(app, project, id).await?;
    for p in &proposals {
        ensure_case_refs_exist(project, &p.name, &p.goal)?;
    }
    let mut made = Vec::new();
    for p in &proposals {
        made.push(create_requirement(project, &p.name, &requirement.level, &p.goal).await?);
    }
    // 需求分支不合并，主分支和分支上各记一次状态
    set_status(&project.path, id, DIVIDED).await?;
    set_status(&worktree, id, DIVIDED).await?;
    let ids: Vec<String> = made.iter().map(|s| s.id.clone()).collect();
    app.append_event("requirement_divided", Some(&project.id), json!({"requirement": id, "into": ids, "edited": edited.is_some()}))?;
    requirement_ended(app, project, id, Ending::Divided(&ids), dependents).await?;
    Ok(made)
}

/// 撤掉一个还没结束的需求（建错了或不再要了），返回因此去掉了依赖的需求。
/// - 主分支上的需求文件改成占位：编号留着不再分配，正文去掉（里面可能引用了只在别的分支上才有的用例，会挡住文档检查），
///   原内容在 git 历史里，占位里写明是哪个提交。
/// - 别的需求“依赖需求”里的它去掉（在它们各自的工作区或主分支上改）；去掉后不用再等的“等前置”需求自动回到设计。
/// - 删掉它的工作区（没提交的改动丢弃），分支 req/编号 保留，需要时还能找回。
pub async fn withdraw(app: &mut AppData, project: &Project, id: &str, reason: &str) -> Result<Vec<String>> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let main = Repo::open(&project.path)?;
    let original = main.requirement(id)?;
    let current = Repo::open(current_dir(app.root(), project, id))?.requirement(id).unwrap_or_else(|_| original.clone());
    if finished(&current.status) {
        bail!("需求 {id} 已经是“{}”，不用撤掉", current.status);
    }
    // 先找齐要改的地方、确认都能提交，再动手：改了一半出错会留下对不上的状态
    let dependents = dependents(app, project, id).await?;
    ensure_clean(&project.path).await?;

    let before = git(&project.path, &["rev-parse", "--short", "HEAD"]).await?;
    let relative = original.path.strip_prefix(&project.path).unwrap_or(&original.path).to_string_lossy().into_owned();
    // 占位里不写用例编号：它留在主分支上，引用的用例多半不在主分支上，会挡住检查（理由常引自架构师的回复）
    let reason = without_case_ids(reason.trim());
    let reason = reason.as_str();
    main.withdraw_requirement(id, reason, &format!("见提交 {before}（`git show {before}:{relative}`）。编号保留，不再分配。"))?;
    commit_file(&project.path, &original.path, &format!("撤掉需求 {id}：{}", if reason.is_empty() { original.name.as_str() } else { reason })).await?;

    let updated = requirement_ended(app, project, id, Ending::Withdrawn, dependents).await?;

    let worktree = WorkspaceManager::new(app.root()).worktree_path(&project.path, id);
    if worktree.exists() {
        let path = worktree.to_string_lossy().into_owned();
        git(&project.path, &["worktree", "remove", "--force", &path]).await?;
    }
    app.append_event("requirement_withdrawn", Some(&project.id), json!({"requirement": id, "reason": reason, "was": current.status, "commit": before, "dependents": updated}))?;
    Ok(updated)
}

/// 需求是怎么结束的。
pub(crate) enum Ending<'a> {
    /// 合进主分支，做完了
    Done,
    /// 拆成了这些需求
    Divided(&'a [String]),
    Withdrawn,
}

/// 依赖这个需求、自己还没结束的需求，和它们现在所在的目录（有工作区是工作区，没有是主目录）。
/// 都确认过能提交：调用方在动手前先找齐，免得改了一半出错。
pub(crate) async fn dependents(app: &AppData, project: &Project, id: &str) -> Result<Vec<(PathBuf, Requirement)>> {
    let mut found = Vec::new();
    for other in Repo::open(&project.path)?.requirements()? {
        if other.id == id {
            continue;
        }
        let dir = current_dir(app.root(), project, &other.id);
        let r = Repo::open(&dir)?.requirement(&other.id).unwrap_or(other);
        if !finished(&r.status) && r.depends.iter().any(|d| d == id) {
            found.push((dir, r));
        }
    }
    for (dir, _) in &found {
        ensure_clean(dir).await?;
    }
    Ok(found)
}

/// 需求结束（完成、拆分、撤掉）后的统一收尾（docs/决策记录/需求结束后统一收尾.md），返回改了依赖的需求：
/// - 依赖它的需求：拆分的改成依赖拆出的需求，撤掉的去掉这一项；完成的不用改（`unmet` 认完成）。
/// - 由它接着修的 bug：按主分支上的结果改为待验证或退回未修复（`bugs::settle`）。
/// - 前置因此全部完成的“等前置”需求：自动回到设计（`release_waiting`），只改状态，不调用角色。
///
/// 状态要先在主分支上记好再调用；`dependents` 是动手前用 `dependents` 找齐的。
pub(crate) async fn requirement_ended(app: &mut AppData, project: &Project, id: &str, ending: Ending<'_>, dependents: Vec<(PathBuf, Requirement)>) -> Result<Vec<String>> {
    session::release_debug(app.root(), &project.path, id).await;
    let mut updated = Vec::new();
    let replace: Option<(&[String], String)> = match ending {
        Ending::Done => None,
        Ending::Divided(into) => Some((into, format!("需求 {id} 拆成了 {}，改为依赖它们", into.join("、")))),
        Ending::Withdrawn => Some((&[], format!("不再依赖已撤掉的需求 {id}"))),
    };
    if let Some((into, why)) = replace {
        for (dir, r) in dependents {
            let mut depends = Vec::new();
            for d in r.depends.iter().flat_map(|d| if d == id { into.to_vec() } else { vec![d.clone()] }) {
                if !depends.contains(&d) && d != r.id {
                    depends.push(d);
                }
            }
            let repo = Repo::open(&dir)?;
            repo.set_requirement_depends(&r.id, &depends)?;
            commit_file(&dir, &repo.requirement(&r.id)?.path, &format!("需求 {}：{why}", r.id)).await?;
            updated.push(r.id);
        }
    }
    crate::bugs::settle(app, project).await?;
    release_waiting(app, project).await?;
    Ok(updated)
}

/// 前置都完成了的“等前置”需求，自动回到设计，等人点继续写设计。
async fn release_waiting(app: &mut AppData, project: &Project) -> Result<()> {
    for other in Repo::open(&project.path)?.requirements()? {
        let dir = current_dir(app.root(), project, &other.id);
        let r = Repo::open(&dir)?.requirement(&other.id).unwrap_or(other);
        if r.status != WAITING || !unmet(&project.path, &r)?.is_empty() {
            continue;
        }
        // 它的工作区里有没提交的改动时改不了状态：不能让已经结束的这个需求跟着报错。它留在“等前置”，界面上仍能点继续，那时会说明原因
        if ensure_clean(&dir).await.is_err() {
            continue;
        }
        prereq_done(app, project, &dir, &r).await?;
    }
    Ok(())
}

/// 前置都完成了：回到设计，架构师要对照实际交付核对假设。
async fn prereq_done(app: &mut AppData, project: &Project, dir: &Path, requirement: &Requirement) -> Result<()> {
    let id = requirement.id.as_str();
    set_status(dir, id, DESIGN).await?;
    app.append_event("prereq_done", Some(&project.id), json!({"requirement": id, "prerequisites": requirement.depends}))?;
    // 等的时候点过继续会留下“要等前置需求…”，已经不成立了
    if stopped_because(app, project, id)?.is_some() {
        app.append_event(STOP_RESOLVED, Some(&project.id), json!({"requirement": id}))?;
    }
    Ok(())
}

/// 依赖的需求里还没完成的（以主分支上的状态为准；找不到的也算没完成）。
pub fn unmet(main: &Path, requirement: &Requirement) -> Result<Vec<String>> {
    if requirement.depends.is_empty() {
        return Ok(Vec::new());
    }
    let all = Repo::open(main)?.requirements()?;
    Ok(requirement.depends.iter().filter(|d| !all.iter().any(|r| &r.id == *d && r.status == DONE)).cloned().collect())
}

/// 按建议补前置：建出这些需求，原需求写上“依赖需求”，停在“等前置”。
/// `edited` 是人改过的清单（可以改名称和目标、去掉几项，至少留一项）；不给就按架构师的原建议。
pub async fn confirm_prereq(app: &mut AppData, project: &Project, id: &str, edited: Option<Vec<Proposal>>) -> Result<Vec<Summary>> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
    let requirement = Repo::open(&worktree)?.requirement(id)?;
    if requirement.status != CONFIRM_PREREQ {
        bail!("现在的状态是“{}”，没有要确认的前置需求", requirement.status);
    }
    let suggested = proposed(app, project, id, "prereq_suggested")?;
    if suggested.is_empty() {
        bail!("找不到前置需求的建议，请选“不补前置，按现有的写”");
    }
    let proposals = match &edited {
        None => suggested,
        Some(items) => {
            let mut cleaned = Vec::new();
            for (n, item) in items.iter().enumerate() {
                if !item.existing.is_empty() {
                    cleaned.push(item.clone());
                    continue;
                }
                cleaned.push(clean_proposal(&item.name, &item.goal).with_context(|| format!("第 {} 项的名称或目标是空的", n + 1))?);
            }
            if cleaned.is_empty() {
                bail!("至少要留一个前置需求；不补就选“不补前置，按现有的写”");
            }
            cleaned
        }
    };
    let all = list(app.root(), project)?;
    if let Some(bad) = proposals.iter().find(|p| !p.existing.is_empty() && (p.existing == id || !all.iter().any(|s| s.id == p.existing))) {
        bail!("前置里的需求 {} 不存在，或者就是这个需求", bad.existing);
    }
    if let Some(bad) = proposals.iter().filter_map(|p| all.iter().find(|s| !p.existing.is_empty() && s.id == p.existing)).find(|s| s.status == DIVIDED || s.status == WITHDRAWN) {
        bail!("需求 {} 已经是“{}”，不会再完成，不能当前置；拆分的请指向拆出的需求", bad.id, bad.status);
    }
    // 先确认后面能提交，再建新需求：建了一半才出错，再点一次会建出重复的需求
    ensure_clean(&project.path).await?;
    ensure_clean(&worktree).await?;
    let mut made = Vec::new();
    for p in proposals.iter().filter(|p| p.existing.is_empty()) {
        ensure_case_refs_exist(project, &p.name, &p.goal)?;
    }
    for p in proposals.iter().filter(|p| p.existing.is_empty()) {
        made.push(create_requirement(project, &p.name, &requirement.level, &p.goal).await?);
    }
    let mut depends = requirement.depends.clone();
    for dep in made.iter().map(|s| s.id.clone()).chain(proposals.iter().map(|p| p.existing.clone()).filter(|e| !e.is_empty())) {
        if !depends.contains(&dep) {
            depends.push(dep);
        }
    }
    {
        // 依赖和状态写在需求分支上，合并时一起进主分支
        ensure_clean(&worktree).await?;
        let repo = Repo::open(&worktree)?;
        repo.set_requirement_depends(id, &depends)?;
        commit_file(&worktree, &repo.requirement(id)?.path, &format!("需求 {id}：依赖需求 {}", depends.join("、"))).await?;
        // 拆任务时提的：前置做完后要回到设计重走，之前的批准和任务清单作废（git 历史里有）
        if prereq_stage(app, project, id)? == "split" {
            let path = repo.requirement(id)?.path;
            let text = std::fs::read_to_string(&path)?;
            let unapproved: String = text.split_inclusive('\n').filter(|l| !l.starts_with("批准：")).collect();
            if unapproved != text {
                std::fs::write(&path, unapproved)?;
                commit_file(&worktree, &path, &format!("需求 {id}：等前置，取消批准")).await?;
            }
            let tasks = worktree.join("docs/任务").join(path.file_name().context("需求文件名无效")?);
            if tasks.is_file() {
                std::fs::remove_file(&tasks)?;
                commit_file(&worktree, &tasks, &format!("需求 {id}：等前置，任务清单作废")).await?;
            }
        }
    }
    set_status(&worktree, id, WAITING).await?;
    let ids: Vec<&str> = made.iter().map(|s| s.id.as_str()).collect();
    app.append_event("prereq_created", Some(&project.id), json!({"requirement": id, "prerequisites": ids, "edited": edited.is_some()}))?;
    // 指向的已有需求可能都完成了：不用等
    let waiting = Repo::open(&worktree)?.requirement(id)?;
    if unmet(&project.path, &waiting)?.is_empty() {
        prereq_done(app, project, &worktree, &waiting).await?;
    }
    Ok(made)
}

/// 不补前置：回到设计，让架构师按现有的写。
pub async fn decline_prereq(app: &mut AppData, project: &Project, id: &str) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
    let status = Repo::open(&worktree)?.requirement(id)?.status;
    if status != CONFIRM_PREREQ {
        bail!("现在的状态是“{status}”，没有要确认的前置需求");
    }
    // 拆任务时提的：不补就回到拆任务，按现有的拆
    let stage = prereq_stage(app, project, id)?;
    app.append_event("prereq_declined", Some(&project.id), json!({"requirement": id, "stage": stage}))?;
    set_status(&worktree, id, if stage == "split" { SPLIT } else { DESIGN }).await
}

/// 实施中架构师说不改架构就得改设计：人确认后退回设计。去掉批准、删掉任务清单（git 历史里有），
/// 分支上已有的实现保留；之后设计、用例和测试、批准、拆任务、核对重走一遍。
pub async fn reopen_design(app: &mut AppData, project: &Project, id: &str) -> Result<()> {
    let work = crate::implement::Work::open(app, project, id).await?;
    let requirement = work.requirement()?;
    if requirement.status != BUILDING {
        bail!("现在的状态是“{}”，只有实施中才能退回设计", requirement.status);
    }
    let repo = Repo::open(&work.worktree)?;
    // 阻塞的任务（要改架构、测试有误或其他原因，评估后人选了改设计），或旧版留下的“不改架构就要改设计”。
    // 带给架构师的原因：有评估用评估，没有用阻塞原因
    let Some((task, reason)) = repo.tasks(id)?.into_iter().find_map(|t| {
        let blocked = t.blocked.as_deref().filter(|_| t.state == TaskState::Blocked)?;
        if let Some(reason) = blocked.strip_prefix(crate::implement::REDESIGN_PREFIX) {
            return Some((t.id, reason.trim().to_string()));
        }
        let why = blocked.strip_prefix(ARCH_PREFIX).or_else(|| blocked.strip_prefix(crate::assess::TEST_DISPUTE_PREFIX)).unwrap_or(blocked).trim().to_string();
        let assessed = crate::assess::latest(app, project, id, Some(&t.id)).ok().flatten().filter(|a| a.error.is_empty()).map(|a| a.text);
        Some((t.id, assessed.unwrap_or(why)))
    }) else {
        bail!("没有阻塞的任务，不用退回设计");
    };
    back_to_design(app, project, &work, &requirement, id, json!({"task": task, "reason": reason})).await
}

/// 提出人改了需求：任务已经拆了、还没做完时随时可以退回设计（拆任务之前直接让架构师改，见 `revise`）。
/// 和上面的退回一样：去掉批准、删掉任务清单，分支上已有的实现保留。
pub async fn change_requirement(app: &mut AppData, project: &Project, id: &str, change: &str) -> Result<()> {
    if change.trim().is_empty() {
        bail!("请写下需求要改成什么");
    }
    let work = crate::implement::Work::open(app, project, id).await?;
    let requirement = work.requirement()?;
    if finished(&requirement.status) {
        bail!("这个需求{}，不能再改；在它的基础上开新需求", if requirement.status == DONE { "已经完成" } else { "不会再往下走" });
    }
    if Repo::open(&work.worktree)?.tasks(id)?.is_empty() {
        bail!("任务还没拆，直接在对话里说要改什么");
    }
    back_to_design(app, project, &work, &requirement, id, json!({"task": "", "reason": change.trim(), "by": "人"})).await
}

async fn back_to_design(app: &mut AppData, project: &Project, work: &crate::implement::Work<'_>, requirement: &Requirement, id: &str, mut record: serde_json::Value) -> Result<()> {
    ensure_clean(&work.worktree).await?;
    let text = std::fs::read_to_string(&requirement.path)?;
    let unapproved: String = text.split_inclusive('\n').filter(|l| !l.starts_with("批准：")).collect();
    std::fs::write(&requirement.path, unapproved)?;
    commit_file(&work.worktree, &requirement.path, &format!("需求 {id}：退回设计，取消批准")).await?;
    let file = requirement.path.file_name().context("需求文件名无效")?;
    let tasks = work.worktree.join("docs/任务").join(file);
    if tasks.is_file() {
        std::fs::remove_file(&tasks)?;
        commit_file(&work.worktree, &tasks, &format!("需求 {id}：退回设计，任务清单作废")).await?;
    }
    let commit = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
    record["requirement"] = json!(id);
    record["commit"] = json!(commit);
    app.append_event("design_reopened", Some(&project.id), record)?;
    set_status(&work.worktree, id, DESIGN).await
}

/// 最近一次退回设计的原因；没退回过是 None。
fn reopened(app: &AppData, project: &Project, id: &str) -> Result<Option<String>> {
    Ok(last_reopened(app, project, id)?.map(|data| data["reason"].as_str().unwrap_or_default().to_string()))
}

fn last_reopened(app: &AppData, project: &Project, id: &str) -> Result<Option<serde_json::Value>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .find(|e| e.kind == "design_reopened" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .map(|e| e.data))
}

/// 要先改架构：人不改，按现有的总体设计写。回到设计。
pub async fn decline_arch(app: &mut AppData, project: &Project, id: &str) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
    let status = Repo::open(&worktree)?.requirement(id)?.status;
    if status != CONFIRM_ARCH {
        bail!("现在的状态是“{status}”，没有要确认的架构");
    }
    app.append_event("arch_declined", Some(&project.id), json!({"requirement": id}))?;
    set_status(&worktree, id, DESIGN).await
}

/// 架构已经在架构会话里改好：把主分支并进需求分支，回到设计，让架构师按最新的总体设计重写。
pub async fn resume_after_arch(app: &mut AppData, project: &Project, id: &str) -> Result<()> {
    let work = crate::implement::Work::open(app, project, id).await?;
    let status = work.requirement_status()?;
    if status != CONFIRM_ARCH {
        bail!("现在的状态是“{status}”，没有要确认的架构");
    }
    crate::implement::sync_with_base(&work).await?;
    app.append_event("arch_resumed", Some(&project.id), json!({"requirement": id}))?;
    set_status(&work.worktree, id, DESIGN).await
}

/// 不拆：回到设计，让架构师按一个需求写。
pub async fn decline_split(app: &mut AppData, project: &Project, id: &str) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
    let status = Repo::open(&worktree)?.requirement(id)?.status;
    if status != CONFIRM_SPLIT {
        bail!("现在的状态是“{status}”，没有要确认的拆分");
    }
    app.append_event("split_declined", Some(&project.id), json!({"requirement": id}))?;
    set_status(&worktree, id, DESIGN).await
}

/// 人清掉了工作区里成批的缓存文件，见 [`clear_caches`]。
const CACHES_CLEARED: &str = "caches_cleared";

/// 一步走成了（停下过之后才记），见 [`record`]。
pub(crate) const FLOW_OK: &str = "flow_ok";

/// 最近一次停下的原因；之后又开始执行过、有一步走成了、或原因已经处理了就没有。
pub(crate) fn stopped_because(app: &AppData, project: &Project, id: &str) -> Result<Option<String>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .find(|e| matches!(e.kind.as_str(), "flow_failed" | "run_started" | FLOW_OK | STOP_RESOLVED))
        .filter(|e| e.kind == "flow_failed")
        .and_then(|e| e.data["error"].as_str().map(str::to_string)))
}

/// 清掉缓存之后还没再执行过：当时没提交的改动还留在工作区里。
pub(crate) fn just_cleared(app: &AppData, project: &Project, id: &str) -> Result<bool> {
    let events = app.events()?.events;
    let last = events.iter().rev().filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id).find(|e| matches!(e.kind.as_str(), CACHES_CLEARED | "run_started"));
    Ok(last.is_some_and(|e| e.kind == CACHES_CLEARED))
}

/// 要告诉下一次执行角色的原因：上一次交的东西哪里不合格。之后又有执行跑完就不再提。
fn rework_reason(app: &AppData, project: &Project, id: &str) -> Result<Option<String>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .filter(|e| e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id)
        .filter(|e| e.data["not_run"] != true)
        .find(|e| matches!(e.kind.as_str(), "flow_failed" | "run_finished" | CACHES_CLEARED))
        .and_then(|e| match e.kind.as_str() {
            "flow_failed" => e.data["error"].as_str().map(str::to_string),
            CACHES_CLEARED => {
                let dirs: Vec<&str> = e.data["dirs"].as_array().into_iter().flatten().filter_map(|d| d["dir"].as_str()).collect();
                Some(format!("你在工作区里留下了成批的缓存文件（{}），所以没有提交。它们已经清掉，你写好的内容都还在：确认内容完整就行，不用重写；再装依赖时把缓存放到工作区外面", dirs.join("、")))
            }
            _ => None,
        }))
}

/// 执行没跑起来或中途断了（暂停、额度到线、CLI 报错）。和角色交的东西无关，不用告诉角色。
#[derive(Debug)]
struct NotRun(anyhow::Error);

impl std::fmt::Display for NotRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for NotRun {}

/// 标明这个错误和角色交的东西无关（系统检查被停下等）。
pub(crate) fn not_run(e: anyhow::Error) -> anyhow::Error {
    NotRun(e).into()
}

/// 做当前这一步，然后停下等人点“继续”。失败的原因记进事件。
pub async fn advance<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let status = |app: &AppData| -> Result<String> { Ok(Repo::open(&current_dir(app.root(), project, id))?.requirement(id)?.status) };
        let deciding = status(app)? == CONFIRM_DECISIONS;
        drive(app, project, id, approver, observer).await?;
        // 刚定完：确认和“继续”是同一次点击，直接做下一步。又冒出新的要定的事就停住
        if deciding && status(app)? != CONFIRM_DECISIONS {
            drive(app, project, id, approver, observer).await?;
        }
        Ok(())
    }
    .await;
    record(app, project, id, result, observer)
}

/// 需求的设计全文；还没写是空。
fn design_text(worktree: &Path, requirement: &Requirement) -> Result<(PathBuf, String)> {
    let path = worktree.join(design_path(requirement)?);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    Ok((path, text))
}

/// 停下来等提出人定。`back`：定完从哪一步接着走。
async fn ask(app: &mut AppData, project: &Project, id: &str, worktree: &Path, from: &str, back: &str) -> Result<()> {
    app.append_event("decisions_asked", Some(&project.id), json!({"requirement": id, "from": from, "back": back}))?;
    set_status(worktree, id, CONFIRM_DECISIONS).await
}

/// 角色中途提出要定的事：写进设计，停下来问。
async fn raise(app: &mut AppData, project: &Project, id: &str, worktree: &Path, more: &Decisions, from: &str) -> Result<()> {
    let (path, text) = design_text(worktree, &Repo::open(worktree)?.requirement(id)?)?;
    std::fs::write(&path, decisions::add(&text, more))?;
    commit_file(worktree, &path, &format!("需求 {id}：{from}时提出要定的事")).await?;
    ask(app, project, id, worktree, from, from).await
}

/// 架构师改过设计之后：保住提出人定过的，格式不对的退回去改。返回设计里要定的事。
#[allow(clippy::too_many_arguments)]
async fn settle<A: Approver>(app: &mut AppData, project: &Project, id: &str, worktree: &Path, before: &str, approver: &A, observer: &dyn Observer) -> Result<Decisions> {
    let mut before = before.to_string();
    for attempt in 0..CASE_ATTEMPTS {
        let (path, after) = design_text(worktree, &Repo::open(worktree)?.requirement(id)?)?;
        let after = match decisions::protect(&before, &after) {
            Some(fixed) => {
                std::fs::write(&path, &fixed)?;
                commit_file(worktree, &path, &format!("需求 {id}：恢复提出人定过的事")).await?;
                fixed
            }
            None => after,
        };
        let (found, problems) = decisions::parse(&after);
        if problems.is_empty() {
            return Ok(found);
        }
        let list = problems.join("\n- ");
        if attempt + 1 == CASE_ATTEMPTS {
            bail!("设计里“待提出人决定”一节的格式改了 {CASE_ATTEMPTS} 次仍不对：\n- {list}");
        }
        let instruction = format!("设计里要提出人定的事格式不对，系统没法逐条问他，请只改这一处：\n- {list}\n\n写在设计的 `{}` 一节。{}", decisions::HEADING, decisions::format_rule());
        let out = step(app, project, id, Role::Architect, &instruction, "revise", approver, observer).await?;
        ensure_committed(&out, Role::Architect)?;
        before = after;
    }
    unreachable!("上面不是返回就是报错")
}

/// 提出人在卡片上逐条定完：写进设计。之后由 [`advance`] 带着决定接着走。
pub async fn decide(app: &mut AppData, project: &Project, id: &str, answers: &BTreeMap<String, Answer>, defaults: &str) -> Result<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
    let requirement = Repo::open(&worktree)?.requirement(id)?;
    if requirement.status != CONFIRM_DECISIONS {
        bail!("现在的状态是“{}”，没有要你定的事", requirement.status);
    }
    ensure_clean(&worktree).await?;
    let (path, text) = design_text(&worktree, &requirement)?;
    let today = std::process::Command::new("date").arg("+%F").output()?;
    let (out, made) = decisions::decide(&text, answers, defaults, String::from_utf8_lossy(&today.stdout).trim())?;
    std::fs::write(&path, &out)?;
    commit_file(&worktree, &path, &format!("需求 {id}：提出人定了 {}", made.join("、"))).await?;
    // 设计是按推荐写的：选了别的、自己写了，或者是别的步骤提出来的，要先改设计
    let from_design = last_event(app, project, id, "decisions_asked")?.is_none_or(|e| e.data["from"] == DESIGN);
    let found = decisions::parse(&out).0;
    let mine: Vec<_> = found.items.iter().filter(|i| made.contains(&i.id)).collect();
    let as_written = |i: &decisions::Item| {
        let answer = answers.get(&i.id);
        from_design && answer.is_some_and(|a| a.text.trim().is_empty() && i.choices.iter().any(|c| c.recommended && c.key == a.choice))
    };
    let in_design: Vec<&str> = mine.iter().filter(|i| i.touches("设计") && !as_written(i)).map(|i| i.id.as_str()).collect();
    let in_cases = mine.iter().any(|i| i.touches("用例"));
    app.append_event("decisions_made", Some(&project.id), json!({"requirement": id, "made": made, "design": in_design, "cases": in_cases, "commit": git(&worktree, &["rev-parse", "HEAD"]).await?}))
}

fn last_event(app: &AppData, project: &Project, id: &str, kind: &str) -> Result<Option<crewforge_store::app::Event>> {
    Ok(app.events()?.events.into_iter().rev().find(|e| e.kind == kind && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id))
}

/// 用例文件里一条用例的全文；没有是 None。
fn case_block(text: &str, id: &str) -> Option<String> {
    let mut lines = text.lines().skip_while(|l| l.strip_prefix("## ").and_then(|t| t.split_whitespace().next()) != Some(id));
    let head = lines.next()?;
    Some([head].into_iter().chain(lines.take_while(|l| !l.starts_with("## "))).collect::<Vec<_>>().join("\n").trim_end().to_string())
}

/// 系统核对测试的回报：影响用例的每条决定都有回报，说改了的地方在作出决定之后确实变了，没留下“还没定”的字样。
/// 只看得出改没改，改得对不对由三方核对看。返回问题。
async fn unproven(app: &AppData, project: &Project, id: &str, worktree: &Path, ids: &[String], reports: &BTreeMap<String, decisions::Report>) -> Result<Vec<String>> {
    use decisions::Report;
    let mut problems = Vec::new();
    let made: Vec<_> = app.events()?.events.into_iter().filter(|e| e.kind == "decisions_made" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id).collect();
    let now: Vec<(String, String)> = markdown_in(worktree, "docs/用例").iter().filter_map(|p| Some((p.file_name()?.to_string_lossy().into_owned(), std::fs::read_to_string(p).ok()?))).collect();
    let mut looked: Vec<String> = Vec::new();
    for d in ids {
        let places = match reports.get(d) {
            None => {
                problems.push(format!("{d} 没有回报"));
                continue;
            }
            Some(Report::Same(why)) => {
                if why.is_empty() {
                    problems.push(format!("{d} 写了不用改，没写原因"));
                }
                continue;
            }
            Some(Report::Changed(places)) if places.is_empty() => {
                problems.push(format!("{d} 写了已改，没列出改在哪几条用例"));
                continue;
            }
            Some(Report::Changed(places)) => places,
        };
        // 决定那次提交之后才算；同一编号只定一次
        let since = made.iter().rev().find(|e| e.data["made"].as_array().is_some_and(|m| m.iter().any(|v| v == d.as_str()))).and_then(|e| e.data["commit"].as_str());
        let Some(since) = since else { continue };
        for place in places {
            let whole = place.ends_with(".md");
            let Some((file, block)) = now.iter().find_map(|(file, text)| if whole { (file == place).then(|| (file, text.clone())) } else { case_block(text, place).map(|b| (file, b)) }) else {
                problems.push(format!("{d}：docs/用例/ 里没有 {place}"));
                continue;
            };
            let old = git(worktree, &["show", &format!("{since}:docs/用例/{file}")]).await.unwrap_or_default();
            let old = if whole { Some(old.trim_end().to_string()) } else { case_block(&old, place) };
            if old.as_deref() == Some(block.trim_end()) {
                problems.push(format!("{d}：{place} 在提出人决定之后没有改过"));
            }
            looked.extend(block.lines().filter(|l| decisions::leftover(l)).map(|l| l.trim().to_string()));
        }
    }
    // 这个需求新写进去的内容里也不能有；别人以前留下的不归它管
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let diff = git(worktree, &["diff", "-U0", &format!("{base}...HEAD"), "--", "docs/用例"]).await?;
    looked.extend(diff.lines().filter(|l| !l.starts_with("+++")).filter_map(|l| l.strip_prefix('+')).filter(|l| decisions::leftover(l)).map(|l| l.trim().to_string()));
    looked.sort();
    looked.dedup();
    problems.extend(looked.iter().map(|l| format!("用例里还留着没定的字样：{}", l.chars().take(80).collect::<String>())));
    Ok(problems)
}

/// 提出人定过的，给实施阶段改用例和测试的角色看；没有是空。
pub(crate) fn decisions_told(worktree: &Path, id: &str) -> Result<String> {
    Ok(decisions::parse(&design_text(worktree, &Repo::open(worktree)?.requirement(id)?)?.1).0.told())
}

/// 合并前的关口：要定的都定了，影响用例的都落实了，三方核对逐条确认过（或你看过核对意见决定不改）。返回缺什么。
pub(crate) fn decisions_gap(app: &AppData, project: &Project, worktree: &Path, id: &str) -> Result<Option<String>> {
    let requirement = Repo::open(worktree)?.requirement(id)?;
    let found = decisions::parse(&design_text(worktree, &requirement)?.1).0;
    if found.pending() {
        return Ok(Some("设计里还有要你定的事没定".into()));
    }
    // 骨架需求没有用例和三方核对
    let decided = found.decided();
    if requirement.level == ARCH_LEVEL || decided.is_empty() {
        return Ok(None);
    }
    let unsettled = found.unsettled();
    if !unsettled.is_empty() {
        return Ok(Some(format!("你定过的 {} 还没有落实到用例里", unsettled.join("、"))));
    }
    let checked = last_event(app, project, id, "check")?;
    let accepted = last_event(app, project, id, "check_accepted")?.is_some_and(|e| checked.as_ref().is_some_and(|c| e.at >= c.at));
    let missing: Vec<String> = decided.into_iter().filter(|d| !checked.as_ref().is_some_and(|c| c.data["decisions"][d.as_str()] == true)).collect();
    Ok((!accepted && !missing.is_empty()).then(|| format!("你定过的 {} 还没有经三方核对确认落实", missing.join("、"))))
}

/// 写给角色的：提出人定过什么，中途发现新的怎么提。
fn decided_rule(found: &Decisions) -> String {
    let told = found.told();
    let known = if told.is_empty() { String::new() } else { format!("\n\n提出人已经定了下面这些，必须照做，不要再问：\n{told}") };
    format!(
        "{known}\n\n如果发现还有必须由提出人定的事（业务规则有两种读法、和现状不一致该改哪边等），不要自己定了往下写，也不要只在回复里提一句：什么文件都不要改，回复第一行写“{}”，后面列出来。{}",
        decisions::RAISE,
        decisions::format_rule()
    )
}

/// 按人的意见让架构师或测试修改。拆任务之前可用；拆完任务后在核对阶段也可用，改完回到“核对”再核对一轮。
pub async fn revise<A: Approver>(
    app: &mut AppData,
    project: &Project,
    id: &str,
    role: Role,
    comment: &str,
    approver: &A,
    observer: &dyn Observer,
) -> Result<()> {
    let result = async {
        if role == Role::Developer {
            bail!("这里只能让架构师或测试修改");
        }
        let (worktree, _) = prepare_worktree(app.root(), &project.path, id).await?;
        let repo = Repo::open(&worktree)?;
        let status = repo.requirement(id)?.status;
        let checking = [CHECK, CHECK_ISSUES].contains(&status.as_str());
        let deciding = status == CONFIRM_DECISIONS;
        if !checking && !deciding && (![DESIGN, CASES, LEGACY_REVIEW, SPLIT, LEGACY_APPROVAL].contains(&status.as_str()) || !repo.tasks(id)?.is_empty()) {
            bail!("现在的状态是“{status}”，拆任务之后只有核对时能在这里修改设计、任务、用例和测试");
        }
        let design = design_path(&repo.requirement(id)?)?;
        let mut instruction = format!("需求提出人的意见：\n{comment}\n\n按意见修改你负责的文档（测试角色还包括按用例写的测试），并说明改了什么。这个需求的设计是 {design}。不要改状态。\n\n{INTEGRATION_RULE}");
        if checking {
            let file = repo.requirement(id)?.path.file_name().context("需求文件名无效")?.to_string_lossy().into_owned();
            instruction.push_str(&format!("\n\n任务已经拆好（docs/任务/{file}）。改了设计或用例时，架构师要同时改任务清单（格式不变，每个用例至少被一个任务覆盖）。"));
            let issues: Vec<String> = latest_checks(app, project, id)?.into_iter().filter(|c| !c.ok).map(|c| format!("【{}】\n{}", c.role, c.text)).collect();
            if !issues.is_empty() {
                instruction.push_str(&format!("\n\n三方核对提出的问题（供参考，以提出人的意见为准）：\n{}", issues.join("\n\n")));
            }
        }
        let (_, before) = design_text(&worktree, &repo.requirement(id)?)?;
        let known = decisions::parse(&before).0.told();
        if !known.is_empty() {
            instruction.push_str(&format!("\n\n提出人之前定过的（这次的意见和它们冲突时以这次为准，但不要改设计里“决定”那一行）：\n{known}"));
        }
        if role == Role::Architect {
            instruction.push_str(&format!("\n\n改的时候发现还要提出人定的事，写进设计的 `{}` 一节，不要写进任务清单。{}", decisions::HEADING, decisions::format_rule()));
        }
        let out = step(app, project, id, role, &instruction, "revise", approver, observer).await?;
        ensure_committed(&out, role)?;
        if role == Role::Architect && !before.is_empty() {
            let pending = settle(app, project, id, &worktree, &before, approver, observer).await?.pending();
            // 写设计那一步自己会问；已经停在这里的不用再停一次
            if pending && !deciding && status != DESIGN {
                let back = if status == CASES { CASES } else { SPLIT };
                return ask(app, project, id, &worktree, &status, back).await;
            }
        }
        if status != DESIGN {
            record_changes(project, &worktree, id).await?;
        }
        // 写完测试之后测试又改了：以改后的为准，实现时不能再改
        if role == Role::Tester && status != DESIGN && status != CASES {
            let commit = git(&worktree, &["rev-parse", "HEAD"]).await?;
            app.append_event("tests_ready", Some(&project.id), json!({"requirement": id, "commit": commit, "by": "revise"}))?;
        }
        if checking {
            set_status(&worktree, id, CHECK).await?;
        }
        Ok(())
    }
    .await;
    record(app, project, id, result, observer)
}

/// 这个需求有没有用例（文件头记了，或用例的“需求”里写着它）。
fn has_cases(repo: &Repo, requirement: &Requirement, id: &str) -> bool {
    !requirement.cases.is_empty() || repo.cases().is_ok_and(|all| all.iter().any(|c| c.requirements.iter().any(|r| r == id)))
}

/// 挡住这个需求文档检查的别的需求：它的文档引用了主分支上还没有的用例。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Blocker {
    pub id: String,
    pub name: String,
    pub cases: Vec<String>,
}

/// 从停下的原因里找出：哪些别的需求文档引用了不存在的用例（check_links 的“引用的用例不存在”）。
fn blockers(error: &str, id: &str, all: &[Requirement]) -> Vec<Blocker> {
    let mut found: Vec<Blocker> = Vec::new();
    for line in error.lines().filter(|l| l.contains("引用的用例不存在")) {
        let Some(rest) = line.split("docs/需求/").nth(1) else { continue };
        let number: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if number.is_empty() || number == id {
            continue;
        }
        let Some(r) = all.iter().find(|r| r.id == number) else { continue };
        let cases = case_refs(line.rsplit(['：', ':']).next().unwrap_or(""));
        match found.iter_mut().find(|b| b.id == number) {
            Some(b) => {
                for c in cases {
                    if !b.cases.contains(&c) {
                        b.cases.push(c);
                    }
                }
            }
            None => found.push(Blocker { id: number, name: r.name.clone(), cases }),
        }
    }
    found
}

/// 文字里的用例编号都去掉“C-”前缀（C-功能-029 → 功能-029）：意思不变，检查脚本不再把它当引用。
fn without_case_ids(text: &str) -> String {
    case_refs(text).iter().fold(text.to_string(), |t, c| t.replace(c.as_str(), &c[2..]))
}

/// 停下的原因已经处理（比如挡住检查的引用已经改掉）：不再显示，点继续重试。
pub(crate) const STOP_RESOLVED: &str = "stop_resolved";

/// 把这些需求在主分支上的文档里、主分支上还没有的用例编号去掉“C-”前缀（C-功能-029 → 功能-029），各提交一次。
/// 需求本身（状态、目标的意思）不变；被挡住的需求 `blocked` 的停下原因记为已处理，下次检查前会把主分支并进来。返回改了的需求。
pub async fn fix_case_refs(app: &mut AppData, project: &Project, blocked: &str, ids: &[String]) -> Result<Vec<String>> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    ensure_clean(&project.path).await?;
    let repo = Repo::open(&project.path)?;
    let known: Vec<String> = repo.cases().unwrap_or_default().into_iter().map(|c| c.id).collect();
    let mut changed = Vec::new();
    for id in ids {
        let text = std::fs::read_to_string(repo.requirement(id)?.path)?;
        let missing: Vec<String> = case_refs(&text).into_iter().filter(|c| !known.contains(c)).collect();
        if missing.is_empty() {
            continue;
        }
        let path = repo.rewrite_requirement(id, |text| missing.iter().fold(text.to_string(), |t, c| t.replace(c.as_str(), &c[2..])))?;
        commit_file(&project.path, &path, &format!("需求 {id}：去掉主分支上还没有的用例编号 {}", missing.join("、"))).await?;
        changed.push(id.clone());
    }
    // 这些需求的文档里已经没有挡路的引用（这次改掉的，或之前已经改过的）：停下的原因处理完了
    app.append_event(STOP_RESOLVED, Some(&project.id), json!({"requirement": blocked, "fixed": ids}))?;
    Ok(changed)
}

/// 文档检查没通过：每行一个问题（“✗ 路径:行 说明”）。单独成类型，执行的地方能认出它（比如问题出在别的需求文件上时自动整理需求）。
#[derive(Debug)]
pub struct StructureProblems {
    pub lines: Vec<String>,
}

impl std::fmt::Display for StructureProblems {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "文档之间的引用或格式有问题，不能继续：\n{}", self.lines.join("\n"))
    }
}

impl std::error::Error for StructureProblems {}

impl StructureProblems {
    /// 有问题出在别的需求文件（docs/需求/ 下编号不是 `id` 的）上：多半是那个需求建错了，该让架构师整理。
    pub fn in_other_requirements(&self, id: &str) -> bool {
        self.lines.iter().any(|l| {
            l.split("docs/需求/").nth(1).is_some_and(|rest| {
                let number: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                !number.is_empty() && number != id
            })
        })
    }
}

#[cfg(test)]
mod structure_tests {
    use super::{StructureProblems, case_refs};

    #[test]
    fn 认出用例编号() {
        assert_eq!(case_refs("013-1 核对（C-小镇迷宫-029）和 C-小镇迷宫-028、C-退款-0011"), ["C-小镇迷宫-029", "C-小镇迷宫-028", "C-退款-0011"]);
        assert_eq!(case_refs("ABC-退款-001 不算，小镇迷宫 029 不算，C-退款-01 不够三位"), Vec::<String>::new());
        assert_eq!(case_refs("C-a-b-001x"), ["C-a-b-001"]);
    }

    #[test]
    fn 认出问题出在别的需求上() {
        let p = StructureProblems { lines: vec!["✗ docs/需求/017-009.md:9 引用的用例不存在：C-小镇迷宫-028".into()] };
        assert!(p.in_other_requirements("025"));
        assert!(!p.in_other_requirements("017"), "是自己的问题");
        let own = StructureProblems { lines: vec!["✗ docs/用例/小镇.md:3 用例编号 C-小镇-001 重复".into()] };
        assert!(!own.in_other_requirements("025"));
        assert!(p.to_string().starts_with("文档之间的引用或格式有问题，不能继续：\n✗ docs/需求/017"));
    }
}

/// 项目自己带的链接检查：用例、任务、设计、地图之间的引用和格式。没有这个脚本（很早的项目）就不查。
pub(crate) async fn check_structure(worktree: &Path) -> Result<()> {
    let script = crate::standards::check_script(worktree, "check_links.py");
    if !script.is_file() {
        return Ok(());
    }
    let out = tokio::process::Command::new("python3").arg("-B").arg(&script).current_dir(worktree).output().await.context("无法运行 check_links.py")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        let lines: Vec<String> = text.lines().filter(|l| l.contains('✗')).map(|l| l.trim().to_string()).collect();
        if lines.is_empty() {
            bail!("文档之间的引用或格式有问题，不能继续：\n{text}");
        }
        return Err(StructureProblems { lines }.into());
    }
    Ok(())
}

/// 每次只做当前状态对应的一步，做完停下；下一步由人点“继续”触发。
async fn drive<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let (worktree, branch) = prepare_worktree(app.root(), &project.path, id).await?;
    let repo = Repo::open(&worktree)?;
    let mut requirement = repo.requirement(id)?;
    // 旧流程留下的状态：待批准 = 设计、复核、用例都做完了，对应现在的“拆任务”；
    // 复核这一步已经去掉：有用例的直接到拆任务，没有用例的（更早的顺序是先复核后写用例）先去写用例和测试
    if requirement.status == LEGACY_APPROVAL || requirement.status == LEGACY_REVIEW {
        let next = if requirement.status == LEGACY_REVIEW && !has_cases(&repo, &requirement, id) { CASES } else { SPLIT };
        set_status(&worktree, id, next).await?;
        requirement = repo.requirement(id)?;
    }
    // 依赖的需求没完成就不往下走（人手写的“依赖需求”也一样）
    let waiting = unmet(&project.path, &requirement)?;
    if !waiting.is_empty() {
        bail!("要等前置需求 {} 完成（合并进主分支）才能继续", waiting.join("、"));
    }
    match requirement.status.as_str() {
        // 一般在前置结束时已经自动回到设计（`release_waiting`）；那时没改成的、以前就停在这里的，点继续走这里
        WAITING => prereq_done(app, project, &worktree, &requirement).await?,
        CONFIRM_DECISIONS => {
            let (_, before) = design_text(&worktree, &requirement)?;
            if decisions::parse(&before).0.pending() {
                bail!("还有要你定的事，先在卡片里逐条定完");
            }
            let asked = last_event(app, project, id, "decisions_asked")?;
            let made = last_event(app, project, id, "decisions_made")?;
            let applied = last_event(app, project, id, "decisions_in_design")?.map_or(0, |e| e.at);
            let back = asked.as_ref().and_then(|e| e.data["back"].as_str()).unwrap_or(CASES).to_string();
            let in_design: Vec<String> = made.iter().filter(|e| e.at >= applied).flat_map(|e| e.data["design"].as_array().cloned().unwrap_or_default()).filter_map(|v| v.as_str().map(str::to_string)).collect();
            if !in_design.is_empty() {
                let design = design_path(&requirement)?;
                let instruction = format!("提出人定了 {}，和设计 {design} 现在写的不一样，或者设计里还没写到。按决定改设计，只改受影响的地方，不改用例和代码，不拆任务，不改状态。{}", in_design.join("、"), decided_rule(&decisions::parse(&before).0));
                let out = step(app, project, id, Role::Architect, &instruction, "revise", approver, observer).await?;
                ensure_committed(&out, Role::Architect)?;
                let more = match decisions::raised(&out.result.text) {
                    Some(Ok(more)) => Some(more),
                    Some(Err(problems)) => bail!("架构师提出了要你定的事，但格式不对，点继续让它重写：\n- {}", problems.join("\n- ")),
                    None => None,
                };
                let found = settle(app, project, id, &worktree, &before, approver, observer).await?;
                app.append_event("decisions_in_design", Some(&project.id), json!({"requirement": id}))?;
                if let Some(more) = more {
                    let (path, text) = design_text(&worktree, &requirement)?;
                    std::fs::write(&path, decisions::add(&text, &more))?;
                    commit_file(&worktree, &path, &format!("需求 {id}：改设计时提出要定的事")).await?;
                    // 设计里还没写到它们，定完要再改一次设计
                    app.append_event("decisions_asked", Some(&project.id), json!({"requirement": id, "from": "改设计", "back": back}))?;
                    return Ok(());
                }
                if found.pending() {
                    app.append_event("decisions_asked", Some(&project.id), json!({"requirement": id, "from": DESIGN, "back": back}))?;
                    return Ok(());
                }
            }
            // 影响用例的先回去改用例，再从原来那一步接着走
            let cases = requirement.level != ARCH_LEVEL && made.is_some_and(|e| e.data["cases"] == true);
            set_status(&worktree, id, if cases { CASES } else { &back }).await?;
        }
        DESIGN => {
            // 前置的代码和设计在主分支上：先并进来，架构师才能对照实际交付写
            if !requirement.depends.is_empty() {
                crate::implement::sync_with_base(&crate::implement::Work::open(app, project, id).await?).await?;
            }
            let design = design_path(&requirement)?;
            let (_, before) = design_text(&worktree, &requirement)?;
            let scaffold = requirement.level == ARCH_LEVEL;
            let mut instruction = if scaffold {
                format!("整理这个需求并写设计。这是搭项目骨架的需求，需求和它的任务都由你（架构师）来做。依据是总体设计（docs/技术设计/总体设计.md，已经定好，不要改它）。需求文件只写业务：把“目标”“不做”“停止条件”（怎样算验收通过）补清楚，不写技术内容。再写这个需求唯一的设计 {design}：要建哪些目录、模块和配置，构建、运行、测试的命令，测试框架和测试门禁怎么接（scripts/check、quality-gates.json、knowledge-map.json），怎么验证骨架可用。这一步不改 docs/技术设计/ 和地图，不写代码，不拆任务，不改状态。")
            } else {
                format!("整理这个需求。需求文件只写业务：把“目标”“不做”“停止条件”（怎样算验收通过）补清楚，不写技术内容。再写这个需求唯一的设计 {design}：这次要怎么改（涉及的模块、接口、数据和流程，怎么验证）。这一步不改 docs/技术设计/ 和地图（做完需求后才更新），不写用例和代码，不拆任务，不改状态。\n\n{INTEGRATION_RULE}")
            };
            let told = decisions::parse(&before).0.told();
            instruction.push_str(&format!(
                "\n\n需求里没说清、和现状不一致、有两种以上读法的地方，要由提出人定：写进设计的 `{}` 一节，写用例之前系统会逐条问他，所以现在就要找全，不要留到后面。设计正文先按你推荐的写。没有要定的就不写这一节。{}",
                decisions::HEADING,
                decisions::format_rule()
            ));
            if !told.is_empty() {
                instruction.push_str(&format!("\n\n提出人已经定了下面这些，必须照做，不要再问：\n{told}"));
            }
            let declined = app.events()?.events.iter().any(|e| e.kind == "split_declined" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id);
            let arch_declined = app.events()?.events.iter().any(|e| e.kind == "arch_declined" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id);
            let back = last_reopened(app, project, id)?;
            // 人改的需求可能要改架构，照常判断；评估退回的是人已经选了不改架构
            let changed = back.as_ref().is_some_and(|data| data["by"] == "人");
            let reopened = back.filter(|_| !changed).map(|data| data["reason"].as_str().unwrap_or_default().to_string());
            if changed {
                let what = self::reopened(app, project, id)?.unwrap_or_default();
                instruction.push_str(&format!("\n\n提出人改了需求，内容如下，以它为准：\n{what}\n按它更新需求文件（目标、不做、停止条件）和设计 {design}，写清楚改了什么。分支上已经有改之前的一部分实现（看代码），能用的保留。"));
            }
            if let Some(reason) = &reopened {
                instruction.push_str(&format!("\n\n这个需求在实施时退回了设计，原因（架构师的评估）：\n{reason}\n按现有的总体设计修改设计 {design}，写清楚改了什么。分支上已经有退回前的一部分实现（看代码），能用的保留，设计按需要改。"));
            }
            if !scaffold {
                if arch_declined || reopened.is_some() {
                    instruction.push_str("\n\n提出人已经决定不改架构，按现有的总体设计写，不要再提需要改架构。");
                    let (reason, by, _) = arch_needed(app, project, id)?;
                    if by == Role::Tester.name() {
                        instruction.push_str(&format!("测试写用例时提出要改架构：{reason}\n请按现有的总体设计修改设计 {design}，让它不需要改架构，并写清楚这一点改成怎么做。"));
                        if let Some(assessment) = crate::assess::latest(app, project, id, None)?.filter(|a| arch_declined && a.error.is_empty()) {
                            instruction.push_str(&format!("\n你之前对这个提案的评估：\n{}\n提出人选了改设计，按评估里的方案改（和现在的情况对不上的地方以实际为准）。", assessment.text));
                        }
                    }
                } else {
                    instruction.push_str(&format!("\n\n另外，如果这个需求需要改项目的总体设计（技术栈、版本、框架、基础设施、总体架构，见 docs/技术设计/总体设计.md），也是什么文件都不要改，回复第一行写“{ARCH_PREFIX}”，之后写要改什么、为什么。总体设计只有架构会话能改，不能在这里改。"));
                }
            }
            if !requirement.depends.is_empty() {
                instruction.push_str(&format!("\n\n这个需求依赖的需求 {} 已经完成并合进主分支。先对照它们实际交付了什么（看代码和它们的设计 docs/设计/、现行设计 docs/技术设计/），设计里对它们的假设要核对：和实际不一致的，改设计或在“需求里没说清”里列出来，不要照原来的假设写。", requirement.depends.join("、")));
            }
            let prereq_declined = app.events()?.events.iter().any(|e| e.kind == "prereq_declined" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id);
            if !scaffold {
                if prereq_declined {
                    instruction.push_str("\n\n提出人已经决定不补前置，按现有的写，不要再提缺前置需求。");
                } else {
                    instruction.push_str(&format!("\n\n再判断一件事：这个需求用到的能力（别的功能、平台、接口），如果别的需求还没有做出来，也不在这个需求的范围里，就是缺前置需求（先看 docs/需求/ 和主分支上的代码确认，已经有或已有需求会做的不算缺）。缺的话什么文件都不要改，回复第一行写“{PREREQ_PREFIX}”，之后每个前置需求单独一行，写成“- 名称：业务目标”（一个也可以），名单紧接在第一行下面；名单写完空一行再写说明，说明里不要用“- ”开头的行。名称和目标里不要写用例编号（C-功能-001 这种），要提就写成“功能 001”：需求文件写在主分支上，那时用例还不在主分支上，写了会挡住所有需求的文档检查。"));
                }
            }
            if scaffold {
                // 骨架不拆
            } else if declined {
                instruction.push_str("\n\n提出人已经决定按一个需求写，不要再建议拆分。");
            } else {
                instruction.push_str(&format!("\n\n动笔前先判断：这个需求里如果有两件可以各自单独上线的事，就什么文件都不要改，回复第一行写“{SPLIT_PREFIX}”，之后每个建议的需求单独一行，写成“- 名称：业务目标”，名单紧接在第一行下面；名单写完空一行再写说明，说明里不要用“- ”开头的行。名称和目标里不要写用例编号（C-功能-001 这种），要提就写成“功能 001”：需求文件写在主分支上，那时用例还不在主分支上，写了会挡住所有需求的文档检查。只是涉及多个模块不算。"));
            }
            let out = step(app, project, id, Role::Architect, &instruction, "design", approver, observer).await?;
            ensure_committed(&out, Role::Architect)?;
            if !scaffold && out.result.text.trim_start().starts_with(ARCH_PREFIX) {
                let reason = out.result.text.trim_start().trim_start_matches(ARCH_PREFIX).trim().to_string();
                app.append_event("arch_needed", Some(&project.id), json!({"requirement": id, "reason": reason, "by": Role::Architect.name()}))?;
                set_status(&worktree, id, CONFIRM_ARCH).await?;
            } else if !scaffold && !prereq_declined && out.result.text.trim_start().starts_with(PREREQ_PREFIX) {
                let items = parse_prerequisites(&out.result.text, &list(app.root(), project)?, id);
                if items.is_empty() {
                    bail!("架构师说缺前置需求，但没有按“- 名称：目标”列出。它的回复：{}", out.result.text);
                }
                app.append_event("prereq_suggested", Some(&project.id), json!({"requirement": id, "items": items, "text": out.result.text}))?;
                set_status(&worktree, id, CONFIRM_PREREQ).await?;
            } else if !scaffold && !declined && out.result.text.trim_start().starts_with(SPLIT_PREFIX) {
                let items = parse_proposals(&out.result.text);
                if items.len() < 2 {
                    bail!("架构师建议拆需求，但没有按“- 名称：目标”列出至少两个。它的回复：{}", out.result.text);
                }
                app.append_event("split_suggested", Some(&project.id), json!({"requirement": id, "items": items, "text": out.result.text}))?;
                set_status(&worktree, id, CONFIRM_SPLIT).await?;
            } else {
                ensure_one_design(app, project, id, &branch, &design, &out).await?;
                let found = settle(app, project, id, &worktree, &before, approver, observer).await?;
                if scaffold {
                    // 需求和任务都是架构师的：不写用例和测试，不经三方核对，设计写完直接等“继续”去拆任务
                    record_changes(project, &worktree, id).await?;
                }
                let next = if scaffold { SPLIT } else { CASES };
                if found.pending() {
                    ask(app, project, id, &worktree, DESIGN, next).await?;
                } else if scaffold {
                    set_status(&worktree, id, SPLIT).await?;
                } else {
                    set_status(&worktree, id, CASES).await?;
                }
            }
        }
        CASES => {
            let design = design_path(&requirement)?;
            let mut instruction = format!(
                "按需求和它的设计 {design}，做两件事：\n\
                 1. 在 docs/用例/ 下写或修改用例（业务规则），每条的“需求”写 {id}。写不出用例的地方说明原因。\n\
                 2. 给类型是“单元”的自动验证用例写单元测试（单元门禁的命令里跑），测试名或描述里带用例编号。实现还不存在，现在运行测试应当失败。\
                 类型是“集成”的用例只写用例文档，不写测试代码：集成测试由 AI 测试员对照用例操作真实的产品来测；要人工验证的用例也不用写测试。\
                 如果因为缺少函数或类型而编译不过，可以加最小的空实现让它能编译（不写任何业务逻辑）。不要实现功能。\n\n\
                 如果按这个设计写用例和测试，发现要改项目的总体设计（技术栈、版本、框架、基础设施、总体架构，见 docs/技术设计/总体设计.md），什么文件都不要改，回复第一行写“{ARCH_PREFIX}”，之后写要改什么、为什么。总体设计只有架构会话能改。"
            );
            // 退回过设计：分支上已经有实现，测试现在通过也算合格
            let reopened = reopened(app, project, id)?.is_some();
            if reopened {
                instruction.push_str("\n\n这个需求退回过设计，设计改了。分支上已经有一部分实现，按改后的设计修改用例和测试；测试现在就通过也可以，不用为了失败而写。");
            }
            let found = decisions::parse(&design_text(&worktree, &requirement)?.1).0;
            if !found.told().is_empty() {
                instruction.push_str("\n\n提出人定过的事见下面。影响用例的每一条都要写进对应的用例（已经写过的用例按决定改）；用例里不要留“待提出人定”之类的字样。");
            }
            // 之前落实过的不用再报；只查还没落实的
            let unsettled = found.unsettled();
            if !unsettled.is_empty() {
                instruction.push_str(&decisions::report_rule(&unsettled));
            }
            let mut reported = BTreeMap::new();
            instruction.push_str(&decided_rule(&found));
            let work = crate::implement::Work::open(app, project, id).await?;
            let mut reason = String::new();
            for _ in 0..CASE_ATTEMPTS {
                let out = step(app, project, id, Role::Tester, &instruction, "cases", approver, observer).await?;
                ensure_committed(&out, Role::Tester)?;
                // 要改架构：和写设计时一样停在待确认架构，改或不改都回到设计
                if let Some(reason) = out.result.text.trim_start().strip_prefix(ARCH_PREFIX) {
                    app.append_event("arch_needed", Some(&project.id), json!({"requirement": id, "reason": reason.trim(), "by": Role::Tester.name()}))?;
                    set_status(&worktree, id, CONFIRM_ARCH).await?;
                    observer.changed();
                    // 人决定之前先让架构师评估
                    let proposal = crate::assess::Proposal { id, task: None, by: Role::Tester, reason: reason.trim(), kind: crate::assess::Kind::Arch };
                    return crate::assess::run(app, project, &proposal, approver, observer).await;
                }
                match decisions::raised(&out.result.text) {
                    Some(Ok(more)) => {
                        raise(app, project, id, &worktree, &more, CASES).await?;
                        observer.changed();
                        return Ok(());
                    }
                    Some(Err(problems)) => {
                        reason = format!("提出了要提出人定的事，但格式不对：\n- {}", problems.join("\n- "));
                        instruction = format!("{reason}\n\n重新回复，第一行写“{}”。{}", decisions::RAISE, decisions::format_rule());
                        continue;
                    }
                    None => {}
                }
                ensure_branch_has(project, &branch, "docs/用例/", "测试没有写用例", &out).await?;
                // 补报时可以只报缺的那几条
                reported.extend(decisions::reports(&out.result.text));
                let missed = if unsettled.is_empty() { Vec::new() } else { unproven(app, project, id, &worktree, &unsettled, &reported).await? };
                if !missed.is_empty() {
                    reason = format!("提出人的决定没有全部落实到用例里：\n- {}", missed.join("\n- "));
                    instruction = format!("{reason}\n\n补上或改好，再重新回报。{}", decisions::report_rule(&unsettled));
                    continue;
                }
                let cases = crate::implement::unit_cases(&work, id)?;
                match crate::implement::check_red(&work, &cases, reopened, observer).await? {
                    None => {
                        reason.clear();
                        break;
                    }
                    Some(problem) => {
                        instruction = format!("系统检查没通过，请改：{problem}");
                        reason = problem;
                    }
                }
            }
            if !reason.is_empty() {
                bail!("用例和测试写了 {CASE_ATTEMPTS} 次仍不合格：{reason}");
            }
            if !unsettled.is_empty() {
                let (path, mut text) = design_text(&worktree, &requirement)?;
                for d in &unsettled {
                    let done = match reported.get(d) {
                        Some(decisions::Report::Changed(places)) => places.join("、"),
                        Some(decisions::Report::Same(why)) => format!("用例不用改：{why}"),
                        None => continue,
                    };
                    text = decisions::settled(&text, d, &done);
                }
                std::fs::write(&path, text)?;
                commit_file(&worktree, &path, &format!("需求 {id}：{} 已落实到用例", unsettled.join("、"))).await?;
            }
            record_changes(project, &worktree, id).await?;
            let commit = git(&worktree, &["rev-parse", "HEAD"]).await?;
            app.append_event("tests_ready", Some(&project.id), json!({"requirement": id, "commit": commit}))?;
            set_status(&worktree, id, SPLIT).await?;
        }
        SPLIT => {
            // 点“继续”走到这里，就是人通过了设计、用例和测试：记下批准，再拆任务。红着的测试不合进主分支，一直留在需求分支上
            ensure_clean(&worktree).await?;
            // 先并主分支：写设计之后别的需求可能已经合进去了，拆任务要看现在的代码（冲突时停下，列出文件）
            crate::implement::sync_with_base(&crate::implement::Work::open(app, project, id).await?).await?;
            check_structure(&worktree).await?;
            if !std::fs::read_to_string(&requirement.path)?.lines().any(|l| l.starts_with("批准：")) {
                let today = std::process::Command::new("date").arg("+%F").output()?;
                let text = std::fs::read_to_string(&requirement.path)?;
                std::fs::write(&requirement.path, with_approval(&text, String::from_utf8_lossy(&today.stdout).trim()))?;
                commit_file(&worktree, &requirement.path, &format!("需求 {id}：通过设计、用例和测试")).await?;
                app.append_event("requirement_approved", Some(&project.id), json!({"requirement": id}))?;
            }
            let uncovered = |repo: &Repo| -> Result<Option<String>> {
                let covered: Vec<String> = repo.tasks(id)?.into_iter().flat_map(|t| t.cases).collect();
                Ok(requirement.cases.iter().find(|c| !covered.contains(c)).cloned())
            };
            // 没有清单，或清单漏了用例（上次停在这里）：都交给架构师写或改，不能让“继续”原地打转
            let file = requirement.path.file_name().context("需求文件名无效")?.to_string_lossy().into_owned();
            // 要定的事写进清单就没人问了：必须提出来
            let tucked = || std::fs::read_to_string(worktree.join("docs/任务").join(&file)).is_ok_and(|t| t.lines().any(|l| l.trim_end() == DECISIONS));
            if repo.tasks(id)?.is_empty() || uncovered(&repo)?.is_some() || tucked() {
                let instruction = match uncovered(&repo)? {
                    Some(missing) if !repo.tasks(id)?.is_empty() => format!("设计、用例和测试已经通过，docs/任务/{file} 里的任务清单没有覆盖用例 {missing}。改这份清单（格式不变），把需求拆成任务，让每个用例至少被一个任务覆盖，括号里写上它。不要改设计、用例和测试。"),
                    _ => format!("设计、用例和测试已经通过。把需求拆成任务，写到 docs/任务/{file}。格式是：标题行下每个任务一行 `- [ ] {id}-1 标题（C-功能-001、C-功能-002） 依赖：{id}-2`，括号里是这个任务要让哪些用例通过（没有用例的需求，括号不写），没有依赖就不写“依赖”；最后加一节 `## 进度`（留空）。每个用例至少被一个任务覆盖。不要改设计、用例和测试。"),
                };
                let mut instruction = if reopened(app, project, id)?.is_some() {
                    format!("{instruction}\n\n这个需求退回过设计，分支上已经有退回前的一部分实现（看代码）。按改后的设计，只列还要做或要改的任务；已经做好、不用改的不要再列，但它的用例仍要写进某个任务的括号里（实现时确认它通过）。")
                } else {
                    instruction
                };
                instruction.push_str(&format!("\n\n{INTEGRATION_RULE}"));
                let (_, before) = design_text(&worktree, &requirement)?;
                instruction.push_str(&decided_rule(&decisions::parse(&before).0));
                instruction.push_str(&format!("任务清单里不要写 `{DECISIONS}`，写在那里没有人会问他。"));
                let all = list(app.root(), project)?;
                let declined_here = app.events()?.events.iter().any(|e| e.kind == "prereq_declined" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id && e.data["stage"] == "split");
                if declined_here {
                    instruction.push_str("\n\n提出人已经决定不补前置，按现有的拆任务，不要再提缺前置需求。");
                } else {
                    let others: Vec<String> = all.iter().filter(|s| s.id != id && !finished(&s.status)).map(|s| format!("- 需求 {} {}（{}）", s.id, s.name, s.status)).collect();
                    let others = if others.is_empty() { "（没有）".to_string() } else { others.join("\n") };
                    instruction.push_str(&format!(
                        "\n\n动笔前先核对前提：分支已经并进了主分支的最新代码，已完成的需求看 docs/需求/ 和代码。其他未完成的需求：\n{others}\n\
                         如果设计里写的前提（依赖的需求、停止条件）和现在的代码对不上，或者要做的事属于别的需求、不在这个需求的设计范围里，不要塞进任务清单，什么文件都不要改，回复第一行写“{PREREQ_PREFIX}”，之后每个前置单独一行：已有的需求写“- 需求 004”，要新建的写“- 名称：业务目标”，名单紧接在第一行下面；名单写完空一行再写说明，说明里不要用“- ”开头的行。名称和目标里不要写用例编号（C-功能-001 这种），要提就写成“功能 001”：需求文件写在主分支上，那时用例还不在主分支上，写了会挡住所有需求的文档检查。"
                    ));
                }
                let mut attempt = 0;
                let out = loop {
                    let out = step(app, project, id, Role::Architect, &instruction, "split", approver, observer).await?;
                    ensure_committed(&out, Role::Architect)?;
                    let wrong = match decisions::raised(&out.result.text) {
                        Some(Ok(more)) => {
                            settle(app, project, id, &worktree, &before, approver, observer).await?;
                            raise(app, project, id, &worktree, &more, SPLIT).await?;
                            observer.changed();
                            return Ok(());
                        }
                        Some(Err(problems)) => format!("提出了要提出人定的事，但格式不对：\n- {}", problems.join("\n- ")),
                        None if tucked() => format!("任务清单里写了 `{DECISIONS}`，那里没有人会问他。真要他定的，从清单里删掉这一节，改为提出来；已经定过或不用他定的，直接删掉这一节"),
                        None => break out,
                    };
                    attempt += 1;
                    if attempt == CASE_ATTEMPTS {
                        bail!("架构师拆任务时{wrong}");
                    }
                    instruction = format!("把需求拆成任务（docs/任务/{file}）这一步还没做好：{wrong}。改好后清单仍要覆盖每个用例。\n\n要提出来就把回复第一行写成“{}”。{}", decisions::RAISE, decisions::format_rule());
                };
                if settle(app, project, id, &worktree, &before, approver, observer).await?.pending() {
                    ask(app, project, id, &worktree, SPLIT, SPLIT).await?;
                    observer.changed();
                    return Ok(());
                }
                if !declined_here && out.result.text.trim_start().starts_with(PREREQ_PREFIX) {
                    let items = parse_prerequisites(&out.result.text, &all, id);
                    if items.is_empty() {
                        bail!("架构师说缺前置需求，但没有按“- 需求 004”或“- 名称：目标”列出。它的回复：{}", out.result.text);
                    }
                    app.append_event("prereq_suggested", Some(&project.id), json!({"requirement": id, "items": items, "text": out.result.text, "stage": "split"}))?;
                    set_status(&worktree, id, CONFIRM_PREREQ).await?;
                    observer.changed();
                    return Ok(());
                }
                if repo.tasks(id)?.is_empty() {
                    bail!("架构师没有写出可识别的任务清单。它的回复：{}", out.result.text);
                }
            }
            if let Some(missing) = uncovered(&repo)? {
                bail!("架构师改过任务清单，仍然没有覆盖用例 {missing}");
            }
            // 骨架没有测试和开发参与，不做三方核对
            set_status(&worktree, id, if requirement.level == ARCH_LEVEL { READY } else { CHECK }).await?;
        }
        CHECK => {
            ensure_clean(&worktree).await?;
            check_structure(&worktree).await?;
            // 没定的先问，没落实的先补，不拿半成品去核对
            let found = decisions::parse(&design_text(&worktree, &requirement)?.1).0;
            if found.pending() {
                ask(app, project, id, &worktree, CHECK, SPLIT).await?;
                observer.changed();
                return Ok(());
            }
            if !found.unsettled().is_empty() {
                set_status(&worktree, id, CASES).await?;
                bail!("你定过的 {} 还没有落实到用例里，已回到写用例这一步，点继续让测试补上", found.unsettled().join("、"));
            }
            let decided = found.decided();
            let covered: Vec<String> = repo.tasks(id)?.into_iter().flat_map(|t| t.cases).collect();
            if repo.tasks(id)?.is_empty() {
                bail!("没有任务清单，不能核对。请让架构师补上");
            }
            if let Some(missing) = requirement.cases.iter().find(|c| !covered.contains(c)) {
                bail!("任务清单没有覆盖用例 {missing}，请让架构师改任务清单");
            }
            let file = requirement.path.file_name().context("需求文件名无效")?.to_string_lossy().into_owned();
            let design = design_path(&requirement)?;
            let common = format!(
                "任务已经拆好，开始实现之前，架构师、测试、开发一起核对一遍。核对的内容：总体设计（docs/技术设计/总体设计.md，没有就跳过）、需求文件、这个需求的设计 {design}、任务清单 docs/任务/{file}、用例（docs/用例/ 里“需求”是 {id} 的）和按用例写的测试。只看不改。\n\
                 回复第一行只写“{CHECK_PASS}”或“有问题”。有问题时之后逐条列出：问题在哪份文档、是什么、严重程度、建议谁改（架构师改设计或任务，测试改用例或测试）。不是问题的建议不要列。\n\n{INTEGRATION_RULE}集成用例没有自动测试不算问题；停止条件或任务里要求集成用例写自动测试，才是问题（建议架构师改）。"
            );
            let focus = [
                (Role::Architect, "你重点看：需求、设计和总体设计是否一致；任务是否覆盖设计里的全部改动，和设计对得上。"),
                (Role::Tester, "你重点看：用例是否覆盖需求的停止条件和业务规则；每个用例有没有任务覆盖；测试是否对得上用例。"),
                (Role::Developer, "你重点看：设计和任务能不能实现；任务的依赖顺序和粒度是否合适；测试能不能跑通，有没有写错或无法满足的地方。"),
            ];
            let each = if decided.is_empty() { String::new() } else { format!("\n\n{}", decisions::verdict_rule(&decided)) };
            let mut results = Vec::new();
            // 每条都要三个角色确认；写用例的测试自己说落实了不够
            let mut settled: BTreeMap<String, bool> = decided.iter().map(|d| (d.clone(), true)).collect();
            for (role, what) in focus {
                let mut out = step(app, project, id, role, &format!("{common}\n\n{what}{each}"), "check", approver, observer).await?;
                let mut verdicts = decisions::verdicts(&out.result.text);
                let skipped = |v: &BTreeMap<String, bool>| decided.iter().filter(|d| !v.contains_key(*d)).cloned().collect::<Vec<_>>();
                // 漏写的再问一次，只补这几条
                if !skipped(&verdicts).is_empty() && !out.result.is_error && out.forbidden.is_empty() {
                    let first = out.result.text.trim().to_string();
                    let more = step(app, project, id, role, &format!("刚才的核对漏写了 {}。只看不改，只补这几条的结论。{}", skipped(&verdicts).join("、"), decisions::verdict_rule(&skipped(&verdicts))), "check", approver, observer).await?;
                    verdicts.extend(decisions::verdicts(&more.result.text));
                    let added = more.result.text.trim().to_string();
                    out = more;
                    out.result.text = format!("{first}\n\n补充：\n{added}");
                }
                // 核对只看不改，改了的都撤掉：三个角色轮流核对，留着会挡住下一次从架构师开始的核对
                discard(&worktree, &out.forbidden).await?;
                ensure_committed(&out, role)?;
                let text = out.result.text.trim().to_string();
                // 第一行不是“核对通过”的都当有问题，交给人看
                let mut ok = text.lines().next().is_some_and(|l| l.trim().trim_end_matches(['。', '.']) == CHECK_PASS);
                let mut text = text;
                let bad: Vec<String> = decided.iter().filter(|d| verdicts.get(*d) != Some(&true)).cloned().collect();
                if !bad.is_empty() {
                    ok = false;
                    text.push_str(&format!("\n\n（系统：{} 没有写“已落实”，按没落实处理）", bad.join("、")));
                    bad.iter().for_each(|d| _ = settled.insert(d.clone(), false));
                }
                results.push(CheckItem { role: role.name().into(), ok, text });
            }
            let passed = results.iter().all(|c| c.ok);
            app.append_event("check", Some(&project.id), json!({"requirement": id, "results": results, "decisions": settled}))?;
            set_status(&worktree, id, if passed { READY } else { CHECK_ISSUES }).await?;
            if !passed {
                // 先停在“核对有问题”，再让架构师汇总推荐：汇总做不成也不影响停下的状态
                route_check(app, project, id, &results, approver, observer).await?;
            }
        }
        CHECK_ISSUES => {
            // 人看过核对意见，决定不改：进入任务就绪
            app.append_event("check_accepted", Some(&project.id), json!({"requirement": id}))?;
            set_status(&worktree, id, READY).await?;
        }
        _ => {}
    }
    observer.changed();
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn step<A: Approver>(
    app: &mut AppData,
    project: &Project,
    id: &str,
    role: Role,
    instruction: &str,
    purpose: &str,
    approver: &A,
    observer: &dyn Observer,
) -> Result<Outcome> {
    observer.changed();
    // 上一次交的东西不合格时，把原因告诉这次执行的角色
    let instruction = match rework_reason(app, project, id)? {
        Some(why) => format!("{instruction}\n\n上一次停下的原因，请一并处理：\n{why}"),
        None => instruction.to_string(),
    };
    // 核对只看不改；写用例和测试时测试角色可以加让它能编译的空实现
    let mode = match purpose {
        "check" => Mode::ReadOnly,
        "cases" => Mode::Stubs,
        _ => Mode::Normal,
    };
    let request = Request { project, target: id, role, instruction: &instruction, mode, purpose };
    session::run(app, &request, approver, &|event| observer.event(role, event)).await.map_err(|e| NotRun(e).into())
}

pub(crate) fn record(app: &mut AppData, project: &Project, id: &str, result: Result<()>, observer: &dyn Observer) -> Result<()> {
    match &result {
        Err(e) => app.append_event("flow_failed", Some(&project.id), json!({"requirement": id, "error": format!("{e:#}"), "not_run": e.is::<NotRun>()}))?,
        // 这一步走成了：之前停下的原因不再显示。有的步骤不启动角色（比如测试一步只跑检查），光看“又开始执行”清不掉
        Ok(()) if stopped_because(app, project, id)?.is_some() => app.append_event(FLOW_OK, Some(&project.id), json!({"requirement": id}))?,
        Ok(()) => {}
    }
    observer.changed();
    result
}

/// 撤掉这次执行没有提交的改动（会话已经退回到执行前的提交）：原来有的文件恢复，新建的删掉。
pub(crate) async fn discard(worktree: &Path, paths: &[String]) -> Result<()> {
    for path in paths {
        if git(worktree, &["cat-file", "-e", &format!("HEAD:{path}")]).await.is_ok() {
            git(worktree, &["checkout", "-q", "HEAD", "--", path]).await?;
        } else if worktree.join(path).is_file() {
            std::fs::remove_file(worktree.join(path)).with_context(|| format!("无法删除 {path}"))?;
        }
    }
    Ok(())
}

fn ensure_committed(out: &Outcome, role: Role) -> Result<()> {
    if !out.forbidden.is_empty() {
        bail!("{}改了不该改的文件，没有提交：{}", role.name(), out.forbidden.join("、"));
    }
    if out.result.is_error {
        bail!("{}的会话以错误结束：{}", role.name(), out.result.error_reason());
    }
    Ok(())
}

async fn ensure_branch_has(project: &Project, branch: &str, prefix: &str, problem: &str, out: &Outcome) -> Result<()> {
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let changed = git(&project.path, &["diff", "--name-only", &format!("{base}...{branch}")]).await?;
    if !changed.lines().any(|p| p.starts_with(prefix)) {
        bail!("{problem}。它的回复：{}", out.result.text);
    }
    Ok(())
}

/// 设计阶段交的东西：这个需求自己的设计，没有第二份，也没动现行设计。
async fn ensure_one_design(app: &AppData, project: &Project, id: &str, branch: &str, design: &str, out: &Outcome) -> Result<()> {
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let changed = git(&project.path, &["diff", "--name-only", &format!("{base}...{branch}")]).await?;
    if !changed.lines().any(|p| p == design) {
        bail!("架构师没有写设计 {design}。它的回复：{}", out.result.text);
    }
    if let Some(other) = changed.lines().find(|p| p.starts_with("docs/设计/") && *p != design) {
        bail!("一个需求只有一个设计 {design}，多出了 {other}，请合并进去");
    }
    // 退回过设计的：退回以前开发实现时更新的文档不算
    let since = match last_reopened(app, project, id)?.and_then(|data| data["commit"].as_str().map(str::to_string)) {
        Some(commit) => Some(git(&project.path, &["diff", "--name-only", &format!("{commit}..{branch}")]).await?),
        None => None,
    };
    let now = |p: &str| since.as_ref().is_none_or(|s| s.lines().any(|x| x == p));
    if let Some(current) = changed.lines().find(|p| p.starts_with("docs/技术设计/") && now(p)) {
        bail!("设计阶段不改现行设计，请撤销对 {current} 的改动，内容写进 {design}");
    }
    Ok(())
}

/// 把这个需求改动了哪些设计、哪些用例写进需求文件头（由系统按分支实际改动记）。
async fn record_changes(project: &Project, worktree: &Path, id: &str) -> Result<()> {
    let base = git(&project.path, &["branch", "--show-current"]).await?;
    let changed = git(worktree, &["diff", "--name-only", "--diff-filter=d", &format!("{base}...HEAD")]).await?;
    let designs: Vec<String> = changed
        .lines()
        .filter_map(|p| p.strip_prefix("docs/设计/"))
        .map(|file| format!("[{}](../设计/{file})", file.trim_end_matches(".md")))
        .collect();
    let repo = Repo::open(worktree)?;
    // 新增或改过的用例：和分叉的地方比。和主分支现在的样子比，会把别的需求刚合进去的改动算到这里
    let fork = git(worktree, &["merge-base", &base, "HEAD"]).await?;
    let mut before = Vec::new();
    for path in git(worktree, &["diff", "--name-only", "--no-renames", &fork, "HEAD", "--", "docs/用例"]).await?.lines().filter(|p| p.ends_with(".md")) {
        // 分叉时还没有这个文件的跳过
        if let Ok(text) = git(worktree, &["show", &format!("{fork}:{path}")]).await {
            before.extend(crewforge_store::repo::cases_in(&text, Path::new(path))?);
        }
    }
    let touched: Vec<String> = changed.lines().filter(|p| p.starts_with("docs/用例/") && p.ends_with(".md")).map(str::to_string).collect();
    let mut cases = Vec::new();
    for path in &touched {
        let text = std::fs::read_to_string(worktree.join(path)).with_context(|| format!("无法读取 {path}"))?;
        cases.extend(crewforge_store::repo::cases_in(&text, Path::new(path))?.into_iter().filter(|c| !before.contains(c)).map(|c| c.id));
    }
    repo.set_requirement_changes(id, &designs, &cases)?;
    let path = repo.requirement(id)?.path;
    commit_file(worktree, &path, &format!("需求 {id}：记下改动的设计和用例")).await
}

pub(crate) async fn set_status(worktree: &Path, id: &str, status: &str) -> Result<()> {
    ensure_clean(worktree).await?;
    let repo = Repo::open(worktree)?;
    repo.set_requirement_status(id, status)?;
    commit_file(worktree, &repo.requirement(id)?.path, &format!("需求 {id}：进入{status}")).await
}

/// 系统要在这里提交之前，确认没有别人留下的改动。
/// 项目主目录（`.git` 是目录）里没被 git 跟踪的文件是人自己的（IDE 配置如 .idea/、本地笔记），不算：
/// 系统只提交自己写的文件，碰不到它们（和 `merge` 的检查一致）。需求和对话的工作区里没跟踪的文件是角色留下的，照样算。
pub(crate) async fn ensure_clean(worktree: &Path) -> Result<()> {
    let main = worktree.join(".git").is_dir();
    let args: &[&str] = if main { &["status", "--porcelain", "--untracked-files=no"] } else { &["status", "--porcelain"] };
    let dirty = git(worktree, args).await?;
    if !dirty.is_empty() {
        let place = if main { format!("项目主目录（{}）里", worktree.display()) } else { String::new() };
        bail!("{place}有文件改了但还没提交，要先处理它们才能往下走：\n{}", changed_names(&dirty));
    }
    Ok(())
}

/// `git status --porcelain` 的输出只留文件名，给人看。
pub(crate) fn changed_names(status: &str) -> String {
    status.lines().map(|l| l.trim_start().split_once(' ').map_or(l, |(_, path)| path.trim_start())).collect::<Vec<_>>().join("\n")
}

/// 只提交这一个文件；没有变化时什么都不做。
pub(crate) async fn commit_file(dir: &Path, file: &Path, title: &str) -> Result<()> {
    let file = file.to_string_lossy().into_owned();
    if git(dir, &["status", "--porcelain", "--", &file]).await?.is_empty() {
        return Ok(());
    }
    git(dir, &["add", "--", &file]).await?;
    git_as_system(dir, &["commit", "-q", "-m", title, "--", &file]).await?;
    Ok(())
}

/// 把需求分支合进项目当前分支（保留历史，之后同一分支还能再合）。分支没有新提交时什么都不做。
pub(crate) async fn merge(project: &Project, branch: &str, title: &str) -> Result<()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = LOCK.lock().await;
    let repo = &project.path;
    if git(repo, &["rev-list", "--count", &format!("HEAD..{branch}")]).await? == "0" {
        return Ok(());
    }
    if git(repo, &["branch", "--show-current"]).await?.is_empty() {
        bail!("项目仓库处于游离 HEAD，请先切回主分支");
    }
    if !git(repo, &["status", "--porcelain", "--untracked-files=no"]).await?.is_empty() {
        bail!("项目仓库有未提交的改动，请先处理再继续：{}", repo.display());
    }
    let merged = git_as_system(repo, &["merge", "-q", "--no-ff", branch, "-m", title]).await;
    if let Err(e) = merged {
        // 冲突时撤销这次合并，主分支保持原样
        let _ = git(repo, &["merge", "--abort"]).await;
        return Err(e.context(format!("把 {branch} 合进主分支失败")));
    }
    // 图跟着文字走：合并后按主分支上的地图重新生成
    for path in crewforge_store::maps::write_svgs(repo).context("合并成功了，但生成地图失败")? {
        commit_file(repo, &repo.join(&path), "按地图生成图").await?;
    }
    Ok(())
}

/// 需求分支的工作区；还没开始时是项目目录本身。
/// 工作区要检出完才算有：`git worktree add` 先写 `.git` 再检出文件，中间读到的是半个工作区（里面还没有这个需求）。
pub fn current_dir(data_root: &Path, project: &Project, id: &str) -> PathBuf {
    let worktree = WorkspaceManager::new(data_root).worktree_path(&project.path, id);
    let checked_out = || {
        std::fs::read_dir(worktree.join("docs/需求"))
            .map(|entries| entries.filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().starts_with(&format!("{id}-"))))
            .unwrap_or(false)
    };
    if worktree.join(".git").exists() && checked_out() { worktree } else { project.path.clone() }
}

/// 在“状态”行后面记批准日期。
fn with_approval(text: &str, date: &str) -> String {
    let mut out = String::new();
    let mut done = false;
    for line in text.split_inclusive('\n') {
        out.push_str(line);
        if !done && line.starts_with("状态：") {
            if !line.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!("批准：{date}\n"));
            done = true;
        }
    }
    out
}

fn summary(r: &Requirement) -> Summary {
    Summary { id: r.id.clone(), name: r.name.clone(), level: r.level.clone(), status: r.status.clone(), tasks_done: 0, tasks_total: 0 }
}

fn task_item(t: Task, phase: Option<&str>) -> TaskItem {
    let phase = match (t.state, phase) {
        (TaskState::InProgress, Some("test")) => "写测试",
        (TaskState::InProgress, Some("implement")) => "实现",
        _ => "",
    };
    let blocked = t.blocked.clone().unwrap_or_default();
    let state = match t.state {
        TaskState::Pending => "待开始",
        TaskState::InProgress => "进行中",
        TaskState::Done => "完成",
        TaskState::Blocked => "阻塞",
        TaskState::Cancelled => "取消",
    };
    TaskItem { id: t.id, title: t.title, state: state.into(), cases: t.cases, depends: t.depends, phase: phase.into(), blocked }
}
