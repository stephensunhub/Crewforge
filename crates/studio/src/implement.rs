//! 任务实施（设计第 5.1 节的 5～8 步）：测试写测试 → 系统确认失败 → 开发实现 →
//! 系统确认通过且测试没被改过 → 合并。任务按依赖顺序一个一个做。
//!
//! 需要人的时候停下：改了检查脚本、门禁配置、对应关系或规则，或需求是高风险时先看改动再合并；
//! 开发认为测试有误、或几次都没过时任务标为阻塞。

use crate::flow::{self, BUILDING, DONE, MERGE_REVIEW, Observer, READY};
use crate::role::{self, Role};
use crate::session::{self, Approver, Mode, Outcome, Request, git, prepare_worktree};
use anyhow::{Context, Result, bail};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{Repo, Requirement, Task, TaskState, Verify};
use serde_json::{Value, json};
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

    fn requirement(&self) -> Result<Requirement> {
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

/// 开始或继续实施。
pub async fn run<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = drive(app, project, id, approver, observer).await;
    flow::record(app, project, id, result, observer)
}

/// 看过改动后同意合并，然后接着做。
pub async fn accept<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    let result = async {
        let work = Work::open(app, project, id).await?;
        let status = work.requirement()?.status;
        if status != MERGE_REVIEW {
            bail!("现在的状态是“{status}”，没有等你看的改动");
        }
        flow::set_status(&work.worktree, id, BUILDING).await?;
        flow::merge(project, &work.branch, &format!("合并需求 {id}（已由人看过）")).await?;
        app.append_event("merge_accepted", Some(&project.id), json!({"requirement": id}))?;
        observer.changed();
        drive(app, project, id, approver, observer).await
    }
    .await;
    flow::record(app, project, id, result, observer)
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
        let task = work.repo()?.tasks(id)?.into_iter().find(|t| t.state == TaskState::Blocked).context("没有阻塞的任务")?;
        work.set_task(&task.id, TaskState::InProgress, None).await?;
        // 记下从哪一步重新做，和人的意见
        let phase = if role == Role::Tester { "test" } else { "implement" };
        let previous = last_phase(app, project, &task.id)?;
        let mut record = json!({"requirement": id, "task": task.id, "phase": phase, "comment": comment});
        // 实现做过一版后再改测试：已有实现可能让新测试直接通过
        if phase == "test" {
            record["rework"] = json!(previous.as_ref().is_some_and(|p| p["phase"] == "implement"));
        } else {
            record["test_commit"] = previous.map(|p| p["test_commit"].clone()).unwrap_or(Value::Null);
        }
        app.append_event("task_phase", Some(&project.id), record)?;
        observer.changed();
        drive(app, project, id, approver, observer).await
    }
    .await;
    flow::record(app, project, id, result, observer)
}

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

