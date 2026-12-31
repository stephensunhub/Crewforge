//! 任务实施（设计第 5.1 节的 5～8 步）：开发按任务实现（测试在 flow.rs 的“用例”步骤已写好，不能改）→
//! “测试”步骤系统跑完整测试和检查 → 待审（每个需求都要人看过改动）→ 架构师并入现行设计、更新地图并合并。
//! 任务按依赖顺序做，每一步做完都停下等人点“继续”。
//!
//! 需要人的时候停下：待审；开发认为测试有误、或几次都没过时任务标为阻塞，由人决定让测试还是开发处理。
//! 开发说要改架构时也阻塞，由人定：在架构会话改好后继续（`resume_task_after_arch`），或不改、由架构师给出做法（`decline_task_arch`）。

use crewforge_engine::workspace::{WorkspaceManager, git_as_system, read_git};
use crate::flow::{self, BUILDING, DONE, MERGE_REVIEW, Observer, READY, TEST};
use crate::role::{self, Role};
use crate::session::{self, Approver, Mode, Outcome, Request, git, prepare_worktree};
use crate::turn::{self, Queue, Turn};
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
    data_root: PathBuf,
}

impl<'a> Work<'a> {
    pub(crate) async fn open(app: &AppData, project: &'a Project, id: &'a str) -> Result<Work<'a>> {
        if project.importing {
            bail!("{}", crate::session::IMPORTING);
        }
        let (worktree, branch) = prepare_worktree(app.root(), &project.path, id).await?;
        let base = git(&project.path, &["branch", "--show-current"]).await?;
        Ok(Work { project, id, worktree, branch, base, data_root: app.root().to_path_buf() })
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

    pub(crate) async fn turn(&self, which: Queue, observer: &dyn Observer) -> Result<Turn> {
        turn::wait(&self.data_root, &self.project.id, self.id, which, observer).await
    }

