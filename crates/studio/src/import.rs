//! 已有的目录怎么进 Crewforge（设计见 docs/design-import-project.md）。
//!
//! 预检只看不写；已经是 Crewforge 项目的直接登记；普通仓库登记为“导入中”，再走
//! 只读调查（架构师）→ 人确认结论和命令 → 跑基线（系统）→ 放框架文件（系统）→ 起草文档（架构师）→ 检查（系统）→
//! 开发和测试独立核对 → 人看差异 → 合并。
//! 都在分支 `import` 自己的工作区里做，合并前不动主目录。走到哪一步存在 `imports/<项目编号>.json`。

mod adopt;
pub(crate) mod baseline;
mod crosscheck;
mod report;

pub(crate) use adopt::DRAFTED;
pub use adopt::Changes;
pub use baseline::{Outcome, Status, Verdict};
pub use crosscheck::Review;
pub use report::{Command, Report};

use crewforge_engine::workspace::git_as_system;
use crate::flow::Observer;
use crate::role::Role;
use crate::session::{self, Approver, IMPORT, IMPORT_CHECK, INDEPENDENT, Mode, Request, Stoppable, git, prepare_worktree};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Basics, Project};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Crewforge 自己建的分支的第一段。现有流程遇到同名分支会直接拿来用，其中几个会重置到主分支。
const RESERVED: &[&str] = &["import", "importcheck", "arch", "upgrade", "review", "aitest", "req", "vibe"];
/// Crewforge 按固定格式读的文档目录（只读里面带编号的文件）。
const FIXED_DOCS: &[&str] = &["docs/需求/", "docs/任务/", "docs/设计/", "docs/用例/", "docs/bug/"];
/// 冲突的文件列出几个
const SHOWN: usize = 10;
/// 新建项目时一定会有的文件；缺一个就不能直接登记。
const REQUIRED: &[&str] = &["AGENTS.md", "docs/接入记录.md", "knowledge-map.json", "quality-gates.json", "scripts/check", "scripts/verify"];
/// 门禁检查脚本现在的位置，和迁移前在旧框架副本里的位置。
const GATE_SCRIPTS: &[&str] = &["scripts/crewforge/check_gates.py", "agent-playbook/scripts/check_gates.py"];
const AUTHOR: &str = "crewforge@crewforge.local";
/// 新建项目时先提交、紧接着记事件，两者相差不会超过这么久（毫秒）。
const CREATED_WITHIN: i64 = 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// 不能用，原因在 `problems`
    Blocked,
    /// 已经是 Crewforge 项目，直接登记
    Crewforge,
    /// 普通仓库，可以走导入
    Importable,
}

#[derive(Debug, Clone, Serialize)]
pub struct Preflight {
    pub kind: Kind,
    pub problems: Vec<String>,
    /// 不拦，但要知道的
    pub notes: Vec<String>,
    /// 主目录现在的分支，之后就是主分支
    pub branch: String,
    /// 登记时预填的基础资料：以前登记过就用移除时的，否则名称取入口文档的标题或目录名
    pub name: String,
    pub description: String,
    pub scope: String,
}

/// 以前在这个位置登记过、后来移除的同一个项目。
struct Removed {
    id: String,
    path: PathBuf,
    data: Value,
}

struct Checked {
    view: Preflight,
    removed: Option<Removed>,
}

/// 看一个目录能不能进 Crewforge，不写任何文件。
pub async fn preflight(app: &AppData, path: &Path) -> Result<Preflight> {
    Ok(check(app, path).await?.view)
}

/// 把已经是 Crewforge 项目的目录登记回来。以前移除过的沿用原来的项目编号，事件和执行记录接得上。
pub async fn reconnect(app: &mut AppData, company_id: &str, basics: Basics<'_>, path: &Path) -> Result<Project> {
    let Checked { view, removed } = check(app, path).await?;
    match view.kind {
        Kind::Crewforge => {}
        Kind::Blocked => bail!("不能登记：\n- {}", view.problems.join("\n- ")),
        Kind::Importable => bail!("这个仓库还不是 Crewforge 项目，不能直接登记"),
    }
    let (id, path) = match removed {
        Some(r) => (Some(r.id), r.path),
        None => (None, path.to_path_buf()),
    };
    let root = first_commit(&path).await?.0;
    app.register_project(id, company_id, basics, &path, false, &root)
}

