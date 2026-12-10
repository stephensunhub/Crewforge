//! 任务实施（设计第 5.1 节的 5～8 步）：开发按任务实现（测试在 flow.rs 的“用例”步骤已写好，不能改）→
//! “测试”步骤系统跑完整测试和检查 → 待审（每个需求都要人看过改动）→ 架构师并入现行设计、更新地图并合并。
//! 任务按依赖顺序做，每一步做完都停下等人点“继续”。
//!
//! 需要人的时候停下：待审；开发认为测试有误、或几次都没过时任务标为阻塞，由人决定让测试还是开发处理。
//! 开发说要改架构时也阻塞，由人定：在架构会话改好后继续（`resume_task_after_arch`），或不改、由架构师给出做法（`decline_task_arch`）。

use crate::flow::{self, BUILDING, DONE, MERGE_REVIEW, Observer, READY, TEST};
use crate::role::{self, Role};
use crate::session::{self, Approver, Mode, Outcome, Request, git, prepare_worktree};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{Case, CaseKind, Repo, Requirement, Task, TaskState, Verify};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 测试没失败、开发没通过时最多试几次。
const ATTEMPTS: usize = 3;
const DIFF_LIMIT: usize = 200_000;

pub(crate) struct Work<'a> {
    project: &'a Project,
    id: &'a str,
    pub(crate) worktree: PathBuf,
    pub(crate) branch: String,
    pub(crate) base: String,
}

impl<'a> Work<'a> {
    pub(crate) async fn open(app: &AppData, project: &'a Project, id: &'a str) -> Result<Work<'a>> {
        let (worktree, branch) = prepare_worktree(app.root(), &project.path, id).await?;
        let base = git(&project.path, &["branch", "--show-current"]).await?;
        Ok(Work { project, id, worktree, branch, base })
    }

    fn repo(&self) -> Result<Repo> {
        Repo::open(&self.worktree)
    }

    pub(crate) fn requirement(&self) -> Result<Requirement> {
        self.repo()?.requirement(self.id)
    }

    pub(crate) fn requirement_status(&self) -> Result<String> {
        Ok(self.requirement()?.status)
    }

    async fn changed_since(&self, from: &str) -> Result<Vec<String>> {
        Ok(git(&self.worktree, &["diff", "--name-only", from]).await?.lines().map(str::to_string).collect())
    }

    async fn set_task(&self, task: &str, state: TaskState, reason: Option<&str>) -> Result<()> {
        self.repo()?.set_task_state(task, state, reason)?;
        let name = self.requirement()?.path.file_name().context("需求文件名无效")?.to_owned();
        flow::commit_file(&self.worktree, &self.worktree.join("docs/任务").join(name), &format!("任务 {task}：更新状态")).await
    }
}

/// 实现全部任务：任务清单就绪后点“继续”，或停在实现中时接着做。做完所有任务停在“测试”，等人点“继续”去验证。
pub async fn run<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = drive(app, project, id, None, approver, observer).await;
    flow::record(app, project, id, result, observer)
}

/// 只做这一个任务（依赖的任务都做完了才能做）。做完后停下；任务都做完了就进入“测试”。
pub async fn run_task<A: Approver>(app: &mut AppData, project: &Project, id: &str, task: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = drive(app, project, id, Some(task), approver, observer).await;
    flow::record(app, project, id, result, observer)
}

/// 待审时看过改动，点“继续”。设置或搭骨架中途的待审：接着做；最后的待审：更新地图并合并，需求完成。
pub async fn accept<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let work = Work::open(app, project, id).await?;
        let status = work.requirement()?.status;
        if status != MERGE_REVIEW {
            bail!("现在的状态是“{status}”，没有等你看的改动");
        }
        let open = work.repo()?.tasks(id)?.iter().any(|t| matches!(t.state, TaskState::Pending | TaskState::InProgress));
        app.append_event("merge_accepted", Some(&project.id), json!({"requirement": id}))?;
        observer.changed();
        if open {
            // 中途的待审（比如搭好了测试框架）：看过就接着做，什么都不合并
            flow::set_status(&work.worktree, id, BUILDING).await?;
            return drive(app, project, id, None, approver, observer).await;
        }
        finalize(app, &work, approver, observer).await
    }
    .await;
    flow::record(app, project, id, result, observer)
}

/// 最后一步：并上主分支的新提交，更新地图，标为完成，整个需求分支（设计、用例、测试、实现）一起合进主分支。
async fn finalize<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    flow::ensure_clean(&work.worktree).await?;
    let before = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
    match merge_base(work).await? {
        Synced::UpToDate => {}
        // 两边各自通过的测试合在一起不一定通过：先跑一遍，不过就回到“测试”交给开发
        Synced::Merged => {
            if let Err(e) = check_green(work).await {
                app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": git(&work.worktree, &["rev-parse", "HEAD"]).await?, "by": "merge"}))?;
                flow::set_status(&work.worktree, work.id, TEST).await?;
                bail!("并进主分支（{}）的新提交后，测试没通过，回到“测试”步骤，点继续让开发改：\n{e:#}", work.base);
            }
        }
        Synced::Conflict(files) => return resolve_conflicts(app, work, &before, &files, approver, observer).await,
    }
    update_maps(app, work, approver, observer).await?;
    flow::set_status(&work.worktree, work.id, DONE).await?;
    flow::merge(work.project, &work.branch, &format!("合并需求 {}：完成", work.id)).await?;
    observer.changed();
    Ok(())
}

/// 任务阻塞后，人决定让测试还是开发处理，带上意见。
pub async fn unblock<A: Approver>(
    app: &mut AppData,
    project: &Project,
    id: &str,
    role: Role,
    comment: &str,
    approver: &A,
    observer: &dyn Observer,
) -> Result<()> {
    let result = async {
        if role == Role::Architect {
            bail!("阻塞的任务交给测试或开发处理");
        }
        let work = Work::open(app, project, id).await?;
        let task = blocked_task(&work, id)?;
        reopen(app, &work, &task.id, role, comment).await?;
        observer.changed();
        drive(app, project, id, Some(&task.id), approver, observer).await
    }
    .await;
    flow::record(app, project, id, result, observer)
}

fn blocked_task(work: &Work<'_>, id: &str) -> Result<Task> {
    work.repo()?.tasks(id)?.into_iter().find(|t| t.state == TaskState::Blocked).context("没有阻塞的任务")
}

/// 阻塞的任务回到进行中，记下从哪一步重新做和人的意见：交给测试就先让测试按意见核对测试，再实现。
async fn reopen(app: &mut AppData, work: &Work<'_>, task: &str, role: Role, comment: &str) -> Result<()> {
    work.set_task(task, TaskState::InProgress, None).await?;
    let phase = if role == Role::Tester { "test" } else { "implement" };
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": task, "phase": phase, "comment": comment}))?;
    Ok(())
}

/// 开发说要改架构而阻塞的任务。
fn arch_blocked(work: &Work<'_>, id: &str) -> Result<(Task, String)> {
    let task = blocked_task(work, id)?;
    let reason = task.blocked.clone().unwrap_or_default();
    let Some(why) = reason.strip_prefix(flow::ARCH_PREFIX) else { bail!("任务 {} 不是因为要改架构而阻塞的", task.id) };
    let why = why.trim().to_string();
    Ok((task, why))
}

/// 任务要改架构，架构会话里已经改好：把主分支（新的总体设计）并进需求分支，交给测试按最新的总体设计核对测试，再实现。
pub async fn resume_task_after_arch<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let work = Work::open(app, project, id).await?;
        let (task, _) = arch_blocked(&work, id)?;
        sync_with_base(&work).await?;
        app.append_event("task_arch_resumed", Some(&project.id), json!({"requirement": id, "task": task.id}))?;
        let comment = "总体设计已经在架构会话里按需要改好（docs/技术设计/总体设计.md），请按最新的总体设计重新确认测试和实现。";
        reopen(app, &work, &task.id, Role::Tester, comment).await?;
        observer.changed();
        drive(app, project, id, Some(&task.id), approver, observer).await
    }
    .await;
    flow::record(app, project, id, result, observer)
}