async fn drive<A: Approver>(app: &mut AppData, project: &Project, id: &str, approver: &A, observer: &dyn Observer) -> Result<()> {
    loop {
        let work = Work::open(app, project, id).await?;
        let requirement = work.requirement()?;
        match requirement.status.as_str() {
            READY => {
                flow::set_status(&work.worktree, id, BUILDING).await?;
                observer.changed();
                continue;
            }
            BUILDING => {}
            DONE => {
                flow::merge(project, &work.branch, &format!("合并需求 {id}")).await?;
                return Ok(());
            }
            MERGE_REVIEW => return Ok(()),
            other => bail!("现在的状态是“{other}”，任务清单批准后才能实施"),
        }
        let arch = requirement.level == flow::ARCH_LEVEL;
        // 骨架需求本身就是去接测试门禁的，不要求先有
        if !arch && gate(&work.worktree)?.is_none() {
            setup_tests(app, &work, Role::Developer, Mode::Setup, approver, observer).await?;
            observer.changed();
            continue;
        }

        let tasks = work.repo()?.tasks(id)?;
        if let Some(blocked) = tasks.iter().find(|t| t.state == TaskState::Blocked) {
            bail!("任务 {} 阻塞：{}。请决定让测试还是开发处理", blocked.id, blocked.blocked.clone().unwrap_or_default());
        }
        let finished = |dep: &String| tasks.iter().any(|t| &t.id == dep && matches!(t.state, TaskState::Done | TaskState::Cancelled));
        let open: Vec<&Task> = tasks.iter().filter(|t| matches!(t.state, TaskState::Pending | TaskState::InProgress)).collect();
        let Some(task) = open.iter().find(|t| t.state == TaskState::InProgress).or_else(|| open.iter().find(|t| t.depends.iter().all(finished))) else {
            if !open.is_empty() {
                bail!("剩下的任务互相依赖，没有可以开始的：{}", open.iter().map(|t| t.id.as_str()).collect::<Vec<_>>().join("、"));
            }
            if arch {
                // 骨架做完：测试门禁要接上并通过；合并前一定给人看一次
                if gate(&work.worktree)?.is_none() {
                    setup_tests(app, &work, Role::Architect, Mode::Scaffold, approver, observer).await?;
                    return Ok(());
                }
                check_green(&work).await.map_err(|e| e.context("骨架做完后检查没通过"))?;
                if !accepted(app, project, id)? {
                    flow::set_status(&work.worktree, id, MERGE_REVIEW).await?;
                    observer.changed();
                    return Ok(());
                }
            }
            update_maps(app, &work, approver, observer).await?;
            flow::set_status(&work.worktree, id, DONE).await?;
            flow::merge(project, &work.branch, &format!("合并需求 {id}：完成")).await?;
            observer.changed();
            return Ok(());
        };
        let task = (*task).clone();
        // 测试已经写好、做到一半的任务不并主分支，免得别处来的测试改动被当成开发改的
        if last_phase(app, project, &task.id)?.is_none_or(|p| p["phase"] != "implement") {
            sync_with_base(&work).await?;
        }
        if arch {
            // 骨架需求：架构师亲自做，不写测试先行；任务先留在需求分支上，等人看过一起合并
            build_scaffold_task(app, &work, &task, approver, observer).await?;
            observer.changed();
            continue;
        }
        build_task(app, &work, &task, approver, observer).await?;
        observer.changed();
        if hold_for_review(&work, &requirement).await? {
            return Ok(());
        }
        flow::merge(project, &work.branch, &format!("合并任务 {}：{}", task.id, task.title)).await?;
    }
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
    bail!("任务都已合并，但地图没更新好，点“继续实施”重试：{reason}")
}

/// 需要人看时把状态改成待审并停下。
async fn hold_for_review(work: &Work<'_>, requirement: &Requirement) -> Result<bool> {
    let changed = git(&work.worktree, &["diff", "--name-only", &format!("{}...HEAD", work.base)]).await?;
    let sensitive = changed.lines().any(role::is_protected);
    if !sensitive && requirement.level != "高风险" {
        return Ok(false);
    }
    flow::set_status(&work.worktree, work.id, MERGE_REVIEW).await?;
    Ok(true)
}

/// 主分支有新提交（别的需求合进来了）时先并到需求分支上。
pub(crate) async fn sync_with_base(work: &Work<'_>) -> Result<()> {
    if git(&work.worktree, &["rev-list", "--count", &format!("HEAD..{}", work.base)]).await? == "0" {
        return Ok(());
    }
    flow::ensure_clean(&work.worktree).await?;
    let merged = git(&work.worktree, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "merge", "-q", "--no-edit", &work.base]).await;
    if let Err(e) = merged {
        let _ = git(&work.worktree, &["merge", "--abort"]).await;
        return Err(e.context(format!("把 {} 并到需求分支时冲突，请在 {} 里手工处理", work.base, work.worktree.display())));
    }
    Ok(())
}