async fn check(app: &AppData, path: &Path) -> Result<Checked> {
    let folder = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut view = Preflight { kind: Kind::Blocked, problems: Vec::new(), notes: Vec::new(), branch: String::new(), name: folder, description: String::new(), scope: String::new() };
    macro_rules! blocked {
        ($($reason:tt)*) => {{
            view.problems.push(format!($($reason)*));
            return Ok(Checked { view, removed: None });
        }};
    }

    if !path.is_absolute() {
        blocked!("项目路径要用绝对路径：{}", path.display());
    }
    // 打不开就是不能用，原因直接给人看
    let real = match path.canonicalize() {
        Ok(real) if real.is_dir() => real,
        _ => blocked!("目录不存在或打不开：{}", path.display()),
    };
    if let Some(p) = app.projects()?.iter().find(|p| same_place(&p.path, &real)) {
        blocked!("这个目录已经登记为项目“{}”", p.name);
    }
    let Ok(top) = git(&real, &["rev-parse", "--show-toplevel"]).await else {
        blocked!("这里不是 git 仓库（或是没有工作目录的裸仓库）。先在这个目录里建好仓库并提交");
    };
    if !same_place(Path::new(&top), &real) {
        blocked!("要选仓库的根目录：{top}");
    }
    let dirs = git(&real, &["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).await?;
    if dirs.lines().next() != dirs.lines().nth(1) {
        blocked!("这是另一个仓库的附加工作区（git worktree），请选那个仓库的主目录");
    }
    if git(&real, &["rev-parse", "-q", "--verify", "HEAD"]).await.is_err() {
        blocked!("仓库还没有任何提交，先提交一次");
    }
    view.branch = git(&real, &["branch", "--show-current"]).await?;
    if view.branch.is_empty() {
        blocked!("仓库处于游离 HEAD，先切到主分支");
    }

    if !git(&real, &["status", "--porcelain"]).await?.is_empty() {
        view.notes.push("有没提交的改动：Crewforge 只看已提交的内容，合并前要先提交或处理好".into());
    }
    // 之后的工作区都从提交里检出，所以只认已提交的文件
    let tracked = git(&real, &["ls-tree", "-r", "--name-only", "HEAD"]).await?;
    let tracked: Vec<&str> = tracked.lines().collect();
    if let Ok(entry) = git(&real, &["show", "HEAD:AGENTS.md"]).await
        && let Some(title) = entry.lines().next().and_then(|l| l.strip_prefix("# "))
    {
        view.name = title.trim().into();
    }

    if is_crewforge(&real, &tracked).await? {
        view.kind = Kind::Crewforge;
        // 新克隆下来的仓库没有这个设置（它不随仓库走）
        if git(&real, &["config", "core.hooksPath"]).await.is_err() {
            view.notes.push("这个克隆没启用提交时的检查，要启用就在仓库里运行 git config core.hooksPath .githooks；合并前的检查不受影响".into());
        }
        let removed = removed(app, &real).await?;
        if let Some(r) = &removed {
            let field = |key: &str| r.data[key].as_str().unwrap_or_default().to_string();
            (view.name, view.description, view.scope) = (field("name"), field("description"), field("scope"));
        }
        return Ok(Checked { view, removed });
    }

    let branches = git(&real, &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"]).await?;
    // 只看第一段：有 arch/x 时建不了 arch；macOS 的文件系统不分大小写，Review 和 review 是同一个
    let taken: Vec<&str> = branches.lines().filter(|b| RESERVED.contains(&b.split('/').next().unwrap_or(b).to_lowercase().as_str())).collect();
    if !taken.is_empty() {
        view.problems.push(format!("这些分支的名字 Crewforge 要用，会冲突，先改名：{}", taken.join("、")));
    }
    let mut foreign = Vec::new();
    for file in tracked.iter().filter(|f| f.ends_with(".md") && FIXED_DOCS.iter().any(|d| f.starts_with(d))) {
        if let Some(why) = conflict(file, &git(&real, &["show", &format!("HEAD:{file}")]).await?, &tracked) {
            foreign.push(format!("{file}：{why}"));
        }
    }
    if !foreign.is_empty() {
        let more = if foreign.len() > SHOWN { format!("\n  等共 {} 个", foreign.len()) } else { String::new() };
        view.problems.push(format!("这些带编号的文档和 Crewforge 自己的编号会混在一起，先改名（比如去掉开头的编号）：\n  {}{more}", foreign[..foreign.len().min(SHOWN)].join("\n  ")));
    }
    if view.problems.is_empty() {
        view.kind = Kind::Importable;
    }
    Ok(Checked { view, removed: None })
}

fn same_place(a: &Path, real: &Path) -> bool {
    a.canonicalize().is_ok_and(|a| a == real)
}

/// 接入文件齐全，并且历史里有 Crewforge 的提交。
/// 只看文件不够：手工放过这些文件的仓库文件也可能齐全，它的 review 等分支却是用户自己的，登记后会被重置。
async fn is_crewforge(root: &Path, tracked: &[&str]) -> Result<bool> {
    if !REQUIRED.iter().all(|f| tracked.contains(f)) || !GATE_SCRIPTS.iter().any(|f| tracked.contains(f)) {
        return Ok(false);
    }
    let record = git(root, &["show", "HEAD:docs/接入记录.md"]).await?;
    let gates = git(root, &["show", "HEAD:quality-gates.json"]).await?;
    let check = git(root, &["show", "HEAD:scripts/check"]).await?;
    let gates_ok = serde_json::from_str::<Value>(&gates).is_ok_and(|v| v["gates"].is_object());
    Ok(record.starts_with("# 协作接入记录")
        && gates_ok
        && GATE_SCRIPTS.iter().any(|f| check.contains(f))
        && !git(root, &["log", "-1", "--format=%H", "--fixed-strings", &format!("--author={AUTHOR}")]).await?.is_empty())
}

/// 这份已有的文档会不会被当成 Crewforge 的需求、任务、设计、bug 或用例而认错；会的话返回原因。
/// 只有带编号、直接放在这些目录下的才会被读，其他的是普通文档，和目录重名没关系。
fn conflict(path: &str, text: &str, tracked: &[&str]) -> Option<&'static str> {
    let (dir, name) = path.rsplit_once('/')?;
    let number = |name: &str| name.split_once('-').map(|(n, _)| n.to_string()).filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    let same_requirement = |number: &str| tracked.iter().any(|f| f.strip_prefix("docs/需求/").is_some_and(|f| f.starts_with(&format!("{number}-"))));
    match dir {
        "docs/需求" => (number(name).is_some() && !text.lines().any(|l| l.starts_with("状态："))).then_some("会被当成需求，但没有“状态：”一行"),
        "docs/任务" => number(name).filter(|n| !same_requirement(n)).map(|_| "会被当成需求的任务清单，但没有同编号的需求"),
        "docs/设计" => (number(name).is_some() && !tracked.contains(&format!("docs/需求/{name}").as_str())).then_some("会被当成需求的设计，但没有同名的需求"),
        "docs/bug" => (name.strip_prefix('B').and_then(number).is_some() && !text.lines().any(|l| l.starts_with("用例："))).then_some("会被当成 bug 记录，但没有“用例：”一行"),
        "docs/用例" => {
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            let broken = lines.iter().enumerate().any(|(i, l)| l.starts_with("## C-") && !lines.get(i + 1).is_some_and(|next| next.starts_with("类型")));
            broken.then_some("会被当成用例，但标题下面没有“类型：”一行")
        }
        _ => None,
    }
}

/// 最早一次提交：(编号, 提交时间的毫秒数)。
async fn first_commit(root: &Path) -> Result<(String, i64)> {
    let lines = git(root, &["log", "--max-parents=0", "--format=%ct %H", "HEAD"]).await?;
    let (time, hash) = lines.lines().filter_map(|l| l.split_once(' ')).filter_map(|(t, h)| Some((t.parse::<i64>().ok()?, h))).min().context("读不到最早一次提交")?;
    Ok((hash.to_string(), time * 1000))
}

/// 找以前移除的登记。同一个位置可能已经换成别的项目，所以还要核对最早一次提交：
/// 登记回来或导入的，事件里记了它的编号；新建的没记，但新建时先提交再记事件，提交时间要和当时的 `project_created` 对得上。
async fn removed(app: &AppData, real: &Path) -> Result<Option<Removed>> {
    let events = app.events()?.events;
    let Some((id, path, data)) = events.iter().rev().filter(|e| e.kind == "project_deleted").find_map(|e| {
        let path = PathBuf::from(e.data["path"].as_str()?);
        same_place(&path, real).then(|| (e.project_id.clone(), path, e.data.clone()))
    }) else {
        return Ok(None);
    };
    let Some(id) = id else { return Ok(None) };
    let (hash, time) = first_commit(real).await?;
    let mut own = events.iter().rev().filter(|e| e.project_id.as_ref() == Some(&id));
    let same = match own.clone().find_map(|e| e.data["root"].as_str()) {
        Some(root) => root == hash,
        None => own.find(|e| e.kind == "project_created").is_some_and(|e| (0..=CREATED_WITHIN).contains(&(e.at - time))),
    };
    Ok(same.then_some(Removed { id, path, data }))
}

// ---- 导入 ----

/// 走到哪一步。正在执行的不另记：中断后从这一步重做。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// 等只读调查做完
    #[default]
    Survey,
    /// 等人确认结论和命令
    Confirm,
    /// 命令确认过了，等基线跑完
    Baseline,
    /// 基线跑完了，等人点接入
    Done,
    /// 等接入文档起草好并通过检查
    Draft,
    /// 等人看差异
    Review,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub step: Step,
    /// 调查和基线看的是哪个提交
    pub base: String,
    /// 主分支并进来以后还没通过检查：通过之前不能合并
    pub unchecked: bool,
    pub report: Report,
    /// 人确认过的命令
    pub commands: Vec<Command>,
    /// 问题 → 回答；没回答的不在里面，保持未知
    pub answers: BTreeMap<String, String>,
    /// 人对报告的更正
    pub corrections: String,
    pub timeout_minutes: u64,
    pub outcomes: Vec<Outcome>,
    /// 运行命令改动了哪些仓库文件（没被忽略的）
    pub touched: Vec<String>,
    /// 框架文件放好了（起草中断后接着做，不重放）
    pub placed: bool,
    /// 仓库原来就有、没覆盖的文件，和模板里对应的内容（起草时补缺用）
    pub kept: Vec<(String, String)>,
    /// 放了框架的提交检查：合并后启用
    pub own_hook: bool,
    /// 架构师起草完的说明
    pub summary: String,
    /// 起草过了系统检查（核对中断后接着核对，不重新起草）
    pub drafted: bool,
    /// 起草实际用的模型
    pub drafted_by: String,
    /// 开发和测试的独立核对
    pub reviews: Vec<Review>,
    /// 架构师对核对意见的逐条答复
    pub response: String,
    /// 核对之后又按人的意见改过，改动的部分没有再核对
    pub revised: bool,
    /// 这一步上次没做成的原因
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct View {
    pub state: State,
    /// 基线跑完后，单元测试门禁能怎么设
    pub verdict: Option<Verdict>,
    /// 调查之后主分支又有了新提交
    pub moved: bool,
    /// 接入清单里各项的名称
    pub checklist: Vec<(u32, &'static str)>,
    /// 接入分支上的改动；还没起草时是空的
    pub changes: Changes,
    /// 哪些角色用的是同一个模型：核对的独立性打折扣
    pub same_model: Vec<String>,
}

/// 人确认的内容。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Confirmation {
    pub commands: Vec<Command>,
    pub answers: BTreeMap<String, String>,
    pub corrections: String,
    pub timeout_minutes: u64,
}

const ATTEMPTS: usize = 3;
const MAX_MINUTES: u64 = 180;
/// 只列这么多，免得没忽略的依赖目录刷屏
const TOUCHED_LIMIT: usize = 20;

/// 登记为“导入中”并建好工作区。不写仓库的文件，只多一个 `import` 分支。
pub async fn start(app: &mut AppData, company_id: &str, basics: Basics<'_>, path: &Path) -> Result<Project> {
    let view = check(app, path).await?.view;
    match view.kind {
        Kind::Importable => {}
        Kind::Blocked => bail!("不能导入：\n- {}", view.problems.join("\n- ")),
        Kind::Crewforge => bail!("这已经是 Crewforge 项目，直接登记就行，不用导入"),
    }
    let root = first_commit(path).await?.0;
    let project = app.register_project(None, company_id, basics, path, true, &root)?;
    app.save_import_state(&project.id, &State::default())?;
    Ok(project)
}

fn state(app: &AppData, project: &Project) -> Result<State> {
    if !project.importing {
        bail!("这个项目不在导入中");
    }
    Ok(app.import_state(&project.id)?.unwrap_or_default())
}

pub async fn view(app: &AppData, project: &Project) -> Result<View> {
    let state = state(app, project)?;
    let head = git(&project.path, &["rev-parse", "HEAD"]).await?;
    let worktree = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, IMPORT);
    let changes = if state.placed && worktree.join(".git").exists() { adopt::changes(&worktree, &state.base).await? } else { Changes::default() };
    Ok(View {
        changes,
        same_model: crosscheck::shared(&models_used(app, &state)?),
        verdict: matches!(state.step, Step::Done | Step::Draft | Step::Review).then(|| baseline::verdict(&state.outcomes)),
        moved: !state.base.is_empty() && state.base != head,
        checklist: report::checklist().into_iter().map(|(no, name, _)| (no, name)).collect(),
        state,
    })
}

/// 是不是导入进来的项目（含正在导入的）。
pub(crate) fn imported(app: &AppData, project: &Project) -> Result<bool> {
    Ok(app.import_state::<State>(&project.id)?.is_some())
}

/// 导入完成之后回看当时的报告、基线和核对记录；不是导入进来的，或还没导入完，返回 None。
pub fn history(app: &AppData, project: &Project) -> Result<Option<View>> {
    if project.importing {
        return Ok(None);
    }
    let Some(state) = app.import_state::<State>(&project.id)? else { return Ok(None) };
    Ok(Some(View {
        verdict: Some(baseline::verdict(&state.outcomes)),
        // 合并之后主分支当然会往前走，改动也已经在里面了
        moved: false,
        checklist: report::checklist().into_iter().map(|(no, name, _)| (no, name)).collect(),
        changes: Changes::default(),
        same_model: crosscheck::shared(&models_used(app, &state)?),
        state,
    }))
}

/// 只读调查。`comment`：看过报告后的意见，空的就是第一次。之前确认过的内容和基线作废。
pub async fn survey<A: Approver>(app: &mut AppData, project: &Project, comment: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let mut now = state(app, project)?;
    now = State { base: now.base, report: now.report, timeout_minutes: now.timeout_minutes, ..State::default() };
    app.save_import_state(&project.id, &now)?;
    observer.changed();
    let result = investigate(app, project, comment, approver, observer).await;
    match &result {
        Ok((base, report)) => {
            now.base = base.clone();
            now.commands = report.commands.clone();
            now.report = report.clone();
            now.step = Step::Confirm;
        }
        Err(e) => {
            now.base = state(app, project)?.base;
            now.error = format!("{e:#}");
        }
    }
    app.save_import_state(&project.id, &now)?;
    observer.changed();
    result.map(|_| ())
}

async fn investigate<A: Approver>(app: &mut AppData, project: &Project, comment: &str, approver: &A, observer: &dyn Observer) -> Result<(String, Report)> {
    let (worktree, base) = fresh(app, project).await?;
    let mut now = state(app, project)?;
    now.base = base.clone();
    app.save_import_state(&project.id, &now)?;
    let docs: Vec<String> = git(&worktree, &["ls-files"]).await?.lines().filter(|f| f.to_lowercase().ends_with(".md") && !f.starts_with("agent-playbook/")).map(str::to_string).collect();
    let mut instruction = report::instruction(&git(&project.path, &["branch", "--show-current"]).await?, &docs, comment.trim());
    for attempt in 1.. {
        let request = Request { project, target: IMPORT, role: Role::Architect, instruction: &instruction, mode: Mode::ReadOnly, purpose: "import_survey" };
        let out = session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await?;
        if !out.forbidden.is_empty() {
            reset(&worktree, &base).await?;
            bail!("架构师改了文件（调查只看不改），已撤销：{}", out.forbidden.join("、"));
        }
        if out.result.is_error {
            bail!("架构师的会话以错误结束：{}", out.result.error_reason());
        }
        let found = match report::parse(&out.result.text) {
            Ok(report) => {
                let found = report::problems(&report, &docs);
                if found.is_empty() {
                    return Ok((base, report));
                }
                found
            }
            Err(e) => vec![format!("{e:#}")],
        };
        if attempt == ATTEMPTS {
            bail!("报告改了 {ATTEMPTS} 次还不合格：\n- {}", found.join("\n- "));
        }
        instruction = format!("系统检查没通过，请改好后重新给出完整的 ```json 报告：\n- {}", found.join("\n- "));
    }
    unreachable!("次数用完时已经返回")
}

/// 人确认结论和要运行的命令。基线跑过之后也能改了重来。
pub fn confirm(app: &mut AppData, project: &Project, given: Confirmation) -> Result<()> {
    let mut now = state(app, project)?;
    if now.step == Step::Survey {
        bail!("调查还没做完，没有可以确认的结论");
    }
    let found = report::command_problems(&given.commands);
    if !found.is_empty() {
        bail!("{}", found.join("\n"));
    }
    if !(1..=MAX_MINUTES).contains(&given.timeout_minutes) {
        bail!("每条命令的时间上限写 1 到 {MAX_MINUTES} 分钟");
    }
    now.answers = given.answers.into_iter().map(|(q, a)| (q, a.trim().to_string())).filter(|(q, a)| !a.is_empty() && now.report.questions.iter().any(|x| &x.question == q)).collect();
    now.commands = given.commands;
    now.corrections = given.corrections.trim().into();
    now.timeout_minutes = given.timeout_minutes;
    now.outcomes.clear();
    now.touched.clear();
    now.error.clear();
    // 起草过的按新的结论重来
    now.placed = false;
    now.drafted = false;
    now.summary.clear();
    now.reviews.clear();
    now.response.clear();
    now.revised = false;
    now.step = Step::Baseline;
    app.save_import_state(&project.id, &now)?;
    app.append_event("import_confirmed", Some(&project.id), serde_json::json!({ "commands": now.commands, "base": now.base }))
}

/// 运行确认过的命令。在工作区里、加任何文件之前跑：以后的需求也在同样的工作区里做，这里跑不起来以后也跑不起来。
pub async fn baseline(app: &mut AppData, project: &Project, observer: &dyn Observer) -> Result<()> {
    let mut now = state(app, project)?;
    if now.step != Step::Baseline {
        bail!("要先确认调查结论和命令");
    }
    now.error.clear();
    now.outcomes.clear();
    app.save_import_state(&project.id, &now)?;
    observer.changed();
    let (_stoppable, signal) = Stoppable::register(&project.id, IMPORT);
    let result = tokio::select! {
        biased;
        _ = signal.notified() => Err(anyhow::anyhow!(session::STOPPED)),
        result = measure(app, project, &now, observer) => result,
    };
    // 跑完一条存一条，以存下的为准
    now = state(app, project)?;
    match &result {
        Ok(touched) => {
            now.touched = touched.clone();
            now.step = Step::Done;
        }
        Err(e) => now.error = format!("{e:#}"),
    }
    app.save_import_state(&project.id, &now)?;
    observer.changed();
    result.map(|_| ())
}

async fn measure(app: &AppData, project: &Project, confirmed: &State, observer: &dyn Observer) -> Result<Vec<String>> {
    ensure_branch_disposable(app, project).await?;
    let (worktree, _) = prepare_worktree(app.root(), &project.path, IMPORT).await?;
    // 停在调查时看的那个提交，和确认过的命令对得上
    reset(&worktree, &confirmed.base).await?;
    let timeout = Duration::from_secs(confirmed.timeout_minutes * 60);
    baseline::run(&worktree, &confirmed.commands, timeout, &|outcome| {
        let mut now = state(app, project)?;
        now.outcomes.push(outcome.clone());
        app.save_import_state(&project.id, &now)?;
        observer.changed();
        Ok(())
    })
    .await?;
    let touched = git(&worktree, &["status", "--porcelain"]).await?.lines().take(TOUCHED_LIMIT).map(|l| l.get(3..).unwrap_or(l).to_string()).collect();
    // 仓库文件还原；.gitignore 忽略的（依赖、构建产物）留着，后面还要用
    reset(&worktree, &confirmed.base).await?;
    Ok(touched)
}

/// 工作区回到主分支现在的样子。
async fn fresh(app: &AppData, project: &Project) -> Result<(PathBuf, String)> {
    ensure_branch_disposable(app, project).await?;
    let (worktree, _) = prepare_worktree(app.root(), &project.path, IMPORT).await?;
    let base = git(&project.path, &["rev-parse", "HEAD"]).await?;
    reset(&worktree, &base).await?;
    Ok((worktree, base))
}

async fn reset(worktree: &Path, base: &str) -> Result<()> {
    git(worktree, &["reset", "-q", "--hard", base]).await?;
    git(worktree, &["clean", "-q", "-fd"]).await?;
    Ok(())
}

async fn has_branch(project: &Project) -> bool {
    git(&project.path, &["rev-parse", "-q", "--verify", "refs/heads/import"]).await.is_ok()
}

/// `import` 分支能不能重置或删掉：上面只有 Crewforge 自己的提交（起草的内容）才行，有别人的提交就停下。仓库已经不在时不用管。
pub(crate) async fn ensure_branch_disposable(app: &AppData, project: &Project) -> Result<()> {
    if !project.path.join(".git").exists() || !has_branch(project).await {
        return Ok(());
    }
    // 主分支可能被改写过（amend、rebase）：分支起点那个提交也不算“别的”
    let base = app.import_state::<State>(&project.id)?.unwrap_or_default().base;
    let mut args = vec!["log", "--format=%ae %h %s", "refs/heads/import", "--not", "HEAD"];
    if !base.is_empty() {
        args.push(&base);
    }
    let log = git(&project.path, &args).await?;
    // 角色和系统的提交都用 @crewforge.local 的身份
    let extra: Vec<&str> = log.lines().filter(|l| !l.split(' ').next().is_some_and(|mail| mail.ends_with("@crewforge.local"))).take(20).collect();
    if !extra.is_empty() {
        bail!("import 分支上有主分支没有的提交，不能重置或删除，请先处理：\n{}", extra.join("\n"));
    }
    Ok(())
}

pub(crate) async fn drop_branch(project: &Project) -> Result<()> {
    if !project.path.join(".git").exists() {
        return Ok(());
    }
    for name in [IMPORT, IMPORT_CHECK] {
        if git(&project.path, &["rev-parse", "-q", "--verify", &format!("refs/heads/{name}")]).await.is_ok() {
            git(&project.path, &["branch", "-q", "-D", name]).await?;
        }
    }
    Ok(())
}

// ---- 接入 ----

const DRAFT_ATTEMPTS: usize = 5;

/// 放框架文件、起草、检查，通过后停下等人看差异。`comment`：看过差异或停下后的意见。
pub async fn adopt<A: Approver>(app: &mut AppData, project: &Project, comment: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let mut now = state(app, project)?;
    if !matches!(now.step, Step::Done | Step::Draft | Step::Review) {
        bail!("要先跑完基线才能接入");
    }
    now.step = Step::Draft;
    now.error.clear();
    app.save_import_state(&project.id, &now)?;
    observer.changed();
    let result = draft(app, project, comment.trim(), approver, observer).await;
    now = state(app, project)?;
    match &result {
        Ok(summary) => {
            now.summary = summary.clone();
            now.step = Step::Review;
        }
        Err(e) => now.error = format!("{e:#}"),
    }
    app.save_import_state(&project.id, &now)?;
    observer.changed();
    result.map(|_| ())
}

async fn draft<A: Approver>(app: &mut AppData, project: &Project, comment: &str, approver: &A, observer: &dyn Observer) -> Result<String> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, IMPORT).await?;
    let mut now = state(app, project)?;
    // 起草过了、停在核对中间：没有新意见就直接接着核对
    if !now.drafted || now.unchecked || !comment.is_empty() {
        let again = now.placed;
        if !again {
            ensure_branch_disposable(app, project).await?;
            reset(&worktree, &now.base).await?;
            place(app, project, &worktree, &mut now).await?;
            app.save_import_state(&project.id, &now)?;
            observer.changed();
        }
        // 没有新意见、上次写的都提交了：先直接重新检查。环境修好了就能过，不用再调用模型
        let mut left = Vec::new();
        let mut passed = false;
        if again && comment.is_empty() && git(&worktree, &["status", "--porcelain"]).await?.is_empty() {
            left = examine(project, &worktree, &now, observer).await?;
            passed = left.is_empty();
        }
        if !passed {
            // 每次都带完整的要求：上次可能还没收到就中断了，或者换了引擎、会话接不上
            let mut instruction = adopt::instruction(&now, project, &today()?);
            if again {
                instruction += "\n\n之前已经起草过一部分，在现有内容上接着改，写好的不用重写。";
            }
            if !left.is_empty() {
                instruction += &format!("\n\n系统检查现在没通过的地方：\n- {}", left.join("\n- "));
            }
            if !comment.is_empty() {
                instruction += &format!("\n\n提出人看过后的意见，优先处理：\n{comment}");
            }
            let mut said = Said::default();
            let result = rounds(app, project, &worktree, &now, instruction, &mut said, approver, observer).await;
            // 没通过也留下说明：之后重新检查通过时，人还看得到写了什么
            if !said.texts.is_empty() {
                now.summary = said.text();
                now.drafted_by = said.by;
                app.save_import_state(&project.id, &now)?;
            }
            result?;
        }
        now.revised = now.drafted && now.reviews.iter().any(|r| r.error.is_empty());
        now.drafted = true;
        now.unchecked = false;
        app.save_import_state(&project.id, &now)?;
        observer.changed();
    }
    cross_check(app, project, &worktree, approver, observer).await?;
    Ok(state(app, project)?.summary)
}