    /// 写完测试那一刻的样子，加上之后从主分支并进来的内容：和它比，剩下的才是这个需求里改的。
    /// 别的需求合并后带来的用例和测试不算这个需求改的。两边改了同一处时自动合不出来，就按写完测试时的比。
    async fn tests_baseline(&self, commit: String) -> Result<String> {
        if commit.is_empty() {
            return Ok(commit);
        }
        let merged = git(&self.worktree, &["merge-base", "HEAD", &self.base]).await?;
        let expected = git(&self.worktree, &["merge-tree", "--write-tree", &commit, &merged]).await;
        Ok(expected.ok().and_then(|out| out.lines().next().map(str::to_string)).unwrap_or(commit))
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

/// 停在实施中（没有阻塞）时人说的话：交给正在做的任务（没有就是下一个要做的），接着它的会话做，之后和点“继续”一样。
/// 停在“测试”时交给改测试没过的地方的开发，它做完再重新跑测试。
pub async fn say<A: Approver>(app: &mut AppData, project: &Project, id: &str, message: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let work = Work::open(app, project, id).await?;
        let status = work.requirement()?.status;
        if status == TEST {
            say_in_test_step(app, &work, message.trim())?;
            observer.changed();
            return drive(app, project, id, None, approver, observer).await;
        }
        if status != BUILDING {
            bail!("现在的状态是“{status}”，只有实施中和测试时能对做任务的角色说话");
        }
        let tasks = work.repo()?.tasks(id)?;
        if let Some(blocked) = tasks.iter().find(|t| t.state == TaskState::Blocked) {
            bail!("任务 {} 阻塞了，先决定交给测试还是开发处理", blocked.id);
        }
        let task = next_task(&tasks).context("没有可以接着做的任务")?;
        // 之前的意见（比如架构师的评估）还算数，新说的接在后面；停在哪一步还从哪一步做
        let previous = last_phase(app, project, &task.id)?;
        let field = |key: &str| previous.as_ref().and_then(|p| p[key].as_str()).unwrap_or_default();
        let phase = if field("phase") == "test" { "test" } else { "implement" };
        let comment = [field("comment"), message.trim()].into_iter().filter(|c| !c.is_empty()).collect::<Vec<_>>().join("\n\n");
        app.append_event("task_phase", Some(&project.id), json!({"requirement": id, "task": task.id, "phase": phase, "comment": comment}))?;
        observer.changed();
        drive(app, project, id, None, approver, observer).await
    }
    .await;
    flow::record(app, project, id, result, observer)
}

/// 接着做哪个任务：做到一半的优先，其次是依赖都做完了的第一个。
fn next_task(tasks: &[Task]) -> Option<&Task> {
    let finished = |dep: &String| tasks.iter().any(|t| &t.id == dep && matches!(t.state, TaskState::Done | TaskState::Cancelled));
    tasks.iter().find(|t| t.state == TaskState::InProgress).or_else(|| tasks.iter().find(|t| t.state == TaskState::Pending && t.depends.iter().all(finished)))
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

/// 主分支并进来了，合在一起还没检查过；检查过（不管过没过）记 [`MERGE_CHECKED`]。
const MERGE_UNCHECKED: &str = "merge_unchecked";
const MERGE_CHECKED: &str = "merge_checked";

/// 最后一步：并上主分支的新提交，更新地图，标为完成，整个需求分支（设计、用例、测试、实现）一起合进主分支。
async fn finalize<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    // 从并主分支到合进去一直占着：同时点合并的后一个，要在前一个合完的主分支上检查
    let _turn = work.turn(Queue::Merge, observer).await?;
    flow::ensure_clean(&work.worktree).await?;
    // 提出人定过的事没定完、没落实、没核对过的，不能合进去
    if let Some(gap) = flow::decisions_gap(app, work.project, &work.worktree, work.id)? {
        flow::set_status(&work.worktree, work.id, flow::CHECK).await?;
        bail!("不能合并：{gap}。已回到三方核对，点继续会先补上再核对");
    }
    let before = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
    let synced = merge_base(work).await?;
    if matches!(synced, Synced::Merged) {
        app.append_event(MERGE_UNCHECKED, Some(&work.project.id), json!({"requirement": work.id}))?;
    }
    // 上次并进来了、但检查被中断（停止、退出应用）的，这次补上
    let unchecked = app.events()?.events.iter().rev().filter(|e| e.project_id.as_deref() == Some(work.project.id.as_str()) && e.data["requirement"] == work.id).find(|e| [MERGE_UNCHECKED, MERGE_CHECKED].contains(&e.kind.as_str())).is_some_and(|e| e.kind == MERGE_UNCHECKED);
    match synced {
        Synced::UpToDate if !unchecked => {}
        // 两边各自通过的测试合在一起不一定通过：先跑一遍，不过就回到“测试”交给开发
        Synced::Merged | Synced::UpToDate => {
            let problem = check_green(work, observer).await?;
            app.append_event(MERGE_CHECKED, Some(&work.project.id), json!({"requirement": work.id, "ok": problem.is_none()}))?;
            if let Some(problem) = problem {
                app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": git(&work.worktree, &["rev-parse", "HEAD"]).await?, "by": "merge"}))?;
                flow::set_status(&work.worktree, work.id, TEST).await?;
                bail!("并进主分支（{}）的新提交后，测试没通过，回到“测试”步骤，点继续让开发改：\n{problem}", work.base);
            }
        }
        Synced::Conflict(files) => return resolve_conflicts(app, work, &before, &files, approver, observer).await,
    }
    // 上次地图更新好了、只是合并没成功（分支之后没变）：不再让架构师重做一遍
    let head = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
    let mapped = app.events()?.events.iter().rev().find(|e| e.kind == "maps_updated" && e.project_id.as_deref() == Some(work.project.id.as_str()) && e.data["requirement"] == work.id).is_some_and(|e| e.data["commit"] == head.as_str());
    if !mapped {
        update_maps(app, work, approver, observer).await?;
        app.append_event("maps_updated", Some(&work.project.id), json!({"requirement": work.id, "commit": git(&work.worktree, &["rev-parse", "HEAD"]).await?}))?;
    }
    // “完成”记在分支上一起合进去；合不进去就撤掉这一笔，仍停在待审，处理后点继续再合（否则界面上是“完成”却没合进主分支）
    let before_done = git(&work.worktree, &["rev-parse", "HEAD"]).await?;
    flow::set_status(&work.worktree, work.id, DONE).await?;
    if let Err(e) = flow::merge(work.project, &work.branch, &format!("合并需求 {}：完成", work.id)).await {
        let merged = git(&work.project.path, &["merge-base", "--is-ancestor", &work.branch, "HEAD"]).await.is_ok();
        if !merged {
            git(&work.worktree, &["reset", "-q", "--hard", &before_done]).await?;
            observer.changed();
            return Err(e.context("地图已更新，但合进主分支没成功，还停在待审；处理好后点继续再合并"));
        }
        return Err(e);
    }
    // 依赖它的需求、由它接着修的 bug 跟着收尾
    flow::requirement_ended(app, work.project, work.id, flow::Ending::Done, Vec::new()).await?;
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

/// 阻塞的任务能不能什么都不改、直接重跑测试：这一版任务清单里它做完过，别的任务也都做完了。
/// 没做完过的不行，重跑会把没做的任务当成做完；要改架构、改设计的也不行。读不出来时当作不行。
pub(crate) fn retestable(worktree: &Path, id: &str) -> Option<Task> {
    let repo = Repo::open(worktree).ok()?;
    let requirement = repo.requirement(id).ok()?;
    let tasks = repo.tasks(id).ok()?;
    if requirement.status != BUILDING || tasks.iter().any(|t| matches!(t.state, TaskState::Pending | TaskState::InProgress)) {
        return None;
    }
    let mut blocked = tasks.into_iter().filter(|t| t.state == TaskState::Blocked);
    let (task, None) = (blocked.next()?, blocked.next()) else { return None };
    let reason = task.blocked.as_deref().unwrap_or_default();
    if reason.starts_with(flow::ARCH_PREFIX) || reason.starts_with(REDESIGN_PREFIX) {
        return None;
    }
    // 退回设计会删掉清单再重写，编号可能一样，所以只看这一版清单建好之后
    let file = format!("docs/任务/{}", requirement.path.file_name()?.to_string_lossy());
    let made = read_git(worktree, &["log", "-1", "--diff-filter=A", "--format=%H", "--", &file]).ok()?;
    let done = read_git(worktree, &["log", "--format=%H", &format!("-S- [x] {} ", task.id), &format!("{}..HEAD", made.trim()), "--", &file]).ok()?;
    (!made.trim().is_empty() && !done.trim().is_empty()).then_some(task)
}

/// 阻塞的任务其实做完了，只是测试因为环境原因没过：什么都不改，回到“测试”重跑，不经过开发和测试角色。
pub async fn retest<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let work = Work::open(app, project, id).await?;
        let task = retestable(&work.worktree, id).context("没有可以直接重跑测试的任务：任务要做完过，别的任务也都要做完")?;
        app.append_event("task_retest", Some(&project.id), json!({"requirement": id, "task": task.id}))?;
        work.set_task(&task.id, TaskState::Done, None).await?;
        flow::set_status(&work.worktree, id, TEST).await?;
        observer.changed();
        drive(app, project, id, None, approver, observer).await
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

/// 要写单元测试的用例：类型是单元、自动验证。集成用例由 AI 对照用例测，不写测试代码；人工验证的也不写。
fn needs_unit_test(c: &Case) -> bool {
    c.verify == Verify::Auto && c.kind == CaseKind::Unit
}

/// 这个需求要写单元测试的用例编号。
pub(crate) fn unit_cases(work: &Work<'_>, id: &str) -> Result<Vec<String>> {
    let requirement = work.requirement()?;
    Ok(work.repo()?.cases()?.into_iter().filter(|c| needs_unit_test(c) && (c.requirements.iter().any(|r| r == id) || requirement.cases.contains(&c.id))).map(|c| c.id).collect())
}

/// 跑一次单元测试的结果。
pub(crate) struct LayerRun {
    pub results: BTreeMap<String, &'static str>,
    pub command: String,
    /// 命令失败、输出里一条用例都认不出：没跑起来，原因和输出末尾
    pub not_run: Option<String>,
    /// 整套命令通过了没有
    pub ok: bool,
    /// 整套跑了多少个测试；认不出是 None
    pub total: Option<u64>,
    /// 没通过时，输出里说明哪里失败的那些行
    pub detail: String,
}

/// 在需求分支上跑单元测试，按测试名里的用例编号记下每条用例的结果。
/// 集成测试不由程序跑，由 AI 驱动（见 docs/决策记录/集成测试只由AI驱动.md）。
/// 不改任何文件、不改状态；测试失败不算出错，失败就是结果。
pub async fn run_cases(app: &mut AppData, project: &Project, id: &str, observer: &dyn Observer) -> Result<()> {
    let dir = flow::current_dir(app.root(), project, id);
    let repo = Repo::open(&dir)?;
    let requirement = repo.requirement(id)?;
    let mine: Vec<_> = repo.cases()?.into_iter().filter(|c| needs_unit_test(c) && (c.requirements.iter().any(|r| r == id) || requirement.cases.contains(&c.id))).collect();
    if mine.is_empty() {
        bail!("这个需求还没有要跑单元测试的用例（集成用例在“测试”的“业务用例”里由 AI 测）");
    }
    let _turn = turn::quietly(&project.id, Queue::Tests).await;
    let run = run_unit(app.root(), &project.id, id, &dir, &mine).await?;
    // 没跑起来时不记每条的结果，免得把上次的结果盖成“没有结果”，只记原因
    let results = if run.not_run.is_some() { Default::default() } else { run.results };
    app.append_event("case_results", Some(&project.id), json!({"requirement": id, "layer": "unit", "results": results, "commands": [run.command], "not_run": run.not_run}))?;
    observer.changed();
    Ok(())
}

/// 在 `dir` 里跑单元测试（有 build_command 先编译），返回 `cases` 里每条用例的结果，和整套的总结果。
/// `cases` 可以是空的：项目自己的测试没有用例编号，只看总结果。`thread`：点停止时用的编号。
pub(crate) async fn run_unit(root: &Path, project_id: &str, thread: &str, dir: &Path, cases: &[Case]) -> Result<LayerRun> {
    let gate = gate(dir)?.context("项目还没有接入单元测试命令（quality-gates.json 的 unit 门禁）")?;
    if !gate.build.is_empty() {
        let (ok, output) = shell_full(root, project_id, thread, dir, &gate.build).await?;
        if !ok {
            bail!("编译没通过，没法运行测试。输出末尾：\n{}", tail(&output));
        }
    }
    let command = gate.command;
    let (ok, output) = shell_full(root, project_id, thread, dir, &command).await?;
    let ids: Vec<String> = cases.iter().map(|c| c.id.clone()).collect();
    let results = crate::results::parse(&output, &ids);
    let total = count_tests(dir, &output).await?;
    let none_seen = if cases.is_empty() { total.unwrap_or(0) == 0 } else { results.values().all(|r| *r == crate::results::UNKNOWN) };
    let missing = crate::import::baseline::not_running(&output);
    let not_run = if !ok && !missing.is_empty() {
        Some(format!("{command} 没跑完：要先启动 {}。输出末尾：\n{}", missing.join("、"), tail(&output)))
    } else if !ok && none_seen {
        let seen = if cases.is_empty() { "测试" } else { "用例" };
        Some(format!("{command} 没跑起来（退出码不是 0，输出里认不出任何{seen}）。输出末尾：\n{}", tail(&output)))
    } else if ok && total == Some(0) && cases.is_empty() {
        Some(format!("{command} 正常结束，但一个测试都没跑到"))
    } else {
        None
    };
    let detail = if ok { String::new() } else { failures(&output) };
    Ok(LayerRun { results, command, not_run, ok, total, detail })
}

/// 输出里说明哪里失败的那些行；认不出来时给输出末尾。
pub(crate) fn failures(output: &str) -> String {
    const SIGNS: [&str; 7] = ["FAIL", "[ERROR]", "✗", "× ", "not ok", "Error:", "panicked"];
    // Maven 每次失败都会带的帮助文字
    const NOISE: [&str; 9] = ["-> [Help", "To see the full stack", "Re-run Maven", "For more information", "[Help 1]", "After correcting", "mvn <args>", "See dump files", "Please refer to"];
    let mut found: Vec<String> = Vec::new();
    for line in output.lines().map(str::trim).filter(|l| SIGNS.iter().any(|s| l.contains(s)) && !NOISE.iter().any(|n| l.contains(n)) && l.len() > "[ERROR]".len()) {
        let line: String = line.chars().take(240).collect();
        if !found.contains(&line) {
            found.push(line);
        }
    }
    if found.is_empty() { tail(output) } else { found.into_iter().take(20).collect::<Vec<_>>().join("\n") }
}

pub(crate) fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(30)..].join("\n")
}