pub(crate) struct Gate {
    command: String,
    /// 能和测试分开的构建命令；没有构建步骤的语言留空
    build: String,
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

/// 这个需求已经被人看过并同意合并过。
fn accepted(app: &AppData, project: &Project, id: &str) -> Result<bool> {
    Ok(app.events()?.events.iter().any(|e| e.kind == "merge_accepted" && e.project_id.as_deref() == Some(project.id.as_str()) && e.data["requirement"] == id))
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
    check_green(work).await.map_err(|e| e.context("测试框架搭好后检查没通过"))?;
    note_waivers(app, work, &out).await?;
    flow::set_status(&work.worktree, work.id, MERGE_REVIEW).await?;
    Ok(())
}

async fn build_task<A: Approver>(app: &mut AppData, work: &Work<'_>, task: &Task, approver: &A, observer: &dyn Observer) -> Result<()> {
    if task.state != TaskState::InProgress {
        work.set_task(&task.id, TaskState::InProgress, None).await?;
        observer.changed();
    }
    let previous = last_phase(app, work.project, &task.id)?;
    let comment = previous.as_ref().and_then(|p| p["comment"].as_str()).map(|c| format!("\n\n提出人的意见：{c}")).unwrap_or_default();
    // 测试已经写好并确认失败过时，直接从实现开始
    let test_commit = match previous.as_ref().filter(|p| p["phase"] == "implement").and_then(|p| p["test_commit"].as_str()) {
        Some(commit) => commit.to_string(),
        None => {
            let rework = previous.as_ref().is_some_and(|p| p["rework"] == true);
            write_tests(app, work, task, &comment, rework, approver, observer).await?
        }
    };
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": task.id, "phase": "implement", "test_commit": test_commit}))?;
    observer.changed();
    implement(app, work, task, &test_commit, &comment, approver, observer).await?;
    work.set_task(&task.id, TaskState::Done, None).await
}

/// 测试写测试，系统确认它失败。返回写完测试时的提交。
async fn write_tests<A: Approver>(
    app: &mut AppData,
    work: &Work<'_>,
    task: &Task,
    comment: &str,
    rework: bool,
    approver: &A,
    observer: &dyn Observer,
) -> Result<String> {
    app.append_event("task_phase", Some(&work.project.id), json!({"requirement": work.id, "task": task.id, "phase": "test"}))?;
    observer.changed();
    let mut instruction = format!(
        "为这个任务写自动测试，覆盖它要求的用例，测试名或描述里带用例编号。实现还不存在，现在运行测试应当失败。\
         如果因为缺少函数或类型而编译不过，可以加最小的空实现让它能编译（不写任何业务逻辑）。不要实现功能。{comment}"
    );
    let mut reason = String::new();
    for _ in 0..ATTEMPTS {
        let out = execute(app, work, &task.id, Role::Tester, &instruction, Mode::Stubs, "test", approver, observer).await?;
        ensure_ok(&out, Role::Tester)?;
        match check_red(work, task, rework).await? {
            None => return git(&work.worktree, &["rev-parse", "HEAD"]).await,
            Some(problem) => {
                instruction = format!("系统检查没通过，请改：{problem}");
                reason = problem;
            }
        }
    }
    block(work, &task.id, &format!("测试写了 {ATTEMPTS} 次仍不合格：{reason}")).await
}

/// 测试合格返回 None，否则返回原因。may_pass：已经有一版实现，不再要求它失败。
async fn check_red(work: &Work<'_>, task: &Task, may_pass: bool) -> Result<Option<String>> {
    let gate = gate(&work.worktree)?.context("单元测试门禁没接上")?;
    let missing = missing_cases(work, task).await?;
    if !missing.is_empty() {
        return Ok(Some(format!("这些用例在测试代码里找不到编号：{}", missing.join("、"))));
    }
    if !gate.build.is_empty() {
        let (ok, output) = shell(&work.worktree, &gate.build).await?;
        if !ok {
            return Ok(Some(format!("编译没通过，这不算测试失败。输出末尾：\n{output}")));
        }
    }
    let (ok, _) = shell(&work.worktree, &gate.command).await?;
    Ok((ok && !may_pass).then(|| "测试现在就通过了，说明没有测到要实现的东西".to_string()))
}

/// 任务要求的自动用例里，测试文件中找不到编号的。编号里的连字符也可以写成下划线。
async fn missing_cases(work: &Work<'_>, task: &Task) -> Result<Vec<String>> {
    let manual: Vec<String> = work.repo()?.cases()?.into_iter().filter(|c| c.verify == Verify::Manual).map(|c| c.id).collect();
    let files = git(&work.worktree, &["ls-files"]).await?;
    // 框架副本的自测里也有示例用例编号，不能算项目的测试
    let own = |f: &&str| role::is_test(f) && !f.starts_with("agent-playbook/");
    let tests: String = files.lines().filter(own).filter_map(|f| std::fs::read_to_string(work.worktree.join(f)).ok()).collect();
    Ok(task
        .cases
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
        "实现这个任务，让它要求的测试通过。不能改测试文件、用例和 bug。同时更新受影响的文档，新代码在 knowledge-map.json 登记。\
         如果你认为测试或用例本身是错的，不要改实现去迁就，回复以“测试有误：”开头并说明理由。如果做这个任务需要改项目的总体设计（技术栈、版本、框架、基础设施），也不要自己改或绕开，回复以“需要改架构：”开头并说明原因；总体设计只有架构会话能改。\
         只有改了 knowledge-map.json 登记的代码、对应文档确实不用改时，才在回复里单独写一行“文档无需更新（名称）：原因”，名称用那里 map 的 name。做完运行 scripts/check。{comment}"
    );
    let mut reason = String::new();
    for _ in 0..ATTEMPTS {
        let out = execute(app, work, &task.id, Role::Developer, &instruction, Mode::Normal, "implement", approver, observer).await?;
        if out.result.is_error {
            bail!("开发的会话以错误结束（{}）", out.result.subtype);
        }
        if !out.forbidden.is_empty() {
            // 拦下：把不该改的文件还原到写完测试时的样子，其余改动保留
            for path in &out.forbidden {
                restore(work, test_commit, path).await?;
            }
            app.append_event("forbidden_restored", Some(&work.project.id), json!({"requirement": work.id, "task": task.id, "files": out.forbidden}))?;
            reason = format!("你改了不能改的文件，已经还原：{}", out.forbidden.join("、"));
            instruction = format!("{reason}。只改实现和文档，重新做。");
            continue;
        }
        // 做这个任务要改总体设计：不是实现的事，也不是测试的事，送去架构会话
        if let Some(why) = out.result.text.trim_start().strip_prefix("需要改架构") {
            let why = why.trim_start_matches(['：', ':']).trim();
            return block(work, &task.id, &format!("{}{why}", flow::ARCH_PREFIX)).await.map(|_| ());
        }
        if let Some(why) = out.result.text.trim_start().strip_prefix("测试有误") {
            let why = why.trim_start_matches(['：', ':']).trim();
            return block(work, &task.id, &format!("开发认为测试有误：{why}")).await.map(|_| ());
        }
        note_waivers(app, work, &out).await?;
        // 测试文件自写完后不能有任何变化（含开发自己提交的）
        let touched: Vec<String> = work.changed_since(test_commit).await?.into_iter().filter(|p| role::is_test(p) || p.starts_with("docs/用例/")).collect();
        if !touched.is_empty() {
            reason = format!("测试或用例在写完后被改过：{}", touched.join("、"));
            return block(work, &task.id, &reason).await.map(|_| ());
        }
        match check_green(work).await {
            Ok(()) => return Ok(()),
            Err(e) => {
                reason = format!("{e:#}");
                instruction = format!("系统检查没通过，请改实现（不要改测试）：\n{reason}");
            }
        }
    }
    block(work, &task.id, &format!("实现了 {ATTEMPTS} 次仍没通过：{reason}")).await.map(|_| ())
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
async fn block(work: &Work<'_>, task: &str, reason: &str) -> Result<String> {
    if !git(&work.worktree, &["status", "--porcelain"]).await?.is_empty() {
        git(&work.worktree, &["add", "-A"]).await?;
        git(&work.worktree, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "commit", "-q", "-m", &format!("任务 {task}：阻塞时的改动")]).await?;
    }
    let line: String = reason.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
    work.set_task(task, TaskState::Blocked, Some(&line)).await?;
    bail!("任务 {task} 阻塞：{reason}")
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
    observer.allow_call()?;
    session::run(app, &request, approver, &|event| observer.event(role, event)).await
}