/// 任务要改架构，人选了按架构师的评估换做法（不改架构、不改设计）：评估作为意见交给开发，任务回到进行中，停下等人点继续再实现。
/// 评估已经做过（提出时自动做），这里不再调用架构师；没有评估或评估没做成时先重做评估。
pub async fn decline_task_arch<A: Approver>(app: &mut AppData, project: &Project, id: &str, _approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let work = Work::open(app, project, id).await?;
        let (task, _) = arch_blocked(&work, id)?;
        let Some(assessment) = crate::assess::latest(app, project, id, Some(&task.id))?.filter(|a| a.error.is_empty()) else {
            bail!("还没有架构师的评估，先重做评估");
        };
        app.append_event("task_arch_declined", Some(&project.id), json!({"requirement": id, "task": task.id}))?;
        let comment = format!("提出人决定不改架构、不改设计，按现有的总体设计和已批准的设计做，不要再提需要改架构。架构师的评估：\n{}", assessment.text);
        reopen(app, &work, &task.id, Role::Developer, &comment).await?;
        observer.changed();
        Ok(())
    }
    .await;
    flow::record(app, project, id, result, observer)
}

/// 旧版“不改架构”时架构师回复“需要改设计”留下的阻塞原因；这样阻塞的任务仍可退回设计（`flow::reopen_design`）
pub const REDESIGN_PREFIX: &str = "不改架构就要改设计（架构师）：";

/// 等人看的改动内容。
pub async fn diff(app: &AppData, project: &Project, id: &str) -> Result<String> {
    let work = Work::open(app, project, id).await?;
    let text = git(&work.worktree, &["diff", &format!("{}...{}", work.base, work.branch)]).await?;
    if text.chars().count() <= DIFF_LIMIT {
        return Ok(text);
    }
    let head: String = text.chars().take(DIFF_LIMIT).collect();
    Ok(format!("{head}\n…（改动太大，只显示前面部分，完整内容到工作区 {} 里看）", work.worktree.display()))
}

/// 写用例和测试时记下的提交：之后测试文件不能再有变化。老需求没有记过就以现在为准记一次。
fn tests_commit(app: &AppData, project: &Project, id: &str) -> Option<String> {
    app.events().ok()?.events.into_iter().rev().find(|e| e.kind == "tests_ready" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id).and_then(|e| e.data["commit"].as_str().map(str::to_string))
}

/// 这个需求要自动验证的用例编号。
pub(crate) fn auto_cases(work: &Work<'_>, id: &str) -> Result<Vec<String>> {
    let requirement = work.requirement()?;
    Ok(work.repo()?.cases()?.into_iter().filter(|c| c.verify == Verify::Auto && (c.requirements.iter().any(|r| r == id) || requirement.cases.contains(&c.id))).map(|c| c.id).collect())
}

/// 测试分两层（见 docs/决策记录/测试分单元和集成两层.md）：单元层跑单元门禁的命令（quality-gates.json 的 unit），
/// 集成层跑 scripts/e2e（像用户一样操作真实的产品：浏览器、桌面应用、模拟器或真实进程，用什么由总体设计定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Unit,
    Integration,
}

impl Layer {
    pub const ALL: [Layer; 2] = [Layer::Unit, Layer::Integration];

    /// 事件和接口里用的键
    pub fn key(self) -> &'static str {
        match self {
            Layer::Unit => "unit",
            Layer::Integration => "integration",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Layer::Unit => "单元",
            Layer::Integration => "集成",
        }
    }

    pub fn from_key(key: &str) -> Result<Layer> {
        Layer::ALL.into_iter().find(|l| l.key() == key).with_context(|| format!("不认识的测试层：{key}"))
    }

    /// 用例声明的类型对应哪一层
    pub fn of(kind: CaseKind) -> Layer {
        match kind {
            CaseKind::Unit => Layer::Unit,
            CaseKind::Integration => Layer::Integration,
        }
    }
}

/// 跑一层测试的结果。
pub(crate) struct LayerRun {
    pub results: BTreeMap<String, &'static str>,
    pub command: String,
    /// 命令失败、输出里一条用例都认不出：这一层没跑起来（比如端口被占、浏览器没装），原因和输出末尾
    pub not_run: Option<String>,
    /// 命令的退出码是不是 0
    pub ok: bool,
    /// 输出末尾
    pub tail: String,
}

/// 测试步骤等处集成层没通过：没跑起来（环境问题，停下由人处理），或有测试失败（交给开发）。
#[derive(Debug)]
pub(crate) struct IntegrationFailed {
    pub not_run: bool,
    /// 失败的用例编号
    pub failed: Vec<String>,
    /// 这次每条用例的结果（记下给用例页看）
    pub results: BTreeMap<String, &'static str>,
    pub detail: String,
}

impl std::fmt::Display for IntegrationFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for IntegrationFailed {}

/// 运行这个需求的一层测试，按测试名里的用例编号记下每条用例的结果。在需求分支上跑。
/// 不改任何文件、不改状态；测试失败不算出错，失败就是结果。
pub async fn run_cases(app: &mut AppData, project: &Project, id: &str, layer: Layer, headed: bool, observer: &dyn Observer) -> Result<()> {
    let dir = flow::current_dir(app.root(), project, id);
    let repo = Repo::open(&dir)?;
    let requirement = repo.requirement(id)?;
    let mine: Vec<_> = repo.cases()?.into_iter().filter(|c| c.verify == Verify::Auto && (c.requirements.iter().any(|r| r == id) || requirement.cases.contains(&c.id))).collect();
    if mine.is_empty() {
        bail!("这个需求还没有要自动验证的用例");
    }
    let run = run_layer_with(&dir, &mine, layer, headed).await?;
    // 没跑起来时不记每条的结果，免得把上次的结果盖成“没有结果”，只记原因
    let results = if run.not_run.is_some() { Default::default() } else { run.results };
    app.append_event("case_results", Some(&project.id), json!({"requirement": id, "layer": layer.key(), "results": results, "commands": [run.command], "not_run": run.not_run}))?;
    observer.changed();
    Ok(())
}

/// 在 `dir` 里跑一层测试，返回 `cases` 里每条用例的结果。`cases` 只放要自动验证的用例。
pub(crate) async fn run_layer(dir: &Path, cases: &[Case], layer: Layer) -> Result<LayerRun> {
    run_layer_with(dir, cases, layer, false).await
}

/// 同 `run_layer`；`headed` 时集成层带上 `HEADED_ENV`（人手动运行、要看着跑的时候）。
pub(crate) async fn run_layer_with(dir: &Path, cases: &[Case], layer: Layer, headed: bool) -> Result<LayerRun> {
    let command = match layer {
        Layer::Unit => {
            let gate = gate(dir)?.context("项目还没有接入单元测试命令（quality-gates.json 的 unit 门禁）")?;
            if !gate.build.is_empty() {
                let (ok, output) = shell_full(dir, &gate.build).await?;
                if !ok {
                    bail!("编译没通过，没法运行测试。输出末尾：\n{}", tail(&output));
                }
            }
            gate.command
        }
        Layer::Integration => {
            if !dir.join("scripts/e2e").is_file() {
                bail!("项目还没有 scripts/e2e（集成测试：像用户一样操作真实的产品）");
            }
            "scripts/e2e".to_string()
        }
    };
    let (ok, output) = shell_with(dir, &command, headed && layer == Layer::Integration).await?;
    let ids: Vec<String> = cases.iter().map(|c| c.id.clone()).collect();
    let results = crate::results::parse(&output, &ids);
    let not_run = (!ok && results.values().all(|r| *r == crate::results::UNKNOWN)).then(|| format!("{command} 没跑起来（退出码不是 0，输出里认不出任何用例）。输出末尾：\n{}", tail(&output)));
    Ok(LayerRun { results, command, not_run, ok, tail: tail(&output) })
}