/// 跑一段命令，边跑边记跑到哪了。`what`：下次找上次用时的名字。
async fn watched(root: &Path, project_id: &str, thread: &str, what: &str, dir: &Path, command: &str) -> Result<crewforge_engine::command::Output> {
    use crewforge_engine::command::{run_watched, shell};
    let tracker = crate::progress::Tracker::start(root, project_id, thread, what);
    let out = run_watched(dir, &shell(command), &[], CHECK_LIMIT, &|l| tracker.line(l)).await?;
    if out.code == Some(0) {
        tracker.finished()?;
    }
    Ok(out)
}

/// 返回 (是否成功, 完整输出)。能点停止：整组进程一起结束。
async fn shell_full(root: &Path, project_id: &str, thread: &str, dir: &Path, command: &str) -> Result<(bool, String)> {
    let (_stoppable, signal) = session::Stoppable::register(project_id, thread);
    let out = tokio::select! {
        biased;
        _ = signal.notified() => bail!("{}", session::STOPPED),
        out = watched(root, project_id, thread, command, dir, command) => out?,
    };
    if out.timed_out {
        bail!("{command} 跑了 {} 小时还没结束，已终止。输出末尾：\n{}", CHECK_LIMIT.as_secs() / 3600, tail(&out.text));
    }
    Ok((out.code == Some(0), out.text))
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
            return flow::requirement_ended(app, project, id, flow::Ending::Done, Vec::new()).await.map(|_| ());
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
            None => next_task(&tasks),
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
        if let Some(problem) = check_green(&work, observer).await? {
            bail!("骨架做完后检查没通过：{problem}");
        }
        settle_unit_tests(app, &work, approver, observer).await?;
        flow::set_status(&work.worktree, id, MERGE_REVIEW).await?;
    } else {
        flow::set_status(&work.worktree, id, TEST).await?;
    }
    observer.changed();
    Ok(())
}