/// 架构师各轮的回复和实际用的模型。都留着：最完整的说明通常在第一轮，后面几轮只讲改了什么。
#[derive(Default)]
struct Said {
    texts: Vec<String>,
    by: String,
}

impl Said {
    fn text(&self) -> String {
        self.texts.join("\n\n---\n\n检查没通过，退回后又改了一次：\n\n")
    }
}

/// 架构师改，系统检查，不通过就退回再改。
#[allow(clippy::too_many_arguments)]
async fn rounds<A: Approver>(app: &mut AppData, project: &Project, worktree: &Path, now: &State, mut instruction: String, said: &mut Said, approver: &A, observer: &dyn Observer) -> Result<()> {
    for attempt in 1.. {
        let request = Request { project, target: IMPORT, role: Role::Architect, instruction: &instruction, mode: Mode::Import, purpose: "import_draft" };
        let found = match session::run(app, &request, approver, &|event| observer.event(Role::Architect, event)).await {
            // 仓库自己的提交检查拦下了（比如限制入口文件的大小）：和系统检查一样退回去改，不绕过它
            Err(e) if e.is::<session::CommitRefused>() => vec![format!("仓库自己的提交检查没通过。{e:#}")],
            Err(e) => return Err(e),
            Ok(out) => {
                if out.result.is_error {
                    bail!("架构师的会话以错误结束：{}", out.result.error_reason());
                }
                said.texts.push(out.result.text.trim().to_string());
                said.by = model_of(app, Role::Architect, &out)?;
                // 看过没通过的原因后一个文件都没改：再退多少次也一样，多半不是文档的问题，给人看它怎么说
                if attempt > 1 && out.changed.is_empty() {
                    bail!("架构师看过没通过的原因后没有改文件，先停下。它的说明：\n{}\n\n没通过的原因：\n{instruction}", out.result.text.trim());
                }
                let found = if out.forbidden.is_empty() {
                    examine(project, worktree, now, observer).await?
                } else {
                    crate::flow::discard(worktree, &out.forbidden).await?;
                    vec![format!("改了不能改的文件，已撤销：{}。其余改动还在，没有提交", out.forbidden.join("、"))]
                };
                if found.is_empty() {
                    return Ok(());
                }
                found
            }
        };
        if attempt == DRAFT_ATTEMPTS {
            bail!("改了 {DRAFT_ATTEMPTS} 次还没通过检查，已写好的留在接入分支上，补充意见后可以继续：\n- {}", found.join("\n- "));
        }
        instruction = format!("系统检查没通过，请改好（能改的文件不变）：\n- {}", found.join("\n- "));
    }
    unreachable!("次数用完时已经返回")
}

