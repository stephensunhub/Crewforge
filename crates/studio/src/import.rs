//! 已有的目录怎么进 Crewforge（设计见 docs/design-import-project.md）。
//!
//! 预检只看不写；已经是 Crewforge 项目的直接登记；普通仓库登记为“导入中”，再走
//! 只读调查（架构师）→ 人确认结论和命令 → 跑基线（系统）。都在分支 `import` 自己的工作区里做，不写仓库文件。
//! 接入分支（放框架文件、起草文档、合并）还没做。走到哪一步存在 `imports/<项目编号>.json`。

mod baseline;
mod report;

pub use baseline::{Outcome, Status, Verdict};
pub use report::{Command, Report};

use crate::flow::Observer;
use crate::role::Role;
use crate::session::{self, Approver, IMPORT, Mode, Request, Stoppable, git, prepare_worktree};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Basics, Project};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Crewforge 自己建的分支的第一段。现有流程遇到同名分支会直接拿来用，其中几个会重置到主分支。
const RESERVED: &[&str] = &["import", "arch", "upgrade", "review", "aitest", "req", "vibe"];
/// Crewforge 按固定格式读的文档目录。
const FIXED_DOCS: &[&str] = &["docs/需求/", "docs/任务/", "docs/设计/", "docs/用例/", "docs/bug/"];
/// 新建项目时一定会有的文件；缺一个就不能直接登记。
const REQUIRED: &[&str] = &[
    "AGENTS.md", "docs/接入记录.md", "knowledge-map.json", "quality-gates.json", "agent-playbook/core.md",
    "agent-playbook/scripts/check_gates.py", "scripts/check", "scripts/verify",
];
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
        if !fits(file, &git(&real, &["show", &format!("HEAD:{file}")]).await?) {
            foreign.push(*file);
        }
    }
    if !foreign.is_empty() {
        let more = if foreign.len() > 5 { format!(" 等 {} 个", foreign.len()) } else { String::new() };
        view.problems.push(format!("这些文档放在 Crewforge 按固定格式读的目录里，但格式不同，先挪到别的目录：{}{more}", foreign[..foreign.len().min(5)].join("、")));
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
/// 只看文件不够：手工接入过 agent-playbook 的仓库文件也可能齐全，它的 review 等分支却是用户自己的，登记后会被重置。
async fn is_crewforge(root: &Path, tracked: &[&str]) -> Result<bool> {
    if !REQUIRED.iter().all(|f| tracked.contains(f)) {
        return Ok(false);
    }
    let record = git(root, &["show", "HEAD:docs/接入记录.md"]).await?;
    let gates = git(root, &["show", "HEAD:quality-gates.json"]).await?;
    let check = git(root, &["show", "HEAD:scripts/check"]).await?;
    let gates_ok = serde_json::from_str::<Value>(&gates).is_ok_and(|v| v["gates"].is_object());
    Ok(record.lines().any(|l| l.starts_with("框架版本："))
        && gates_ok
        && check.contains("agent-playbook/scripts/check_gates.py")
        && !git(root, &["log", "-1", "--format=%H", "--fixed-strings", &format!("--author={AUTHOR}")]).await?.is_empty())
}

/// 文件名和内容是不是 Crewforge 的写法。
fn fits(path: &str, text: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let numbered = |name: &str| name.split_once('-').is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    if path.starts_with("docs/用例/") {
        text.lines().any(|l| l.starts_with("## C-"))
    } else if path.starts_with("docs/bug/") {
        name.strip_prefix('B').is_some_and(numbered) && text.lines().any(|l| l.starts_with("用例："))
    } else if path.starts_with("docs/需求/") {
        numbered(name) && text.lines().any(|l| l.starts_with("状态："))
    } else {
        numbered(name)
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
    /// 基线跑完了
    Done,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub step: Step,
    /// 调查和基线看的是哪个提交
    pub base: String,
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
    Ok(View {
        verdict: (state.step == Step::Done).then(|| baseline::verdict(&state.outcomes)),
        moved: !state.base.is_empty() && state.base != head,
        checklist: report::checklist().into_iter().map(|(no, name, _)| (no, name)).collect(),
        state,
    })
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

/// `import` 分支上不该有别的提交（这一步只看不写）；有就停下，不重置也不删。仓库已经不在时不用管。
pub(crate) async fn ensure_branch_disposable(app: &AppData, project: &Project) -> Result<()> {
    if !project.path.join(".git").exists() || !has_branch(project).await {
        return Ok(());
    }
    // 主分支可能被改写过（amend、rebase）：分支起点那个提交也不算“别的”
    let base = app.import_state::<State>(&project.id)?.unwrap_or_default().base;
    let mut args = vec!["log", "--oneline", "-20", "refs/heads/import", "--not", "HEAD"];
    if !base.is_empty() {
        args.push(&base);
    }
    let extra = git(&project.path, &args).await?;
    if !extra.is_empty() {
        bail!("import 分支上有主分支没有的提交，不能重置或删除，请先处理：\n{extra}");
    }
    Ok(())
}

pub(crate) async fn drop_branch(project: &Project) -> Result<()> {
    if project.path.join(".git").exists() && has_branch(project).await {
        git(&project.path, &["branch", "-q", "-D", "import"]).await?;
    }
    Ok(())
}