/// e2e 门禁是不是“已接入”：接入了，集成用例才必须有集成层的测试。
pub(crate) fn e2e_gate_on(worktree: &Path) -> Result<bool> {
    let text = std::fs::read_to_string(worktree.join("quality-gates.json")).context("无法读取 quality-gates.json")?;
    let all: Value = serde_json::from_str(&text).context("quality-gates.json 格式有误")?;
    Ok(all["gates"]["e2e"]["status"].as_str() == Some("已接入"))
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

/// 返回 (是否成功, 完整输出)。
async fn shell_full(dir: &Path, command: &str) -> Result<(bool, String)> {
    shell_with(dir, command, false).await
}

/// 集成测试“显示界面”的约定：设了这个环境变量（值为 1），scripts/e2e 用看得见的方式操作产品（比如浏览器开窗口），
/// 整轮只开一个窗口、测试在里面顺序跑，不每个测试开关窗口抢焦点。
/// 只在人手动运行时传；流程里自动跑的一律不传。
pub const HEADED_ENV: &str = "CREWFORGE_HEADED";

/// 项目支不支持 `HEADED_ENV`：仓库里的脚本或配置有没有读这个变量（文档里提到不算，项目模板的 AGENTS.md 就写着这个约定）。
/// 不支持时勾了“显示界面”也照常在后台跑，界面要说出来。
pub fn headed_supported(dir: &Path) -> bool {
    std::process::Command::new("git").args(["grep", "-q", HEADED_ENV, "--", ".", ":(exclude)*.md"]).current_dir(dir).status().is_ok_and(|s| s.success())
}

async fn shell_with(dir: &Path, command: &str, headed: bool) -> Result<(bool, String)> {
    let mut cmd = tokio::process::Command::new("sh");
    cmd.arg("-c").arg(command).current_dir(dir).env("PYTHONDONTWRITEBYTECODE", "1");
    if headed {
        cmd.env(HEADED_ENV, "1");
    } else {
        cmd.env_remove(HEADED_ENV);
    }
    let out = cmd.output().await.with_context(|| format!("无法运行 {command}"))?;
    Ok((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)))
}

/// 每次只做当前这一步：实现（全部或一个任务）→ 停在测试；测试 → 停在待审。
async fn drive<A: Approver>(app: &mut AppData, project: &Project, id: &str, only: Option<&str>, approver: &A, observer: &dyn Observer) -> Result<()> {
    let work = Work::open(app, project, id).await?;
    let requirement = work.requirement()?;
    match requirement.status.as_str() {
        READY => {
            // 开始实施前再并一次主分支：拆任务之后别的需求可能又合进去了（冲突时停下，列出文件）
            sync_with_base(&work).await?;
            flow::set_status(&work.worktree, id, BUILDING).await?;
            observer.changed();
        }
        BUILDING => {}
        TEST => return test_step(app, &work, approver, observer).await,
        DONE => {
            flow::merge(project, &work.branch, &format!("合并需求 {id}")).await?;
            return Ok(());
        }
        MERGE_REVIEW => return Ok(()),
        other => bail!("现在的状态是“{other}”，任务清单通过后才能实施"),
    }
    let arch = requirement.level == flow::ARCH_LEVEL;
    if !arch {
        // 老需求没有先写测试：先让测试补上
        ensure_tests(app, &work, approver, observer).await?;
        // 项目还没有测试命令：先让开发搭好，配置改动停下给人看
        if gate(&work.worktree)?.is_none() {
            setup_tests(app, &work, Role::Developer, Mode::Setup, approver, observer).await?;
            observer.changed();
            return Ok(());
        }
        // 这个需求有集成用例，e2e 门禁却还没接入：先让开发接好（同上，配置改动停下给人看）
        if needs_integration(&work)? && !e2e_gate_on(&work.worktree)? {
            setup_e2e(app, &work, approver, observer).await?;
            observer.changed();
            return Ok(());
        }
    }

    let mut ran_any = false;
    loop {
        let tasks = work.repo()?.tasks(id)?;
        if let Some(blocked) = tasks.iter().find(|t| t.state == TaskState::Blocked) {
            bail!("任务 {} 阻塞：{}。请决定让测试还是开发处理", blocked.id, blocked.blocked.clone().unwrap_or_default());
        }
        let finished = |dep: &String| tasks.iter().any(|t| &t.id == dep && matches!(t.state, TaskState::Done | TaskState::Cancelled));
        let open: Vec<&Task> = tasks.iter().filter(|t| matches!(t.state, TaskState::Pending | TaskState::InProgress)).collect();
        let pick = match only {
            // 单个任务：只做这一个，之后不再往下
            Some(wanted) if ran_any => {
                let _ = wanted;
                None
            }
            Some(wanted) => {
                let task = tasks.iter().find(|t| t.id == wanted).with_context(|| format!("任务不存在：{wanted}"))?;
                if matches!(task.state, TaskState::Done | TaskState::Cancelled) {
                    bail!("任务 {wanted} 已经完成了");
                }
                if let Some(dep) = task.depends.iter().find(|d| !finished(d)) {
                    bail!("任务 {wanted} 依赖的 {dep} 还没做完，先做它");
                }
                Some(task)
            }
            None => open.iter().find(|t| t.state == TaskState::InProgress).or_else(|| open.iter().find(|t| t.depends.iter().all(finished))).copied(),
        };
        let Some(task) = pick else {
            if only.is_none() && !open.is_empty() {
                bail!("剩下的任务互相依赖，没有可以开始的：{}", open.iter().map(|t| t.id.as_str()).collect::<Vec<_>>().join("、"));
            }
            break;
        };
        let task = task.clone();
        if arch {
            // 骨架需求：架构师亲自做，不写测试先行
            build_scaffold_task(app, &work, &task, approver, observer).await?;
        } else {
            build_task(app, &work, &task, approver, observer).await?;
        }
        observer.changed();
        ran_any = true;
    }

    // 还有没做的任务就停在这里，等人继续；都做完了：骨架需求自己检查并给人看，其他需求进入“测试”
    let remaining = work.repo()?.tasks(id)?.iter().any(|t| matches!(t.state, TaskState::Pending | TaskState::InProgress));
    if remaining {
        return Ok(());
    }
    if arch {
        // 骨架做完：测试门禁要接上并通过；合并前一定给人看一次
        if gate(&work.worktree)?.is_none() {
            setup_tests(app, &work, Role::Architect, Mode::Scaffold, approver, observer).await?;
            return Ok(());
        }
        check_green(&work).await.map_err(|e| e.context("骨架做完后检查没通过"))?;
        flow::set_status(&work.worktree, id, MERGE_REVIEW).await?;
    } else {
        flow::set_status(&work.worktree, id, TEST).await?;
    }
    observer.changed();
    Ok(())
}

/// 测试：所有任务做完后跑完整的单元测试和项目检查。没过让开发改实现（最多几次），过了就进入待审。
async fn test_step<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    let test_commit = tests_commit(app, work.project, work.id).unwrap_or_default();
    let mut reason = String::new();
    let mut failed: Vec<String> = Vec::new();
    for attempt in 0..=ATTEMPTS {
        match check_layers(work).await {
            Ok(run) => {
                if let Some(run) = run {
                    record_integration(app, work, &run.results)?;
                }
                flow::set_status(&work.worktree, work.id, MERGE_REVIEW).await?;
                observer.changed();
                return Ok(());
            }
            Err(e) => {
                if let Some(f) = e.downcast_ref::<IntegrationFailed>() {
                    record_integration(app, work, &f.results)?;
                    // 没跑起来是环境问题（端口、浏览器、模拟器），开发改代码解决不了：停下由人处理
                    if f.not_run {
                        bail!("{}", f.detail);
                    }
                    failed = f.failed.clone();
                } else {
                    failed.clear();
                }
                reason = format!("{e:#}");
            }
        }
        if attempt == ATTEMPTS {
            break;
        }
        let instruction = format!(
            "所有任务都做完了，但系统跑完整的测试和检查（单元测试、集成测试、scripts/verify）没通过，请改实现（不要改测试和用例）：\n{reason}\n\n\
             如果你认为是测试或用例本身写错了，不要改实现去迁就，回复以“测试有误：”开头，写明是哪条用例、为什么。"
        );
        let out = execute(app, work, work.id, Role::Developer, &instruction, Mode::Normal, "implement", approver, observer).await?;
        if out.result.is_error {
            bail!("开发的会话以错误结束（{}）", out.result.subtype);
        }
        if let Some(why) = out.result.text.trim_start().strip_prefix("测试有误") {
            let why = why.trim_start_matches(['：', ':']).trim();
            return dispute_in_test_step(app, work, why, &failed, &reason, approver, observer).await;
        }
        if !out.forbidden.is_empty() && !test_commit.is_empty() {
            for path in &out.forbidden {
                restore(work, &test_commit, path).await?;
            }
            app.append_event("forbidden_restored", Some(&work.project.id), json!({"requirement": work.id, "files": out.forbidden}))?;
        }
        note_waivers(app, work, &out).await?;
        if !test_commit.is_empty() {
            let touched: Vec<String> = work.changed_since(&test_commit).await?.into_iter().filter(|p| role::is_test(p) || p.starts_with("docs/用例/")).collect();
            if !touched.is_empty() {
                bail!("测试或用例在写完后被改过：{}。请决定是让测试核对测试，还是让开发改实现", touched.join("、"));
            }
        }
    }
    bail!("测试没通过，开发改了 {ATTEMPTS} 次仍不行：{reason}")
}