/// 这次执行实际用的模型；引擎没报就用设置里的，再没有就用引擎名。
fn model_of(app: &AppData, role: Role, out: &session::Outcome) -> Result<String> {
    // 一次执行可能带着别的小模型，按输出最多的算
    if let Some(m) = out.result.models.iter().max_by_key(|m| m.output) {
        return Ok(m.model.clone());
    }
    Ok(match &out.result.model {
        Some(m) if !m.is_empty() => m.clone(),
        _ => configured(app, role)?,
    })
}

fn configured(app: &AppData, role: Role) -> Result<String> {
    let config = crate::role::load_config(app.root(), role)?;
    Ok(if config.model.is_empty() { config.engine } else { config.model })
}

/// 每个角色用的模型：已经执行过的按实际的，还没有的按设置。
fn models_used(app: &AppData, now: &State) -> Result<Vec<(String, String)>> {
    let mut used = vec![(Role::Architect, now.drafted_by.clone())];
    used.extend(crosscheck::REVIEWERS.map(|role| (role, now.reviews.iter().find(|r| r.role == role.name()).map(|r| r.by.clone()).unwrap_or_default())));
    used.into_iter().map(|(role, by)| Ok((role.name().to_string(), if by.is_empty() { configured(app, role)? } else { by }))).collect()
}