/// “测试”一步里人说的话，记在需求编号上；空的表示开发已经听到了。
const TEST_STEP: &str = "test_step";

fn say_in_test_step(app: &mut AppData, work: &Work<'_>, message: &str) -> Result<()> {
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": work.id, "phase": TEST_STEP, "comment": message}))?;
    Ok(())
}

/// 测试：所有任务做完后跑完整的单元测试和项目检查。没过让开发改实现（最多几次），过了就进入待审。
/// 人在这一步说了话的，先交给开发，它做完再跑。
async fn test_step<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    blocked_by_others(work).await?;
    let test_commit = work.tests_baseline(tests_commit(app, work.project, work.id).unwrap_or_default()).await?;
    let mut reason = String::new();
    for attempt in 0..=ATTEMPTS {
        // 没启动成或中途停下的，再继续时还会交给开发
        let said = last_phase(app, work.project, work.id)?.filter(|p| p["phase"] == TEST_STEP).and_then(|p| p["comment"].as_str().map(str::to_string)).unwrap_or_default();
        let ask = if said.is_empty() {
            match check_green(work, observer).await? {
                None => {
                    flow::set_status(&work.worktree, work.id, MERGE_REVIEW).await?;
                    observer.changed();
                    return Ok(());
                }
                Some(problem) => reason = problem,
            }
            if attempt == ATTEMPTS {
                break;
            }
            format!("所有任务都做完了，但系统跑完整的测试和检查（单元测试、scripts/verify）没通过，请改实现（不要改测试和用例）：\n{reason}")
        } else {
            format!("所有任务都做完了，现在是跑完整测试的这一步。先照提出人的意见做（不要改测试和用例），做完系统会重新跑测试。{}", told(&said))
        };
        let instruction = format!(
            "{ask}\n\n\
             如果你认为是测试或用例本身写错了，不要改实现去迁就，回复以“测试有误：”开头，写明是哪条用例、为什么。"
        );
        let out = execute(app, work, work.id, Role::Developer, &instruction, Mode::Normal, "implement", approver, observer).await?;
        if out.result.is_error {
            bail!("开发的会话以错误结束：{}", out.result.error_reason());
        }
        if !said.is_empty() {
            say_in_test_step(app, work, "")?;
        }
        // 先还原不能改的，再看它怎么说：不然说“测试有误”时工作区还不干净，争议走不下去
        if !out.forbidden.is_empty() && !test_commit.is_empty() {
            for path in &out.forbidden {
                restore(work, &test_commit, path).await?;
            }
            app.append_event("forbidden_restored", Some(&work.project.id), json!({"requirement": work.id, "files": out.forbidden}))?;
            // 有不能改的文件时会话整个没提交；还原之后，其余的改动照常提交，否则测试过了也会被“没提交”挡住
            let title = format!("{} {}：修测试没过的地方", work.id, Role::Developer.name());
            WorkspaceManager::new(&work.data_root).checkpoint(&work.worktree, Role::Developer.name(), &title).await?;
        }
        if let Some(why) = out.result.text.trim_start().strip_prefix("测试有误") {
            let why = why.trim_start_matches(['：', ':']).trim();
            return dispute_in_test_step(app, work, why, &reason, approver, observer).await;
        }
        note_waivers(app, work, &out).await?;
        if !test_commit.is_empty() {
            let touched: Vec<String> = work.changed_since(&test_commit).await?.into_iter().filter(|p| role::is_test(p) || p.starts_with("docs/用例/")).collect();
            if !touched.is_empty() {
                // 和实施时一样：任务阻塞、架构师评估，人在卡片里定交给测试核对还是让开发改实现。
                // 测试一步认不出是哪个任务的，挂在最后一个任务上，回到实施中（卡片在那里）
                let task = work.repo()?.tasks(work.id)?.into_iter().rfind(|t| t.state != TaskState::Cancelled).context("这个需求没有任务，没法处理测试被改过")?;
                flow::set_status(&work.worktree, work.id, BUILDING).await?;
                let reason = format!("测试或用例在写完后被改过：{}（测试一步发现，挂在最后一个任务上）", touched.join("、"));
                return block_and_assess(app, work, &task, &reason, approver, observer).await;
            }
        }
    }
    bail!("测试没通过，开发改了 {ATTEMPTS} 次仍不行：{reason}")
}