/// 测试步骤里跑出的集成层结果记进这个需求的用例结果（需求树、用例详情看得到）。
fn record_integration(app: &mut AppData, work: &Work<'_>, results: &BTreeMap<String, &'static str>) -> Result<()> {
    app.append_event("case_results", Some(&work.project.id), json!({"requirement": work.id, "layer": Layer::Integration.key(), "results": results, "commands": ["scripts/e2e"], "by": "test_step"}))
}

/// 测试步骤里开发认为测试有误：失败的用例属于这个需求的某个任务时，把那个任务标为阻塞、回到实施中，走架构师评估；
/// 失败的用例不属于这个需求的任务（比如别的需求已经合进主分支的测试）时，没有任务可挂，停下由人处理。
#[allow(clippy::too_many_arguments)]
async fn dispute_in_test_step<A: Approver>(app: &mut AppData, work: &Work<'_>, why: &str, failed: &[String], reason: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let ids: Vec<String> = work.repo()?.cases()?.into_iter().map(|c| c.id).collect();
    // 失败的用例：集成层直接给出的，加上单元层输出里认出的失败
    let mut failing: Vec<String> = failed.to_vec();
    for (id, r) in crate::results::parse(reason, &ids) {
        if r == crate::results::FAILED && !failing.contains(&id) {
            failing.push(id);
        }
    }
    // 开发点名的优先
    let named: Vec<String> = failing.iter().filter(|id| crate::results::appears(why, id)).cloned().collect();
    let candidates = if named.is_empty() { failing.clone() } else { named };
    let task = work.repo()?.tasks(work.id)?.into_iter().find(|t| t.cases.iter().any(|c| candidates.contains(c)));
    let Some(task) = task else {
        let which = if candidates.is_empty() { "认不出是哪条用例".to_string() } else { format!("失败的用例 {} 不属于这个需求的任务", candidates.join("、")) };
        bail!("开发认为测试有误：{why}\n{which}，没法按任务处理，请你决定：可以用对话模式修，或另提一个修缺陷的需求。");
    };
    app.append_event(crate::assess::TEST_DISPUTED, Some(&work.project.id), json!({"requirement": work.id, "reason": why, "task": task.id}))?;
    // 回到实施中，阻塞卡片在那里
    flow::set_status(&work.worktree, work.id, BUILDING).await?;
    let stopped = block(app, work, &task.id, &format!("{}{why}", crate::assess::TEST_DISPUTE_PREFIX)).await;
    observer.changed();
    let proposal = crate::assess::Proposal { id: work.id, task: Some((&task.id, &task.title)), by: Role::Developer, reason: why, kind: crate::assess::Kind::TestDispute };
    crate::assess::run(app, work.project, &proposal, approver, observer).await?;
    stopped.map(|_| ())
}

/// 任务都做完后让架构师把需求设计并进现行设计，并对照实际代码更新两张地图（设计第 5.1 节第 8 步）。
async fn update_maps<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    let design = flow::design_path(&work.repo()?.requirement(work.id)?)?;
    let mut instruction = format!(
        "这个需求的任务都做完了。对照实际代码和用例做两件事：\n\
         1. 把需求设计 {design}（没有这个文件就跳过）里实际落地的内容并进 docs/技术设计/ 下的现行设计（按主题分文件，只写系统现在怎么运作，没有就新建）；需求设计本身不改。\n\
         2. 核对并更新 docs/技术地图.md 和 docs/业务地图.md（没有就新建）。\n\
         只改这些文档和相关链接，不改代码、测试、用例和状态；总体设计（docs/技术设计/总体设计.md）不在这里改，只有架构会话能改；确实不用改时说明原因。",
    );
    let mut reason = String::new();
    for _ in 0..2 {
        let out = execute(app, work, work.id, Role::Architect, &instruction, Mode::Normal, "maps", approver, observer).await?;
        ensure_ok(&out, Role::Architect)?;
        let problems = crewforge_store::maps::problems(&work.worktree);
        reason = if problems.is_empty() {
            match check_green(work).await {
                Ok(()) => return Ok(()),
                Err(e) => format!("{e:#}"),
            }
        } else {
            problems.join("\n")
        };
        instruction = format!("系统检查没通过，请改地图：\n{reason}");
    }
    bail!("任务都做完了，但地图没更新好，点“继续”重试：{reason}")
}

/// 主分支有新提交（别的需求合进来了）时先并到需求分支上。
pub(crate) async fn sync_with_base(work: &Work<'_>) -> Result<()> {
    if let Synced::Conflict(files) = merge_base(work).await? {
        let _ = git(&work.worktree, &["merge", "--abort"]).await;
        bail!("把 {} 并到需求分支时冲突，请在 {} 里手工处理。冲突的文件：{}", work.base, work.worktree.display(), files.join("、"));
    }
    Ok(())
}

/// 把主分支并进需求分支的结果。
enum Synced {
    /// 主分支没有新提交
    UpToDate,
    /// 并进来了，没有冲突
    Merged,
    /// 停在冲突状态（没有中止），带有冲突的文件
    Conflict(Vec<String>),
}

async fn merge_base(work: &Work<'_>) -> Result<Synced> {
    if git(&work.worktree, &["rev-list", "--count", &format!("HEAD..{}", work.base)]).await? == "0" {
        return Ok(Synced::UpToDate);
    }
    flow::ensure_clean(&work.worktree).await?;
    let merged = git(&work.worktree, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "merge", "-q", "--no-edit", &work.base]).await;
    let Err(e) = merged else { return Ok(Synced::Merged) };
    let files: Vec<String> = git(&work.worktree, &["diff", "--name-only", "--diff-filter=U"]).await?.lines().map(str::to_string).collect();
    if files.is_empty() {
        // 不是冲突（比如未跟踪文件会被覆盖）：中止，原样报错
        let _ = git(&work.worktree, &["merge", "--abort"]).await;
        return Err(e.context(format!("把 {} 并到需求分支失败，请在 {} 里手工处理", work.base, work.worktree.display())));
    }
    Ok(Synced::Conflict(files))
}

const MERGE_HUMAN_PREFIX: &str = "合并冲突要人定：";