/// 开发和测试各自独立核对 → 意见交架构师处理 → 提意见的角色再看一次。没核对成的只记原因，不挡住导入，由人看着定。
async fn cross_check<A: Approver>(app: &mut AppData, project: &Project, worktree: &Path, approver: &A, observer: &dyn Observer) -> Result<()> {
    let mut now = state(app, project)?;
    for role in crosscheck::REVIEWERS {
        if now.reviews.iter().any(|r| r.role == role.name() && r.error.is_empty()) {
            continue;
        }
        let review = match one_review(app, project, worktree, &now, role, approver, observer).await {
            Ok(review) => review,
            Err(e) if e.to_string() == session::STOPPED => return Err(e),
            Err(e) => Review { role: role.name().into(), error: format!("{e:#}"), ..Review::default() },
        };
        now.reviews.retain(|r| r.role != review.role);
        now.reviews.push(review);
        app.save_import_state(&project.id, &now)?;
        observer.changed();
    }

    let open: Vec<&Review> = now.reviews.iter().filter(|r| r.error.is_empty() && !r.ok && !r.answered).collect();
    if !open.is_empty() {
        let instruction = crosscheck::hand_over(&open);
        let mut said = Said::default();
        rounds(app, project, worktree, &now, instruction, &mut said, approver, observer).await?;
        now.response = said.text();
        now.reviews.iter_mut().filter(|r| r.error.is_empty() && !r.ok).for_each(|r| r.answered = true);
        app.save_import_state(&project.id, &now)?;
        observer.changed();
    }

    for role in crosscheck::REVIEWERS {
        let Some(at) = now.reviews.iter().position(|r| r.role == role.name() && r.answered && r.recheck.is_empty()) else { continue };
        stand(app, project, worktree, Standing::Draft).await?;
        let result = ask(app, project, role, &crosscheck::again(), "import_recheck", approver, observer).await;
        let review = &mut now.reviews[at];
        match result {
            Ok((text, _)) => {
                review.settled = crosscheck::passed(&text);
                review.recheck = text;
            }
            Err(e) if e.to_string() == session::STOPPED => return Err(e),
            Err(e) => review.recheck = format!("没确认成：{e:#}"),
        }
        app.save_import_state(&project.id, &now)?;
        observer.changed();
    }
    // 核对用的工作区用完就删（大仓库很占地方）；要重新核对时会再建。删不掉不影响结果
    let check = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, IMPORT_CHECK);
    if check.exists() {
        let _ = git(&project.path, &["worktree", "remove", "--force", &check.to_string_lossy()]).await;
    }
    Ok(())
}