/// 测试步骤里开发认为测试有误：失败的用例属于这个需求的某个任务时，把那个任务标为阻塞、回到实施中，走架构师评估；
/// 失败的用例不属于这个需求的任务（比如别的需求已经合进主分支的测试）时，没有任务可挂，停下由人处理。
#[allow(clippy::too_many_arguments)]
async fn dispute_in_test_step<A: Approver>(app: &mut AppData, work: &Work<'_>, why: &str, reason: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let ids: Vec<String> = work.repo()?.cases()?.into_iter().map(|c| c.id).collect();
    // 失败的用例：单元测试输出里认出的失败
    let failing: Vec<String> = crate::results::parse(reason, &ids).into_iter().filter(|(_, r)| *r == crate::results::FAILED).map(|(id, _)| id).collect();
    // 开发点名的优先
    let named: Vec<String> = failing.iter().filter(|id| crate::results::appears(why, id)).cloned().collect();
    let candidates = if named.is_empty() { failing.clone() } else { named };
    let tasks: Vec<Task> = work.repo()?.tasks(work.id)?.into_iter().filter(|t| t.state != TaskState::Cancelled).collect();
    let found = tasks.iter().find(|t| t.cases.iter().any(|c| candidates.contains(c))).cloned();
    // 认不出是哪条用例（或失败的用例不属于这个需求的任务）：挂在最后一个任务上，照样走架构师评估和卡片，不再只显示原因
    let (task, why) = match found {
        Some(task) => (task, why.to_string()),
        None => {
            let which = if candidates.is_empty() { "认不出是哪条用例".to_string() } else { format!("失败的用例 {} 不属于这个需求的任务", candidates.join("、")) };
            let task = tasks.last().cloned().context("这个需求没有任务，没法处理测试有误")?;
            (task, format!("{why}\n（测试一步提出，{which}，挂在最后一个任务上）"))
        }
    };
    let why = why.as_str();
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
            match check_green(work, observer).await? {
                None => return Ok(()),
                Some(problem) => problem,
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

/// 主分支上有还没并进来的提交。
pub(crate) async fn behind(work: &Work<'_>) -> Result<bool> {
    Ok(git(&work.worktree, &["rev-list", "--count", &format!("HEAD..{}", work.base)]).await? != "0")
}

async fn merge_base(work: &Work<'_>) -> Result<Synced> {
    if !behind(work).await? {
        return Ok(Synced::UpToDate);
    }
    flow::ensure_clean(&work.worktree).await?;
    let merged = git_as_system(&work.worktree, &["merge", "-q", "-m", &format!("Merge {} into {}", work.base, work.branch), &work.base]).await;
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
        Ok(out) if out.result.is_error => Some(format!("开发的会话以错误结束：{}", out.result.error_reason())),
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
    /// 登记的入口脚本（通常是 scripts/check）
    entry: String,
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
            entry: unit["entry"].as_str().unwrap_or_default().into(),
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
    let comment = told(last_phase(app, work.project, &task.id)?.as_ref().and_then(|p| p["comment"].as_str()).unwrap_or_default());
    let instruction = format!(
        "这个任务由你亲自搭：{} {}。按总体设计（docs/技术设计/总体设计.md）和这个需求的设计 {design}，建工程结构、配置和脚本。\n\
         需要单元测试的：建一个能通过的冒烟测试，把测试命令接进 scripts/check，在 quality-gates.json 把 unit 标为“已接入”，填 command、entry、count_pattern、injection（真的故意弄失败一次确认 check 非零退出；需要编译的语言另填 build_command）；在 knowledge-map.json 登记代码目录和对应文档。\n\
         集成测试由 AI 测试员对照用例操作真实的产品来测，不用搭集成测试脚本；在技术地图的命令一节写清楚怎么启动产品（开发服务器的命令和地址，或可执行文件怎么运行），测试员按它启动。\n\
         只搭骨架，不实现业务功能，不改总体设计。做完运行 scripts/check。\n\n\
         测试命令接好的那个任务里，{}{comment}",
        task.id, task.title, crate::unit::scaffold_rule()
    );
    let out = execute(app, work, &task.id, Role::Architect, &instruction, Mode::Scaffold, "scaffold", approver, observer).await?;
    ensure_ok(&out, Role::Architect)?;
    work.set_task(&task.id, TaskState::Done, None).await
}

/// 骨架里的测试清单要真的能用。没写或不对就让架构师补，补不好不挡住骨架：去掉它，以后在测试页再整理。
async fn settle_unit_tests<A: Approver>(app: &mut AppData, work: &Work<'_>, approver: &A, observer: &dyn Observer) -> Result<()> {
    const FIXES: usize = 2;
    for attempt in 0..=FIXES {
        let Some(problem) = crate::unit::settle_in(app, work.project, work.id, &work.worktree, observer).await.map_err(flow::not_run)? else { return Ok(()) };
        if attempt == FIXES {
            let path = work.worktree.join(crate::unit::manifest::FILE);
            if path.is_file() {
                std::fs::remove_file(&path)?;
                flow::commit_file(&work.worktree, &path, "去掉没通过验证的测试清单").await?;
            }
            app.append_event(crate::unit::DRAFT_FAILED, Some(&work.project.id), json!({"error": format!("搭骨架时没能写好测试清单：{problem}"), "requirement": work.id}))?;
            return Ok(());
        }
        let instruction = format!("骨架的测试清单还不能用：\n- {problem}\n\n{}\n只改这个文件，不改别的。", crate::unit::scaffold_rule());
        let out = execute(app, work, work.id, Role::Architect, &instruction, Mode::Scaffold, "setup", approver, observer).await?;
        ensure_ok(&out, Role::Architect)?;
    }
    Ok(())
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
    let checked = check_green(work, observer).await;
    for (from, to) in &parked {
        std::fs::rename(to, from)?;
    }
    if let Some(problem) = checked? {
        bail!("测试框架搭好后检查没通过：{problem}");
    }
    note_waivers(app, work, &out).await?;
    if role == Role::Architect {
        settle_unit_tests(app, work, approver, observer).await?;
    }
    flow::set_status(&work.worktree, work.id, MERGE_REVIEW).await?;
    if tests_commit(app, work.project, work.id).is_some() {
        // 框架里新增的冒烟测试等不算“测试被改”：以搭好之后为准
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
    let cases = unit_cases(work, work.id)?;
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
    // 每次换阶段都把意见带着记：没启动成（暂停、额度到线）再继续时还看得到
    let comment = previous.as_ref().and_then(|p| p["comment"].as_str()).unwrap_or_default().to_string();
    // 人让测试核对过：先按意见核对测试（这时测试可以和现在的实现无关地通过），再实现
    if previous.as_ref().is_some_and(|p| p["phase"] == "test") {
        let commit = write_tests(app, work, &task.id, &task.cases, &comment, true, approver, observer).await?;
        app.append_event("tests_ready", Some(&work.project.id), json!({"requirement": work.id, "commit": commit}))?;
    }
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": task.id, "phase": "implement", "comment": comment}))?;
    observer.changed();
    let test_commit = work.tests_baseline(tests_commit(app, work.project, work.id).unwrap_or_default()).await?;
    implement(app, work, task, &test_commit, &comment, approver, observer).await?;
    work.set_task(&task.id, TaskState::Done, None).await
}

/// 接在要求后面的意见；没有是空的。
fn told(comment: &str) -> String {
    if comment.trim().is_empty() { String::new() } else { format!("\n\n提出人的意见：{comment}") }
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
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": target, "phase": "test", "comment": comment}))?;
    let comment = told(comment);
    observer.changed();
    // 只有单元用例要写测试代码
    let units: Vec<String> = work.repo()?.cases()?.into_iter().filter(needs_unit_test).map(|c| c.id).collect();
    let cases: Vec<String> = cases.iter().filter(|id| units.contains(id)).cloned().collect();
    let cases = cases.as_slice();
    let which = if cases.is_empty() { String::new() } else { format!("（要覆盖这些用例：{}）", cases.join("、")) };
    let mut instruction = format!(
        "为这个需求写（或按意见核对）单元测试{which}，测试名或描述里带用例编号。类型是“集成”的用例不写测试代码（由 AI 对照用例测）。实现还不存在，现在运行测试应当失败。\
         如果因为缺少函数或类型而编译不过，可以加最小的空实现让它能编译（不写任何业务逻辑）。不要实现功能。{comment}"
    );
    let told = flow::decisions_told(&work.worktree, work.id)?;
    if !told.is_empty() {
        instruction.push_str(&format!("\n\n提出人已经定了下面这些，改用例和测试时不能违背：\n{told}"));
    }
    let mut reason = String::new();
    for _ in 0..ATTEMPTS {
        let out = execute(app, work, target, Role::Tester, &instruction, Mode::Stubs, "test", approver, observer).await?;
        ensure_ok(&out, Role::Tester)?;
        match check_red(work, cases, rework, observer).await? {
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
pub(crate) async fn check_red(work: &Work<'_>, cases: &[String], may_pass: bool, observer: &dyn Observer) -> Result<Option<String>> {
    let missing = missing_cases(work, cases).await?;
    if !missing.is_empty() {
        return Ok(Some(format!("这些用例在测试代码里找不到编号：{}", missing.join("、"))));
    }
    if cases.is_empty() {
        return Ok(None);
    }
    let Some(gate) = gate(&work.worktree)? else { return Ok(None) };
    let _turn = work.turn(Queue::Tests, observer).await?;
    if !gate.build.is_empty() {
        let (ok, output) = check(work, "编译", &gate.build, observer).await?;
        if !ok {
            return Ok(Some(format!("编译没通过，这不算测试失败。输出末尾：\n{}", tail(&output))));
        }
    }
    let (ok, _) = check_new_tests(work, &gate.command, may_pass, observer).await?;
    Ok((ok && !may_pass).then(|| "测试现在就通过了，说明没有测到要实现的东西".to_string()))
}

/// 要求的单元用例里，测试文件中找不到编号的。编号里的连字符也可以写成下划线。集成用例、人工验证的不要求。
async fn missing_cases(work: &Work<'_>, cases: &[String]) -> Result<Vec<String>> {
    let manual: Vec<String> = work.repo()?.cases()?.into_iter().filter(|c| !needs_unit_test(c)).map(|c| c.id).collect();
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
    let comment = told(comment);
    let mut instruction = format!(
        "实现这个任务，让它要求的测试通过（测试已经写好，别的任务的测试现在还是红的，不用管）。不能改测试文件、用例和 bug。同时更新受影响的文档，新代码在 knowledge-map.json 登记。\
         如果你认为测试或用例本身是错的，不要改实现去迁就，回复以“测试有误：”开头并说明理由。如果做这个任务需要改项目的总体设计（技术栈、版本、框架、基础设施），也不要自己改或绕开，回复以“需要改架构：”开头并说明原因；总体设计只有架构会话能改。\
         只有改了 knowledge-map.json 登记的代码、对应文档确实不用改时，才在回复里单独写一行“文档无需更新（名称）：原因”，名称用那里 map 的 name。做完运行 scripts/check，只看这个任务相关的测试。{comment}"
    );
    let mut reason = String::new();
    for _ in 0..ATTEMPTS {
        let out = execute(app, work, &task.id, Role::Developer, &instruction, Mode::Normal, "implement", approver, observer).await?;
        if out.result.is_error {
            bail!("开发的会话以错误结束：{}", out.result.error_reason());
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
                return block_and_assess(app, work, &task, &reason, approver, observer).await;
            }
        }
        return Ok(());
    }
    block_and_assess(app, work, &task, &format!("开发改了 {ATTEMPTS} 次仍改动了不能改的文件：{reason}"), approver, observer).await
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

/// 跑测试和检查前先做文档检查：问题出在别的需求文档上（比如引用了主分支上还没有的用例）时，开发改不了，不交给开发空转。
/// 主分支上可能已经改好（撤掉、去掉编号），先并进来再查；还是被挡住就停下，由人在卡片里处理
/// （docs/决策记录/需求文档不引用主分支上没有的用例.md）。自己文档的问题照常交给后面的检查和开发。
async fn blocked_by_others(work: &Work<'_>) -> Result<()> {
    let others = |e: &anyhow::Error| e.downcast_ref::<flow::StructureProblems>().is_some_and(|p| p.in_other_requirements(work.id));
    match flow::check_structure(&work.worktree).await {
        Err(e) if others(&e) => {}
        _ => return Ok(()),
    }
    sync_with_base(work).await?;
    match flow::check_structure(&work.worktree).await {
        Err(e) if others(&e) => Err(e),
        _ => Ok(()),
    }
}

/// 单元测试实际执行且通过，项目自己的 verify 也通过。通过是 None，没通过是原因；被停下等没跑成的情况是 Err，不能当成没通过退给角色。
///
/// `scripts/verify` 通常已经包含单元测试（经过门禁登记的入口），这时只跑它，不再单独跑一遍；
/// 看不出包含、或输出里数不到测试时，照旧单独跑，由 check_gates.py 拒绝零测试通过。
pub(crate) async fn check_green(work: &Work<'_>, observer: &dyn Observer) -> Result<Option<String>> {
    let gates = format!("python3 '{}'", crate::standards::check_script(&work.worktree, "check_gates.py").display());
    let covered = verify_covers_unit(&work.worktree)?;
    let _turn = work.turn(Queue::Tests, observer).await?;
    let (what, first) = if covered { ("质量门禁配置", format!("{gates} --require unit")) } else { ("单元测试", format!("{gates} --run unit")) };
    let (ok, output) = check(work, what, &first, observer).await?;
    if !ok {
        return Ok(Some(format!("{what}没通过：\n{}", tail(&output))));
    }
    let (ok, output) = check(work, "测试和项目检查", &format!("scripts/verify '{}'", work.base), observer).await?;
    if !ok {
        return Ok(Some(format!("scripts/verify 没通过：\n{}", tail(&output))));
    }
    if covered && count_tests(&work.worktree, &output).await?.unwrap_or(0) == 0 {
        let (ok, output) = check(work, "单元测试", &format!("{gates} --run unit"), observer).await?;
        if !ok {
            return Ok(Some(format!("单元测试没通过：\n{}", tail(&output))));
        }
    }
    Ok(None)
}

/// `scripts/verify` 会不会跑到单元门禁的命令：verify 调用登记的入口，入口里有这条命令（和 check_gates.py 的接线检查一样按文字认）。
fn verify_covers_unit(worktree: &Path) -> Result<bool> {
    const VERIFY: &str = "scripts/verify";
    let Some(gate) = gate(worktree)? else { return Ok(false) };
    let has = |file: &str, part: &str| {
        let text = std::fs::read_to_string(worktree.join(file)).unwrap_or_default();
        !part.is_empty() && text.lines().filter(|l| !l.trim_start().starts_with('#')).any(|l| l.contains(part))
    };
    Ok(!gate.entry.is_empty() && has(&gate.entry, &gate.command) && (gate.entry == VERIFY || has(VERIFY, &gate.entry)))
}

/// 输出里执行过多少个测试；没写 count_pattern 是 None。它是 Python 正则（可能用到 Rust 不支持的写法），所以交给 python 数。
async fn count_tests(worktree: &Path, output: &str) -> Result<Option<u64>> {
    const CODE: &str = "import json,re,sys; p=json.load(open('quality-gates.json',encoding='utf-8'))['gates']['unit'].get('count_pattern',''); t=open(sys.argv[1],encoding='utf-8').read(); print(sum(int(n) for n in re.findall(p,t) if n.isdigit()) if p else '')";
    let file = std::env::temp_dir().join(format!("crewforge-{}.txt", uuid::Uuid::new_v4()));
    std::fs::write(&file, output)?;
    let counted = tokio::process::Command::new("python3").args(["-B", "-c", CODE]).arg(&file).current_dir(worktree).stderr(std::process::Stdio::null()).output().await;
    let _ = std::fs::remove_file(&file);
    Ok(String::from_utf8_lossy(&counted.context("无法运行 python3")?.stdout).trim().parse().ok())
}

/// 检查没有合理的时间上限（真实项目要十几分钟），这里只防止永远挂着；嫌久可以点停止。
const CHECK_LIMIT: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

/// 跑一条系统检查，返回 (是否成功, 完整输出)。能点停止：整组进程一起结束。开始和结束记进执行记录，界面据此显示在跑什么、跑了多久。
async fn check(work: &Work<'_>, what: &str, command: &str, observer: &dyn Observer) -> Result<(bool, String)> {
    logged_check(work, what, command, Value::Null, observer).await
}

/// 跑刚写好的测试：功能还没实现，失败才对。记下 `red`，界面据此不把它当成出错：
/// must 应当失败，may 已经有一版实现，通过、失败都正常。
async fn check_new_tests(work: &Work<'_>, command: &str, may_pass: bool, observer: &dyn Observer) -> Result<(bool, String)> {
    logged_check(work, "新写的单元测试", command, json!(if may_pass { "may" } else { "must" }), observer).await
}

async fn logged_check(work: &Work<'_>, what: &str, command: &str, red: Value, observer: &dyn Observer) -> Result<(bool, String)> {
    let (_stoppable, signal) = session::Stoppable::register(&work.project.id, work.id);
    let log = |kind: &str, data: Value| crate::transcript::append(&work.data_root, &work.project.id, work.id, kind, "", data);
    let started = std::time::Instant::now();
    log("check_start", json!({"what": what, "command": command}))?;
    observer.changed();
    let result = tokio::select! {
        biased;
        _ = signal.notified() => Err(anyhow::anyhow!(session::STOPPED)),
        out = watched(&work.data_root, &work.project.id, work.id, what, &work.worktree, command) => out,
    };
    let result = result.and_then(|out| if out.timed_out { bail!("{what}跑了 {} 小时还没结束，已终止。输出末尾：\n{}", CHECK_LIMIT.as_secs() / 3600, tail(&out.text)) } else { Ok((out.code == Some(0), out.text)) });
    log("check_end", json!({
        "what": what, "ok": result.as_ref().is_ok_and(|r| r.0), "error": result.as_ref().err().map(|e| e.to_string()), "duration_ms": started.elapsed().as_millis() as u64, "red": red,
    }))?;
    observer.changed();
    // 没跑成和角色交的东西无关
    result.map_err(flow::not_run)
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
    git_as_system(&work.worktree, &["commit", "-q", "--allow-empty", "-m", &message]).await?;
    for line in lines {
        app.append_event("waiver", Some(&work.project.id), json!({"requirement": work.id, "text": line}))?;
    }
    Ok(())
}

/// 标为阻塞并停下。工作区里没提交的改动先存一个提交，之后换角色处理时不丢也不挡路。
/// 任务文件里只写压成一行的前 300 字（清单要好读），完整原因记 `task_blocked` 事件，界面从那里读。
async fn block(app: &mut AppData, work: &Work<'_>, task: &str, reason: &str) -> Result<String> {
    if !git(&work.worktree, &["status", "--porcelain"]).await?.is_empty() {
        // 缓存文件不能跟着存进去；清掉后再点继续
        let found = crewforge_engine::workspace::bulk(&work.worktree)?;
        if !found.is_empty() {
            bail!("{}\n任务 {task} 原本要停下的原因：{reason}", crewforge_engine::workspace::describe_bulk(&found));
        }
        git(&work.worktree, &["add", "-A"]).await?;
        git_as_system(&work.worktree, &["commit", "-q", "-m", &format!("任务 {task}：阻塞时的改动")]).await?;
    }
    work.set_task(task, TaskState::Blocked, Some(&short_reason(reason))).await?;
    app.append_event("task_blocked", Some(&work.project.id), json!({"requirement": work.id, "task": task, "reason": reason}))?;
    bail!("任务 {task} 阻塞：{reason}")
}

/// 任务因为其他原因阻塞：停下之前先让架构师评估怎么解开、交给谁，人在卡片里确认（不再只显示原因）。
async fn block_and_assess<A: Approver>(app: &mut AppData, work: &Work<'_>, task: &Task, reason: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    // block 总是返回“任务阻塞”的错误（停下的信号），先留着，评估完再交出去
    let stopped = block(app, work, &task.id, reason).await;
    observer.changed();
    let proposal = crate::assess::Proposal { id: work.id, task: Some((&task.id, &task.title)), by: Role::Developer, reason, kind: crate::assess::Kind::Blocked };
    crate::assess::run(app, work.project, &proposal, approver, observer).await?;
    stopped.map(|_| ())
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
        .filter(|e| e.project_id.as_deref() == Some(project.id.as_str()))
        // 退回设计以前的同一个编号是另一个任务
        .take_while(|e| !(e.kind == "design_reopened" && e.data["requirement"].as_str() == task.split('-').next()))
        .find(|e| e.kind == "task_phase" && e.data["task"] == task)
        .map(|e| e.data))
}

fn ensure_ok(out: &Outcome, role: Role) -> Result<()> {
    if !out.forbidden.is_empty() {
        bail!("{}改了不该改的文件，没有提交：{}", role.name(), out.forbidden.join("、"));
    }
    if out.result.is_error {
        bail!("{}的会话以错误结束：{}", role.name(), out.result.error_reason());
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