/// 最后合并时并主分支有冲突：交给开发按“主分支为准，这个需求去适配”解决，解决后回到“测试”步骤。
/// 解决不了、出错、改了不能改的文件时撤销这次合并，需求分支回到合并前，停下由人处理。
async fn resolve_conflicts<A: Approver>(app: &mut AppData, work: &Work<'_>, before: &str, files: &[String], approver: &A, observer: &dyn Observer) -> Result<()> {
    app.append_event("merge_conflict", Some(&work.project.id), json!({"requirement": work.id, "files": files}))?;
    let theirs = git(&work.worktree, &["rev-parse", "MERGE_HEAD"]).await?;
    let instruction = format!(
        "把主分支（{base}）并进这个需求分支时有冲突，合并停在冲突状态。有冲突的文件：\n{list}\n\n\
         请解决冲突并提交这次合并（解决后 git add，再 git commit --no-edit）。规则：已经合进主分支的为准，这个需求去适配它。\
         主分支上已有的实现、接口、测试和用例不推倒重来；这个需求里和它重复的部分删掉，改成用主分支上的；两边都要的内容合在一起。\
         这一次可以改有冲突的文件（包括测试、用例和文档），实现代码可以按需要改；没有冲突的测试和用例不能改。不要运行 git merge --abort、reset 或 rebase。\n\
         如果按这个规则解决不了（比如两边的业务规则互相矛盾），什么文件都不要改，回复第一行写“{MERGE_HUMAN_PREFIX}”，之后写原因。",
        base = work.base,
        list = files.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")
    );
    let outcome = execute(app, work, work.id, Role::Developer, &instruction, Mode::Merge, "merge", approver, observer).await;
    let problem = match &outcome {
        Err(e) => Some(format!("{e:#}")),
        Ok(out) if out.result.is_error => Some(format!("开发的会话以错误结束（{}）", out.result.subtype)),
        Ok(out) if out.result.text.trim_start().starts_with(MERGE_HUMAN_PREFIX) => Some(format!("开发认为{}", out.result.text.trim())),
        Ok(out) if !out.forbidden.is_empty() => Some(format!("开发解决冲突时改了不能改的文件：{}", out.forbidden.join("、"))),
        Ok(_) => unresolved(work, &theirs, files).await?,
    };
    if let Some(problem) = problem {
        // 撤销这次合并：工作区合并前是干净的（merge_base 检查过），这里丢掉的只有并进来的内容和解决冲突的改动
        git(&work.worktree, &["reset", "-q", "--hard", before]).await?;
        git(&work.worktree, &["clean", "-q", "-fd"]).await?;
        bail!("{problem}\n合并已撤销，需求分支回到合并前。冲突的文件：{}", files.join("、"));
    }
    // 解决冲突时改了的测试、用例和文档，待审时列给人看
    let reviewed: Vec<&String> = files.iter().filter(|f| role::is_test(f) || f.starts_with("docs/")).collect();
    let head = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
    app.append_event("merge_resolved", Some(&work.project.id), json!({"requirement": work.id, "files": files, "reviewed": reviewed, "commit": head}))?;
    // 合并后的测试和用例是新的基准：之后“测试”步骤只拦这之后的改动
    app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": head, "by": "merge"}))?;
    flow::set_status(&work.worktree, work.id, TEST).await?;
    observer.changed();
    Ok(())
}