async fn one_review<A: Approver>(app: &mut AppData, project: &Project, worktree: &Path, now: &State, role: Role, approver: &A, observer: &dyn Observer) -> Result<Review> {
    stand(app, project, worktree, Standing::Before(&now.base)).await?;
    let (own, _) = ask(app, project, role, &crosscheck::independent(role, now), INDEPENDENT, approver, observer).await?;
    let files: Vec<String> = adopt::changes(worktree, &now.base).await?.files.into_iter().map(|c| c.path).filter(|p| DRAFTED.contains(&p.as_str()) && p != adopt::RECORD).collect();
    stand(app, project, worktree, Standing::Draft).await?;
    let (text, by) = ask(app, project, role, &crosscheck::compare(role, now, &files), "import_review", approver, observer).await?;
    Ok(Review { role: role.name().into(), by, own, ok: crosscheck::passed(&text), text, ..Review::default() })
}

/// 核对的角色站在哪个版本上看。
enum Standing<'a> {
    /// 起草之前：文件里没有草稿
    Before(&'a str),
    /// 草稿现在的样子，去掉接入记录（里面是架构师的整份报告）
    Draft,
}

async fn stand(app: &AppData, project: &Project, draft: &Path, standing: Standing<'_>) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, IMPORT_CHECK).await?;
    match standing {
        Standing::Before(base) => reset(&worktree, base).await,
        Standing::Draft => {
            reset(&worktree, &git(draft, &["rev-parse", "HEAD"]).await?).await?;
            if worktree.join(adopt::RECORD).exists() {
                std::fs::remove_file(worktree.join(adopt::RECORD))?;
                adopt::commit(&worktree, "核对用：去掉接入记录").await?;
            }
            Ok(())
        }
    }
}

/// 让核对的角色只读地回答一次。返回回复和实际用的模型。
async fn ask<A: Approver>(app: &mut AppData, project: &Project, role: Role, instruction: &str, purpose: &str, approver: &A, observer: &dyn Observer) -> Result<(String, String)> {
    let request = Request { project, target: IMPORT_CHECK, role, instruction, mode: Mode::ReadOnly, purpose };
    let out = session::run(app, &request, approver, &|event| observer.event(role, event)).await?;
    // 只看不改：改了的撤掉，免得影响下一个角色
    crate::flow::discard(&out.worktree, &out.forbidden).await?;
    if out.result.is_error {
        bail!("{}的会话以错误结束：{}", role.name(), out.result.error_reason());
    }
    let text = out.result.text.trim().to_string();
    if text.is_empty() {
        bail!("{}没有给出结论", role.name());
    }
    let by = model_of(app, role, &out)?;
    Ok((text, by))
}

/// 停掉导入正在进行的执行，包括核对的角色。
pub fn stop(project_id: &str) -> bool {
    session::stop(project_id, IMPORT) | session::stop(project_id, IMPORT_CHECK)
}

/// 放框架文件和系统写的接入记录，提交到接入分支。
async fn place(app: &AppData, project: &Project, worktree: &Path, now: &mut State) -> Result<()> {
    now.own_hook = !adopt::hooks_in_use(project).await?;
    let standards = app.standards(&project.company_id)?;
    let mut done = crewforge_store::scaffold::adopt(worktree, &project.name, &project.description, &project.scope, &standards, now.own_hook)?;
    let record = adopt::record(now);
    if let Some(kept) = done.kept.iter_mut().find(|(p, _)| p == adopt::RECORD) {
        kept.1 = record;
    } else {
        std::fs::write(worktree.join(adopt::RECORD), record)?;
    }
    // 被仓库的 .gitignore 忽略的文件提交不进去，之后的工作区里就没有它们
    let mut args = vec!["check-ignore", "--"];
    args.extend(done.added.iter().map(String::as_str));
    if let Ok(ignored) = git(worktree, &args).await {
        reset(worktree, &now.base).await?;
        bail!("这些要放进仓库的文件被 .gitignore 忽略了，先改 .gitignore 并提交到主分支，再重新调查：{}", ignored.lines().collect::<Vec<_>>().join("、"));
    }
    adopt::commit(worktree, "接入 Crewforge：放入框架文件和接入记录").await?;
    now.placed = true;
    now.kept = done.kept;
    Ok(())
}