/// 冲突有没有解决完并提交成合并；没有就返回原因。
async fn unresolved(work: &Work<'_>, theirs: &str, files: &[String]) -> Result<Option<String>> {
    if git(&work.worktree, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).await.is_ok() {
        return Ok(Some("冲突没有解决完，合并还没提交".into()));
    }
    let parents = git(&work.worktree, &["rev-list", "--parents", "-n", "1", "HEAD"]).await?;
    if !parents.split_whitespace().skip(1).any(|p| p == theirs) {
        return Ok(Some("没有提交成合并（最新的提交里没有主分支）".into()));
    }
    let marked: Vec<&String> = files.iter().filter(|f| std::fs::read_to_string(work.worktree.join(f)).is_ok_and(|t| t.lines().any(|l| l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> ")))).collect();
    if !marked.is_empty() {
        return Ok(Some(format!("这些文件里还留着冲突标记：{}", marked.iter().map(|f| f.as_str()).collect::<Vec<_>>().join("、"))));
    }
    Ok(None)
}

pub(crate) struct Gate {
    command: String,
    /// 能和测试分开的构建命令；没有构建步骤的语言留空
    build: String,
}

/// 单元门禁的测试命令；没接入时是 None。
pub(crate) fn unit_command(worktree: &Path) -> Result<Option<String>> {
    Ok(gate(worktree)?.map(|g| g.command))
}

/// 单元测试门禁；还是“待定”时返回 None。
pub(crate) fn gate(worktree: &Path) -> Result<Option<Gate>> {
    let text = std::fs::read_to_string(worktree.join("quality-gates.json")).context("无法读取 quality-gates.json")?;
    let all: Value = serde_json::from_str(&text).context("quality-gates.json 格式有误")?;
    let unit = &all["gates"]["unit"];
    match unit["status"].as_str() {
        Some("已接入") => Ok(Some(Gate {
            command: unit["command"].as_str().unwrap_or_default().into(),
            build: unit["build_command"].as_str().unwrap_or_default().into(),
        })),
        Some("不适用") => bail!("单元测试门禁标为“不适用”，没法按先测试后实现来做任务"),
        _ => Ok(None),
    }
}

/// 骨架需求里的一个任务：由架构师亲自做。
async fn build_scaffold_task<A: Approver>(app: &mut AppData, work: &Work<'_>, task: &Task, approver: &A, observer: &dyn Observer) -> Result<()> {
    if task.state != TaskState::InProgress {
        work.set_task(&task.id, TaskState::InProgress, None).await?;
        observer.changed();
    }
    let design = flow::design_path(&work.requirement()?)?;
    let instruction = format!(
        "这个任务由你亲自搭：{} {}。按总体设计（docs/技术设计/总体设计.md）和这个需求的设计 {design}，建工程结构、配置和脚本。\n\
         需要单元测试的：建一个能通过的冒烟测试，把测试命令接进 scripts/check，在 quality-gates.json 把 unit 标为“已接入”，填 command、entry、count_pattern、injection（真的故意弄失败一次确认 check 非零退出；需要编译的语言另填 build_command）；在 knowledge-map.json 登记代码目录和对应文档。\n\
         需要集成测试的：按总体设计技术栈表里“集成测试”一行写的方式（浏览器、真实的桌面应用、模拟器或真实进程），把 scripts/e2e 搭成能启动真实产品并跑一个冒烟用例，测试名或描述里带用例编号；支持环境变量 CREWFORGE_HEADED=1 时用看得见的方式运行（浏览器开窗口，整轮只开一个窗口，测试在里面一个接一个地跑（比如复用同一个浏览器窗口、每个测试开新标签页，测试之间清空存储保持隔离），不要每个测试开关一个窗口、反复抢焦点），没设时不显示；跑得通后在 quality-gates.json 把 e2e 标为“已接入”。\n\
         只搭骨架，不实现业务功能，不改总体设计。做完运行 scripts/check。",
        task.id, task.title
    );
    let out = execute(app, work, &task.id, Role::Architect, &instruction, Mode::Scaffold, "scaffold", approver, observer).await?;
    ensure_ok(&out, Role::Architect)?;
    work.set_task(&task.id, TaskState::Done, None).await
}

/// 项目还没有测试命令：由指定的角色搭好，配置改动停下给人看。
async fn setup_tests<A: Approver>(app: &mut AppData, work: &Work<'_>, role: Role, mode: Mode, approver: &A, observer: &dyn Observer) -> Result<()> {
    let instruction = "这个项目还没有单元测试命令。按技术地图和技术设计里定的技术栈搭好：\n\
        1. 建最小的工程结构和一个能通过的冒烟测试；\n\
        2. 把测试命令接进 scripts/check；\n\
        3. 在 quality-gates.json 把 unit 标为“已接入”，填 command、entry、count_pattern、injection（真的故意弄失败一次确认 check 非零退出）；需要编译的语言另填 build_command（只构建不跑测试，包括测试代码的编译）；\n\
        4. 在 knowledge-map.json 登记代码目录和对应文档。\n不要实现业务功能。做完运行 scripts/check。";
    let out = execute(app, work, work.id, role, instruction, mode, "setup", approver, observer).await?;
    ensure_ok(&out, role)?;
    if gate(&work.worktree)?.is_none() {
        bail!("{}没有把单元测试门禁接上。它的回复：{}", role.name(), out.result.text);
    }
    // 用例阶段写好的红灯测试还在分支上：验证框架时先把它们挪开，验完放回
    let parked = park_red_tests(app, work).await?;
    let checked = check_green(work).await;
    for (from, to) in &parked {
        std::fs::rename(to, from)?;
    }
    checked.map_err(|e| e.context("测试框架搭好后检查没通过"))?;
    note_waivers(app, work, &out).await?;
    flow::set_status(&work.worktree, work.id, MERGE_REVIEW).await?;
    if tests_commit(app, work.project, work.id).is_some() {
        // 框架里新增的冒烟测试等不算“测试被改”：以搭好之后为准
        let commit = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
        app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": commit}))?;
    }
    Ok(())
}

/// 这个需求有没有类型为“集成”的自动用例。
fn needs_integration(work: &Work<'_>) -> Result<bool> {
    let mine = auto_cases(work, work.id)?;
    Ok(work.repo()?.cases()?.iter().any(|c| c.kind == CaseKind::Integration && mine.contains(&c.id)))
}

/// 需求有集成用例、e2e 门禁还没接入：由开发按总体设计接好 e2e 门禁，配置改动停下给人看。
/// 接好的标准是集成测试真的跑得起来；主分支上本来就有的失败不挡接入，留到“测试”步骤交给开发处理。
async fn setup_e2e<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    let instruction = "这个需求有集成用例，但项目的 e2e 门禁（集成测试）还没接入。按总体设计（docs/技术设计/总体设计.md）技术栈表里“集成测试”一行写的方式（浏览器、真实的桌面应用、模拟器或真实进程）接好：\n\
        1. scripts/e2e 依次做环境检查（起不来就失败）、准备、运行项目已有的集成测试、清理；测试名或描述里带用例编号，输出逐条列出每个测试（比如 Playwright 用 list 报告）；\n\
        2. 在 quality-gates.json 把 e2e 标为“已接入”，填 command（原样出现在 entry 里）、entry、count_pattern（唯一的捕获组是执行的测试数）、injection（真的故意弄失败一个集成测试，确认 scripts/e2e 非零退出，再还原，写明日期和做法）；\n\
        3. scripts/verify 里不再跳过 e2e，改为调用 scripts/e2e；\n\
        4. 支持环境变量 CREWFORGE_HEADED=1：设了就用看得见的方式运行（浏览器开窗口，比如 Playwright 的 headless 设为 false；整轮只开一个窗口，测试在里面一个接一个地跑（比如复用同一个浏览器窗口、每个测试开新标签页，测试之间清空存储保持隔离），不要每个测试开关一个窗口、反复抢焦点），没设时照常不显示（流程里自动跑的都不设）。桌面应用、模拟器本来就有界面的，可以不管这个变量。\n\
        不要实现业务功能，不改测试和用例的内容。已有的集成测试有失败的不用修（之后的“测试”步骤会处理），但要确认它们真的跑起来了。做完运行 scripts/e2e。";
    let out = execute(app, work, work.id, Role::Developer, instruction, Mode::Setup, "setup_e2e", approver, observer).await?;
    ensure_ok(&out, Role::Developer)?;
    if !e2e_gate_on(&work.worktree)? {
        bail!("开发没有把 e2e 门禁标为“已接入”。它的回复：{}", out.result.text);
    }
    let verify = std::fs::read_to_string(work.worktree.join("scripts/verify")).unwrap_or_default();
    if !verify.lines().any(|l| l.trim_start().starts_with("scripts/e2e")) {
        bail!("e2e 门禁接入了，但 scripts/verify 还没有调用 scripts/e2e");
    }
    // 这个需求红着的测试先挪开，确认已有的集成测试真的跑得起来
    let parked = park_red_tests(app, work).await?;
    let cases: Vec<Case> = work.repo()?.cases()?.into_iter().filter(|c| c.verify == Verify::Auto).collect();
    let run = run_layer(&work.worktree, &cases, Layer::Integration).await;
    for (from, to) in &parked {
        std::fs::rename(to, from)?;
    }
    let run = run?;
    if let Some(why) = run.not_run {
        bail!("e2e 门禁接好后，集成测试没跑起来：{why}");
    }
    record_integration(app, work, &run.results)?;
    note_waivers(app, work, &out).await?;
    flow::set_status(&work.worktree, work.id, MERGE_REVIEW).await?;
    if tests_commit(app, work.project, work.id).is_some() {
        // 接 e2e 时改的脚本、配置不算“测试被改”：以接好之后为准
        let commit = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
        app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": commit}))?;
    }
    Ok(())
}

/// 把“测试”步骤写好的测试文件临时改名挪开（还没实现时它们本来就是红的），返回（原路径，临时路径）。
async fn park_red_tests(app: &AppData, work: &Work<'_>) -> Result<Vec<(std::path::PathBuf, std::path::PathBuf)>> {
    let Some(commit) = tests_commit(app, work.project, work.id) else { return Ok(vec![]) };
    let out = git(&work.worktree, &["diff", "--name-only", "--diff-filter=A", &format!("{}...{commit}", work.base)]).await.unwrap_or_default();
    let mut parked = vec![];
    for path in out.lines().filter(|p| role::is_test(p)) {
        let from = work.worktree.join(path);
        let to = work.worktree.join(format!("{path}.parked"));
        if from.is_file() {
            std::fs::rename(&from, &to)?;
            parked.push((from, to));
        }
    }
    Ok(parked)
}

/// 老需求没有先写测试，或后来加的用例缺测试：开始实现前让测试补上，并记下之后测试文件不能再变的提交。
async fn ensure_tests<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    let cases = auto_cases(work, work.id)?;
    let missing = missing_cases(work, &cases).await?;
    if !missing.is_empty() {
        let commit = write_tests(app, work, work.id, &missing, "", false, approver, observer).await.map_err(|e| e.context("补写测试"))?;
        app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": commit}))?;
    } else if tests_commit(app, work.project, work.id).is_none() {
        // 老需求：测试已经有了但没记过提交，以现在为准
        let commit = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
        app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": commit}))?;
    }
    Ok(())
}

/// 一个任务：开发按任务实现，不能改测试。做完标为完成，不要求整套测试全绿（统一在“测试”那一步验证），也不单独合并。
async fn build_task<A: Approver>(app: &mut AppData, work: &Work<'_>, task: &Task, approver: &A, observer: &dyn Observer) -> Result<()> {
    if task.state != TaskState::InProgress {
        work.set_task(&task.id, TaskState::InProgress, None).await?;
        observer.changed();
    }
    let previous = last_phase(app, work.project, &task.id)?;
    let comment = previous.as_ref().and_then(|p| p["comment"].as_str()).map(|c| format!("\n\n提出人的意见：{c}")).unwrap_or_default();
    // 人让测试核对过：先按意见核对测试（这时测试可以和现在的实现无关地通过），再实现
    if previous.as_ref().is_some_and(|p| p["phase"] == "test") {
        let commit = write_tests(app, work, &task.id, &task.cases, &comment, true, approver, observer).await?;
        app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": commit}))?;
    }
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": task.id, "phase": "implement"}))?;
    observer.changed();
    let test_commit = tests_commit(app, work.project, work.id).unwrap_or_default();
    implement(app, work, task, &test_commit, &comment, approver, observer).await?;
    work.set_task(&task.id, TaskState::Done, None).await
}

/// 测试写（或核对）测试，系统确认它失败。返回写完时的提交。rework：测试在被核对，已有实现时可以直接通过。
#[allow(clippy::too_many_arguments)]
async fn write_tests<A: Approver>(
    app: &mut AppData,
    work: &Work<'_>,
    target: &str,
    cases: &[String],
    comment: &str,
    rework: bool,
    approver: &A,
    observer: &dyn Observer,
) -> Result<String> {
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": target, "phase": "test"}))?;
    observer.changed();
    let which = if cases.is_empty() { String::new() } else { format!("（要覆盖这些用例：{}）", cases.join("、")) };
    let mut instruction = format!(
        "为这个需求写（或按意见核对）自动测试{which}，测试名或描述里带用例编号。实现还不存在，现在运行测试应当失败。\
         如果因为缺少函数或类型而编译不过，可以加最小的空实现让它能编译（不写任何业务逻辑）。不要实现功能。{comment}"
    );
    let mut reason = String::new();
    for _ in 0..ATTEMPTS {
        let out = execute(app, work, target, Role::Tester, &instruction, Mode::Stubs, "test", approver, observer).await?;
        ensure_ok(&out, Role::Tester)?;
        match check_red(work, cases, rework).await? {
            None => return git(&work.worktree, &["rev-parse", "HEAD"]).await,
            Some(problem) => {
                instruction = format!("系统检查没通过，请改：{problem}");
                reason = problem;
            }
        }
    }
    bail!("测试写了 {ATTEMPTS} 次仍不合格：{reason}")
}

/// 测试合格返回 None，否则返回原因。may_pass：已经有一版实现，不再要求它失败。项目还没有测试命令时没法验证，只查用例编号。
pub(crate) async fn check_red(work: &Work<'_>, cases: &[String], may_pass: bool) -> Result<Option<String>> {
    let missing = missing_cases(work, cases).await?;
    if !missing.is_empty() {
        return Ok(Some(format!("这些用例在测试代码里找不到编号：{}", missing.join("、"))));
    }
    if cases.is_empty() {
        return Ok(None);
    }
    // 声明为集成的用例要有集成层（scripts/e2e）的测试：e2e 门禁接入了才查，以实际跑一遍、输出里有没有编号为准
    if e2e_gate_on(&work.worktree)? && work.worktree.join("scripts/e2e").is_file() {
        let integration: Vec<String> = work.repo()?.cases()?.into_iter().filter(|c| cases.contains(&c.id) && c.verify == Verify::Auto && c.kind == CaseKind::Integration).map(|c| c.id).collect();
        if !integration.is_empty() {
            let all: Vec<Case> = work.repo()?.cases()?.into_iter().filter(|c| integration.contains(&c.id)).collect();
            let run = run_layer(&work.worktree, &all, Layer::Integration).await?;
            // 没跑起来是环境问题，让测试反复补测试也没用：停下由人处理
            if let Some(why) = run.not_run {
                bail!("集成测试没跑起来，先处理环境再继续：{why}");
            }
            let output = run.tail;
            let absent: Vec<&String> = integration.iter().filter(|id| run.results.get(*id).is_none_or(|r| *r == crate::results::UNKNOWN)).collect();
            if !absent.is_empty() {
                return Ok(Some(format!(
                    "这些集成用例在集成测试（scripts/e2e）的输出里找不到编号：{}。集成用例要有像用户一样操作真实产品的测试（按总体设计里写的驱动方式），测试名或描述里带编号。scripts/e2e 输出末尾：\n{}",
                    absent.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("、"),
                    tail(&output)
                )));
            }
        }
    }
    let Some(gate) = gate(&work.worktree)? else { return Ok(None) };
    if !gate.build.is_empty() {
        let (ok, output) = shell(&work.worktree, &gate.build).await?;
        if !ok {
            return Ok(Some(format!("编译没通过，这不算测试失败。输出末尾：\n{output}")));
        }
    }
    let (ok, _) = shell(&work.worktree, &gate.command).await?;
    Ok((ok && !may_pass).then(|| "测试现在就通过了，说明没有测到要实现的东西".to_string()))
}

/// 要求的自动用例里，测试文件中找不到编号的。编号里的连字符也可以写成下划线。
async fn missing_cases(work: &Work<'_>, cases: &[String]) -> Result<Vec<String>> {
    let manual: Vec<String> = work.repo()?.cases()?.into_iter().filter(|c| c.verify == Verify::Manual).map(|c| c.id).collect();
    let files = git(&work.worktree, &["ls-files"]).await?;
    // 框架副本的自测里也有示例用例编号，不能算项目的测试
    let own = |f: &&str| role::is_test(f) && !f.starts_with("agent-playbook/");
    let tests: String = files.lines().filter(own).filter_map(|f| std::fs::read_to_string(work.worktree.join(f)).ok()).collect();
    Ok(cases
        .iter()
        .filter(|id| !manual.contains(id))
        .filter(|id| !tests.contains(id.as_str()) && !tests.contains(&id.replace('-', "_")))
        .cloned()
        .collect())
}

async fn implement<A: Approver>(
    app: &mut AppData,
    work: &Work<'_>,
    task: &Task,
    test_commit: &str,
    comment: &str,
    approver: &A,
    observer: &dyn Observer,
) -> Result<()> {
    let mut instruction = format!(
        "实现这个任务，让它要求的测试通过（测试已经写好，别的任务的测试现在还是红的，不用管）。不能改测试文件、用例和 bug。同时更新受影响的文档，新代码在 knowledge-map.json 登记。\
         如果你认为测试或用例本身是错的，不要改实现去迁就，回复以“测试有误：”开头并说明理由。如果做这个任务需要改项目的总体设计（技术栈、版本、框架、基础设施），也不要自己改或绕开，回复以“需要改架构：”开头并说明原因；总体设计只有架构会话能改。\
         只有改了 knowledge-map.json 登记的代码、对应文档确实不用改时，才在回复里单独写一行“文档无需更新（名称）：原因”，名称用那里 map 的 name。做完运行 scripts/check，只看这个任务相关的测试。{comment}"
    );
    let mut reason = String::new();
    for _ in 0..ATTEMPTS {
        let out = execute(app, work, &task.id, Role::Developer, &instruction, Mode::Normal, "implement", approver, observer).await?;
        if out.result.is_error {
            bail!("开发的会话以错误结束（{}）", out.result.subtype);
        }
        if !out.forbidden.is_empty() && !test_commit.is_empty() {
            // 拦下：把不该改的文件还原到写完测试时的样子，其余改动保留
            for path in &out.forbidden {
                restore(work, test_commit, path).await?;
            }
            app.append_event("forbidden_restored", Some(&work.project.id), json!({"requirement": work.id, "task": task.id, "files": out.forbidden}))?;
            reason = format!("你改了不能改的文件，已经还原：{}", out.forbidden.join("、"));
            instruction = format!("{reason}。只改实现和文档，重新做。");
            continue;
        }
        if !out.forbidden.is_empty() {
            bail!("开发改了不该改的文件，没有提交：{}", out.forbidden.join("、"));
        }
        // 做这个任务要改总体设计：不是实现的事，也不是测试的事，送去架构会话
        if let Some(why) = out.result.text.trim_start().strip_prefix("需要改架构") {
            let why = why.trim_start_matches(['：', ':']).trim();
            // 记下提出的时间：之后架构会话合并过改动，“架构已更新，继续”才能点
            app.append_event("arch_needed", Some(&work.project.id), json!({"requirement": work.id, "reason": why, "by": Role::Developer.name(), "task": task.id}))?;
            // block 总是返回“任务阻塞”的错误（停下的信号），先留着，评估完再交出去
            let stopped = block(app, work, &task.id, &format!("{}{why}", flow::ARCH_PREFIX)).await;
            observer.changed();
            // 人决定之前先让架构师评估
            let proposal = crate::assess::Proposal { id: work.id, task: Some((&task.id, &task.title)), by: Role::Developer, reason: why, kind: crate::assess::Kind::Arch };
            crate::assess::run(app, work.project, &proposal, approver, observer).await?;
            return stopped.map(|_| ());
        }
        if let Some(why) = out.result.text.trim_start().strip_prefix("测试有误") {
            let why = why.trim_start_matches(['：', ':']).trim();
            app.append_event(crate::assess::TEST_DISPUTED, Some(&work.project.id), json!({"requirement": work.id, "reason": why, "task": task.id}))?;
            // block 总是返回“任务阻塞”的错误（停下的信号），先留着，评估完再交出去
            let stopped = block(app, work, &task.id, &format!("{}{why}", crate::assess::TEST_DISPUTE_PREFIX)).await;
            observer.changed();
            // 人决定之前先让架构师评估谁对
            let proposal = crate::assess::Proposal { id: work.id, task: Some((&task.id, &task.title)), by: Role::Developer, reason: why, kind: crate::assess::Kind::TestDispute };
            crate::assess::run(app, work.project, &proposal, approver, observer).await?;
            return stopped.map(|_| ());
        }
        note_waivers(app, work, &out).await?;
        // 测试文件自写完后不能有任何变化（含开发自己提交的）
        if !test_commit.is_empty() {
            let touched: Vec<String> = work.changed_since(test_commit).await?.into_iter().filter(|p| role::is_test(p) || p.starts_with("docs/用例/")).collect();
            if !touched.is_empty() {
                reason = format!("测试或用例在写完后被改过：{}", touched.join("、"));
                return block(app, work, &task.id, &reason).await.map(|_| ());
            }
        }
        return Ok(());
    }
    block(app, work, &task.id, &format!("开发改了 {ATTEMPTS} 次仍改动了不能改的文件：{reason}")).await.map(|_| ())
}

async fn restore(work: &Work<'_>, from: &str, path: &str) -> Result<()> {
    if git(&work.worktree, &["cat-file", "-e", &format!("{from}:{path}")]).await.is_ok() {
        git(&work.worktree, &["checkout", "-q", from, "--", path]).await?;
    } else {
        // 写完测试时还没有这个文件
        std::fs::remove_file(work.worktree.join(path)).with_context(|| format!("无法删除 {path}"))?;
    }
    Ok(())
}

/// 单元测试实际执行且通过，项目自己的 verify 也通过。
pub(crate) async fn check_green(work: &Work<'_>) -> Result<()> {
    check_layers(work).await.map(|_| ())
}

/// 单元门禁、集成层（e2e 门禁已接入时，见 docs/决策记录/测试步骤必须跑集成层.md）、scripts/verify 依次检查。
/// 集成层由这里自己跑，不靠项目的 scripts/verify 写没写对；它没通过时返回 `IntegrationFailed`，跑成了返回这次的结果。
pub(crate) async fn check_layers(work: &Work<'_>) -> Result<Option<LayerRun>> {
    let integration = check_integration(work).await?;
    check_unit_and_verify(work).await?;
    Ok(integration)
}

/// e2e 门禁已接入时跑一遍集成层；门禁没接入返回 None。
async fn check_integration(work: &Work<'_>) -> Result<Option<LayerRun>> {
    if !e2e_gate_on(&work.worktree)? {
        return Ok(None);
    }
    let cases: Vec<Case> = work.repo()?.cases()?.into_iter().filter(|c| c.verify == Verify::Auto).collect();
    let run = run_layer(&work.worktree, &cases, Layer::Integration).await?;
    let fail = |not_run: bool, failed: Vec<String>, detail: String| -> anyhow::Error { IntegrationFailed { not_run, failed, results: run.results.clone(), detail }.into() };
    if let Some(why) = &run.not_run {
        return Err(fail(true, Vec::new(), format!("集成测试没跑起来，先处理环境再继续：{why}")));
    }
    // 不能空跑通过：有集成用例，输出里却一条都认不出
    if cases.iter().any(|c| c.kind == CaseKind::Integration) && run.results.values().all(|r| *r == crate::results::UNKNOWN) {
        return Err(fail(true, Vec::new(), format!("集成测试跑完了，但输出里认不出任何用例（测试名没带编号，或者一个测试都没执行）。输出末尾：\n{}", run.tail)));
    }
    let failed: Vec<String> = run.results.iter().filter(|(_, r)| **r == crate::results::FAILED).map(|(id, _)| id.clone()).collect();
    if !run.ok || !failed.is_empty() {
        let which = if failed.is_empty() { "（输出里没认出是哪条用例）".to_string() } else { format!("失败的用例：{}", failed.join("、")) };
        return Err(fail(false, failed, format!("集成测试（scripts/e2e）没通过，{which}。输出末尾：\n{}", run.tail)));
    }
    Ok(Some(run))
}

async fn check_unit_and_verify(work: &Work<'_>) -> Result<()> {
    let gates = work.worktree.join("agent-playbook/scripts/check_gates.py");
    let (ok, output) = shell(&work.worktree, &format!("python3 '{}' --run unit", gates.display())).await?;
    if !ok {
        bail!("单元测试没通过：\n{output}");
    }
    let (ok, output) = shell(&work.worktree, &format!("scripts/verify '{}'", work.base)).await?;
    if !ok {
        bail!("scripts/verify 没通过：\n{output}");
    }
    Ok(())
}

/// 返回 (是否成功, 输出末尾)。
async fn shell(dir: &Path, command: &str) -> Result<(bool, String)> {
    let out = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(dir)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .await
        .with_context(|| format!("无法运行 {command}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let lines: Vec<&str> = text.lines().collect();
    Ok((out.status.success(), lines[lines.len().saturating_sub(30)..].join("\n")))
}

/// 对齐检查认的豁免：名称是 knowledge-map.json 里登记过的，原因不少于 6 个字（和 check_knowledge.py 一致）。
fn is_waiver(line: &str, names: &[String]) -> bool {
    let Some((name, reason)) = line.strip_prefix("文档无需更新（").and_then(|rest| rest.split_once('）')) else { return false };
    let reason = reason.trim_start().strip_prefix(['：', ':']).unwrap_or("").trim();
    names.iter().any(|n| n == name.trim()) && reason.chars().count() >= 6
}

/// 开发写的豁免行放进一个提交说明里，让对齐检查读到，同时记下来给人复核。
/// 只记检查认的：提交一旦写进分支历史就改不掉，认不出的名称会让之后每次检查都失败。
pub(crate) async fn note_waivers(app: &mut AppData, work: &Work<'_>, out: &Outcome) -> Result<()> {
    let map: Value = std::fs::read_to_string(work.worktree.join("knowledge-map.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let names: Vec<String> = map["map"].as_array().into_iter().flatten().filter_map(|r| r["name"].as_str().map(str::to_string)).collect();
    let lines: Vec<&str> = out.result.text.lines().map(str::trim).filter(|l| is_waiver(l, &names)).collect();
    if lines.is_empty() {
        return Ok(());
    }
    let message = format!("{}：文档豁免\n\n{}", work.id, lines.join("\n"));
    git(&work.worktree, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "commit", "-q", "--allow-empty", "-m", &message]).await?;
    for line in lines {
        app.append_event("waiver", Some(&work.project.id), json!({"requirement": work.id, "text": line}))?;
    }
    Ok(())
}

/// 标为阻塞并停下。工作区里没提交的改动先存一个提交，之后换角色处理时不丢也不挡路。
/// 任务文件里只写压成一行的前 300 字（清单要好读），完整原因记 `task_blocked` 事件，界面从那里读。
async fn block(app: &mut AppData, work: &Work<'_>, task: &str, reason: &str) -> Result<String> {
    if !git(&work.worktree, &["status", "--porcelain"]).await?.is_empty() {
        git(&work.worktree, &["add", "-A"]).await?;
        git(&work.worktree, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "commit", "-q", "-m", &format!("任务 {task}：阻塞时的改动")]).await?;
    }
    work.set_task(task, TaskState::Blocked, Some(&short_reason(reason))).await?;
    app.append_event("task_blocked", Some(&work.project.id), json!({"requirement": work.id, "task": task, "reason": reason}))?;
    bail!("任务 {task} 阻塞：{reason}")
}

/// 写进任务文件的阻塞原因：压成一行，最多 300 字。
pub(crate) fn short_reason(reason: &str) -> String {
    reason.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect()
}

fn last_phase(app: &AppData, project: &Project, task: &str) -> Result<Option<Value>> {
    Ok(app
        .events()?
        .events
        .into_iter()
        .rev()
        .find(|e| e.kind == "task_phase" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["task"] == task)
        .map(|e| e.data))
}

fn ensure_ok(out: &Outcome, role: Role) -> Result<()> {
    if !out.forbidden.is_empty() {
        bail!("{}改了不该改的文件，没有提交：{}", role.name(), out.forbidden.join("、"));
    }
    if out.result.is_error {
        bail!("{}的会话以错误结束（{}）", role.name(), out.result.subtype);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn execute<A: Approver>(
    app: &mut AppData,
    work: &Work<'_>,
    target: &str,
    role: Role,
    instruction: &str,
    mode: Mode,
    purpose: &str,
    approver: &A,
    observer: &dyn Observer,
) -> Result<Outcome> {
    observer.changed();
    let request = Request { project: work.project, target, role, instruction, mode, purpose };
    session::run(app, &request, approver, &|event| observer.event(role, event)).await
}