/// 系统检查。先查不用运行代码的，都过了再在全新的检出里真跑。可以停止。
async fn examine(project: &Project, worktree: &Path, now: &State, observer: &dyn Observer) -> Result<Vec<String>> {
    observer.changed();
    let (_stoppable, signal) = Stoppable::register(&project.id, IMPORT);
    let work = async {
        let mut found = adopt::write_baselines(worktree, now).await?;
        found.extend(adopt::structure(worktree, project, now).await?);
        if found.is_empty() {
            found = adopt::verify(worktree, now).await?;
        }
        Ok(found)
    };
    tokio::select! {
        biased;
        _ = signal.notified() => Err(anyhow::anyhow!(session::STOPPED)),
        found = work => found,
    }
}

fn today() -> Result<String> {
    let out = std::process::Command::new("date").arg("+%F").output().context("读不到日期")?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// 看过差异后同意：合进主分支，变成普通项目。
pub async fn accept(app: &mut AppData, project: &Project, observer: &dyn Observer) -> Result<()> {
    let mut now = state(app, project)?;
    if now.step != Step::Review {
        bail!("现在没有等你看的接入改动");
    }
    now.error.clear();
    app.save_import_state(&project.id, &now)?;
    let result = merge(app, project, &mut now, observer).await;
    if let Err(e) = &result {
        now.error = format!("{e:#}");
        app.save_import_state(&project.id, &now)?;
    }
    observer.changed();
    result
}

async fn merge(app: &mut AppData, project: &Project, now: &mut State, observer: &dyn Observer) -> Result<()> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, IMPORT).await?;
    crate::flow::ensure_clean(&worktree).await?;
    let main = git(&project.path, &["branch", "--show-current"]).await?;
    if main.is_empty() {
        bail!("项目仓库处于游离 HEAD，请先切回主分支");
    }
    // 起草期间主分支有新提交：先并进来重新检查。冲突不自动解决
    let merged_already = git(&project.path, &["rev-list", "--count", "HEAD..refs/heads/import"]).await? == "0";
    if !merged_already && git(&worktree, &["rev-list", "--count", &format!("HEAD..refs/heads/{main}")]).await? != "0" {
        let main_ref = format!("refs/heads/{main}");
        // 先记下再并：并完检查没过或中断了，下次点同意不能因为“主分支没有新提交”就跳过检查
        now.unchecked = true;
        app.save_import_state(&project.id, now)?;
        if let Err(e) = git_as_system(&worktree, &["merge", "-q", "-m", &format!("Merge {main} into {IMPORT}"), &main_ref]).await {
            let _ = git(&worktree, &["merge", "--abort"]).await;
            return Err(e.context(format!("把 {main} 的新提交并进接入分支时冲突，没有合并。可以重新调查，从最新的 {main} 开始")));
        }
        // 比较的起点跟着换成现在的主分支
        now.base = git(&project.path, &["rev-parse", "HEAD"]).await?;
        app.save_import_state(&project.id, now)?;
    }
    if !merged_already && now.unchecked {
        let found = examine(project, &worktree, now, observer).await?;
        if !found.is_empty() {
            bail!("主分支有新提交，并进来后检查没通过。写下意见让架构师改：\n- {}", found.join("\n- "));
        }
        now.unchecked = false;
        app.save_import_state(&project.id, now)?;
    }
    crate::flow::merge(project, IMPORT, "接入 Crewforge").await?;
    if now.own_hook && git(&project.path, &["config", "core.hooksPath"]).await.is_err() {
        git(&project.path, &["config", "core.hooksPath", ".githooks"]).await?;
    }
    app.finish_import(&project.id)?;
    // 已经合进主分支，工作区和分支都不用留；清不掉不影响使用
    let _ = git(&project.path, &["worktree", "remove", "--force", &worktree.to_string_lossy()]).await;
    let check = crewforge_engine::workspace::WorkspaceManager::new(app.root()).worktree_path(&project.path, IMPORT_CHECK);
    let _ = git(&project.path, &["worktree", "remove", "--force", &check.to_string_lossy()]).await;
    let _ = drop_branch(project).await;
    Ok(())
}
