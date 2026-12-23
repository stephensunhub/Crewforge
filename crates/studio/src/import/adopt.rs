//! 接入分支：放框架文件（系统）、起草文档（架构师）、检查（系统）。都在 `import` 分支的工作区里，人看过才合并。

use crewforge_engine::workspace::git_as_system;
use super::baseline::{self, Outcome, Status, Verdict};
use super::{State, reset};
use crate::session::git;
use anyhow::{Context, Result, bail};
use crewforge_engine::command;
use crewforge_store::app::Project;
use crewforge_store::{maps, scaffold};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

pub const RECORD: &str = "docs/接入记录.md";
pub const UNIT: &str = "scripts/unit";
const SCOPE: &str = "docs/范围.md";
const KNOWLEDGE_BASELINE: &str = "knowledge-baseline.json";
const LINKS_BASELINE: &str = "links-baseline.json";
/// 架构师起草时能改的文件。
pub const DRAFTED: &[&str] = &[
    SCOPE, maps::OVERALL, maps::TECH, maps::BUSINESS, RECORD, "AGENTS.md", "CLAUDE.md", "knowledge-map.json", "quality-gates.json",
    "scripts/check", "scripts/verify", "scripts/e2e", UNIT,
];
/// 接入前就有的话，原来的每一行都要留着（除非是格式要改的 JSON）。
const KEEP_LINES: &[&str] = &[SCOPE, maps::OVERALL, RECORD, "AGENTS.md", "CLAUDE.md", "scripts/check", "scripts/verify", "scripts/e2e", UNIT];
const LISTED: usize = 20;
/// 失败的测试输出给架构师看多少（字符）
const FAILURE_KEEP: usize = 6_000;

/// 仓库已经有自己的 git hook：不放框架的，也不改设置。
pub async fn hooks_in_use(project: &Project) -> Result<bool> {
    let root = &project.path;
    if git(root, &["config", "core.hooksPath"]).await.is_ok() {
        return Ok(true);
    }
    let tracked = git(root, &["ls-files", "--", ".husky", ".githooks", "lefthook.yml", ".lefthook.yml", ".pre-commit-config.yaml"]).await?;
    let active = std::fs::read_dir(root.join(".git/hooks")).into_iter().flatten().flatten().any(|e| !e.file_name().to_string_lossy().ends_with(".sample") && e.path().is_file());
    Ok(!tracked.is_empty() || active)
}

fn cell(text: &str) -> String {
    // 模型写的文字放进表格：去掉会被当成表格、链接、路径引用的写法
    text.replace('\n', " ").replace('|', "／").replace('`', "").replace("](", "] (")
}

fn describe(o: &Outcome) -> &'static str {
    match o.status {
        Status::Passed => "通过",
        Status::Failed => "失败",
        Status::Flaky => "时好时坏",
        Status::Timeout => "超时",
        Status::Skipped => "没运行",
    }
}

/// 接入记录由系统按报告、人的回答和基线写成，不让模型转述。
pub fn record(state: &State) -> String {
    let mut out = format!(
        "# 协作接入记录\n\n框架版本：{}\n新会话验收：未做\n接入方式：由 Crewforge 导入已有项目，调查时的提交是 {}\n\n下表是接入前调查的结论；门禁现在的状态以 quality-gates.json 为准。\n\n| # | 项目 | 状态 | 结论与位置 |\n|---|---|---|---|\n",
        scaffold::PLAYBOOK_VERSION,
        state.base.chars().take(12).collect::<String>()
    );
    for (no, name, _) in super::report::checklist() {
        let item = state.report.checklist.iter().find(|i| i.no == no);
        out += &format!("| {no} | {name} | {} | {} |\n", item.map_or("待定", |i| &i.status), cell(item.map_or("", |i| &i.note)));
    }
    out += "\n## 提出人的回答\n\n";
    for q in &state.report.questions {
        out += &format!("- {} → {}\n", cell(&q.question), state.answers.get(&q.question).map_or("未知（没有回答）".to_string(), |a| cell(a)));
    }
    if !state.corrections.is_empty() {
        out += &format!("- 对调查报告的更正：{}\n", cell(&state.corrections));
    }
    out += "\n## 未知事项\n\n";
    for u in &state.report.unknown {
        out += &format!("- {}\n", cell(u));
    }
    out += "\n## 接入前的测试基线\n\n| 类型 | 命令 | 结果 | 本来就失败的 | 时好时坏的 |\n|---|---|---|---|---|\n";
    for o in &state.outcomes {
        out += &format!("| {} | {} | {} | {} | {} |\n", o.kind, cell(&o.command), describe(o), cell(&o.failing.join("；")), cell(&o.flaky.join("；")));
    }
    out += "\n## 已有文档\n\n原文没有改动。可信度是接入时对照代码的判断，“没有逐份看”的用之前先核对。\n\n| 文档 | 类别 | 可信度 | 依据 | 处理 |\n|---|---|---|---|---|\n";
    for d in &state.report.docs {
        out += &format!("| {} | {} | {} | {} | {} |\n", cell(&d.path), cell(&d.category), cell(&d.trust), cell(&d.basis), cell(&d.action));
    }
    out
}

/// 给架构师的起草要求。
pub fn instruction(state: &State, project: &Project, today: &str) -> String {
    let answers: Vec<String> = state.report.questions.iter().map(|q| format!("- {} → {}", q.question, state.answers.get(&q.question).map_or("没有回答，按未知处理", |a| a))).collect();
    let results: Vec<String> = state
        .outcomes
        .iter()
        .map(|o| {
            let mut line = format!("- [{}] {} → {}", o.kind, o.command, describe(o));
            for (label, names) in [("每次都失败", &o.failing), ("时好时坏", &o.flaky), ("可能缺工具", &o.missing)] {
                if !names.is_empty() {
                    line += &format!("\n  {label}：{}", names.join("；"));
                }
            }
            // 同一条命令里各个测试失败的原因可能不同，给出输出才分得清
            if !(o.failing.is_empty() && o.flaky.is_empty()) {
                line += &format!("\n  输出末尾：\n````\n{}\n````", o.output.chars().skip(o.output.chars().count().saturating_sub(FAILURE_KEEP)).collect::<String>());
            }
            line
        })
        .collect();
    let gate = match baseline::verdict(&state.outcomes) {
        Verdict::Ready => "测试全部通过：unit 标“已接入”。".to_string(),
        Verdict::Excludable => format!(
            "有本来就失败或时好时坏的测试：unit 标“已接入”，在 {UNIT} 里用测试运行器自己的参数只排除上面列出的这些（不能整个文件、整个目录地排除，也不改测试文件）。\
             每个被排除的在 quality-gates.json 的 skips 登记一项：path 写测试所在文件，reason 写测试名和它自己的失败原因（对照输出逐个写，缺工具的写明缺什么，看不出的写“原因未查”），owner 写“提出人”，until 写 {today} 起 30 天内的日期。"
        ),
        Verdict::NoTests => "没有测试：unit 保持“待定”，due 写“第一个需求实施时”，不要建测试框架。".to_string(),
        Verdict::Unusable => "测试没跑起来或认不出是哪些失败：unit 保持“待定”，due 里写清卡在哪、怎样才能接入。".to_string(),
    };
    let templates: String = state.kept.iter().map(|(path, text)| format!("\n### {path}\n\n````\n{text}\n````\n")).collect();
    format!(
        "提出人确认了调查结论，现在起草接入文档。系统已经放好框架文件（agent-playbook/）和缺的模板，{RECORD} 也由系统写好了。\n\
         项目名称：{name}。简介：{description}。边界：{scope}。\n\n\
         提出人的回答：\n{answers}\n更正：{corrections}\n\n\
         基线：\n{results}\n\n\
         **只能改这些文件**：{files}。不改业务代码、测试和其他任何已有文档；它们只能被链接。\n\n\
         通用要求：\n\
         - 写现状，不写理想。对照代码确认过的直接写；从代码推断的在句末标“（推断）”；查不到的写“未知”。不编选型理由和业务规则，不写用例。\n\
         - 旧文档有用的用 Markdown 链接指过去，不抄一遍；链接用相对当前文件的路径，只链真实存在的文件。反引号里带 / 的写法会被当成仓库路径检查，只写存在的。\n\
         - 仓库已有的规则和框架约定冲突时，以已有规则和提出人的回答为准，在 AGENTS.md 的“本项目对通用协议的覆盖”里写明。\n\n\
         要写的：\n\
         1. {SCOPE}：目标用户与问题、长期做什么、不做什么。以提出人的回答为准。\n\
         2. {overall}：按固定格式。版本取自锁文件或清单，原因查不到写“未知（导入前已选定）”，“集成测试”一行写怎么操作真实的产品。\n\
         3. {tech}：模块表覆盖所有代码文件（测试和 scripts/ 除外），模块列写实际存在的目录或文件，不加反引号；依赖写实际情况，违反分层的照实写。另有“## 命令”一节写怎么启动、构建和测试。\n\
         4. {business}：“## 功能”列功能结构，节点不挂用例链接；旧文档里的业务规则另起一节链接过去。\n\
         5. knowledge-map.json：map 覆盖所有代码文件（包括测试）。每项 name、code（通配写法，* 能匹配多级目录）、docs（一般是 {tech}）；确实不需要文档的 docs 留空并写 reason。第三方代码和生成物用 ignore_code。不要用 budgets、ignore、external_prefixes 绕过检查：旧文件超预算和失效引用由系统记基线。\n\
         6. quality-gates.json：{gate}\n\
            unit 已接入时：command 写 {UNIT}，entry 写 scripts/check，count_pattern 是能从输出里取出执行的测试数的正则（唯一一个捕获组，各次匹配会相加），injection 写你真的故意弄失败一次、确认 scripts/check 非零退出的结果（验证后还原）。其他门禁按现状写，没接入的写“待定”和 due，guard 已由 scripts/check 运行。\n\
         7. {UNIT}（unit 已接入时新建，可执行，#!/bin/sh 加 set -eu，先切到仓库根目录）：运行确认过的全部测试命令，不用 || true 之类的写法。以后每个需求都在全新的检出里跑它，所以依赖没装时要先装好。输出里没有测试数的运行器，加参数让它输出。\n\
         8. scripts/check：原有内容保留；要依次调用 agent-playbook/scripts/ 下的 guard.py、check_knowledge.py、check_gates.py、check_links.py、check_unit_gate.py，unit 已接入时再调用 {UNIT}。\n\
         9. scripts/verify：接收基准分支参数，运行 scripts/check、check_knowledge.py --changed、guard.py --changed。\n\
         10. AGENTS.md 和 CLAUDE.md：原有内容一行不删，补上框架模板里缺的部分。补的要短，也要满足仓库自己的提交检查（比如对入口文件大小的限制，先看它的 hook）：AGENTS.md 要让人读到 agent-playbook/core.md、{overall}、{RECORD} 和命令；CLAUDE.md 不是指向 AGENTS.md 的软链接时，开头要有 @AGENTS.md 和 @agent-playbook/core.md，一般只补这两行，别的写进 AGENTS.md。\n\
         {kept_note}{templates}\n\
         做完运行 scripts/check，能修的修好。失效路径和失效链接里，旧文档的由系统记成基线，不用管；你写的要改对。knowledge-baseline.json 和 links-baseline.json 由系统生成，不要建。\n\
         最后回复：每个文件写了什么、哪些是推断、哪些要提出人重点看。",
        name = project.name,
        description = if project.description.is_empty() { "没填" } else { &project.description },
        scope = if project.scope.is_empty() { "没填" } else { &project.scope },
        answers = if answers.is_empty() { "- 没有问题".into() } else { answers.join("\n") },
        corrections = if state.corrections.is_empty() { "无" } else { &state.corrections },
        results = if results.is_empty() { "- 没有运行命令".into() } else { results.join("\n") },
        files = DRAFTED.join("、"),
        overall = maps::OVERALL,
        tech = maps::TECH,
        business = maps::BUSINESS,
        kept_note = if state.kept.is_empty() { "" } else { "\n这些文件仓库原来就有，没有覆盖；下面是框架模板里对应的内容，供你补缺：\n" },
    )
}

/// 把旧文档的失效路径、失效链接记成基线并提交。返回起草的文档自己的问题：这些不能进基线。
pub async fn write_baselines(wt: &Path, state: &State) -> Result<Vec<String>> {
    // 先清掉依赖和构建产物：有它们在，指向产物的失效路径会被当成存在，漏记进基线
    git(wt, &["clean", "-q", "-ffdx"]).await?;
    let mut found = Vec::new();
    for script in ["check_knowledge.py", "check_links.py"] {
        let out = command::run(wt, &format!("python3 -B agent-playbook/scripts/{script} --write-baseline"), Duration::from_secs(300)).await?;
        if out.code != Some(0) {
            found.push(format!("{script} 没法运行：{}", tail(&out.text)));
        }
    }
    if !found.is_empty() {
        return Ok(found);
    }
    let load = |name: &str| -> Result<serde_json::Map<String, Value>> { Ok(serde_json::from_str(&std::fs::read_to_string(wt.join(name)).with_context(|| format!("没有生成 {name}"))?)?) };
    let old = |file: &str| {
        let spec = format!("{}:{file}", state.base);
        async move { git(wt, &["cat-file", "-e", &spec]).await.is_ok() }
    };
    let knowledge = load(KNOWLEDGE_BASELINE)?;
    let links = load(LINKS_BASELINE)?;
    for file in DRAFTED.iter().filter(|f| f.ends_with(".md")) {
        if old(file).await {
            continue;
        }
        for key in knowledge.keys() {
            if let Some(path) = key.strip_prefix(&format!("path:{file}:")) {
                found.push(format!("{file} 引用的路径不存在：{path}"));
            } else if key.starts_with("budget:") && key.ends_with(&format!(":{file}")) {
                found.push(format!("{file} 太长（{key}）"));
            }
        }
        for target in links.get(*file).and_then(Value::as_object).into_iter().flat_map(|t| t.keys()) {
            found.push(format!("{file} 的链接指向不存在的文件：{target}"));
        }
    }
    for (name, empty) in [(KNOWLEDGE_BASELINE, knowledge.is_empty()), (LINKS_BASELINE, links.is_empty())] {
        if empty {
            std::fs::remove_file(wt.join(name))?;
        }
    }
    commit(wt, "接入 Crewforge：旧文档的失效引用记为基线").await?;
    Ok(found)
}

/// 用 Crewforge 的身份提交工作区里的全部改动；没有改动就不提交。
pub async fn commit(wt: &Path, title: &str) -> Result<()> {
    git(wt, &["add", "-A"]).await?;
    if git(wt, &["status", "--porcelain"]).await?.is_empty() {
        return Ok(());
    }
    git_as_system(wt, &["commit", "-q", "-m", title]).await?;
    Ok(())
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

/// 不运行项目代码就能看出来的问题。
pub async fn structure(wt: &Path, project: &Project, state: &State) -> Result<Vec<String>> {
    let mut found = Vec::new();
    let read = |path: &str| std::fs::read_to_string(wt.join(path)).unwrap_or_default();

    // 改动范围：只能新增，或改允许的文件
    let changed = git(wt, &["diff", "--name-status", "--no-renames", &state.base, "HEAD"]).await?;
    for line in changed.lines() {
        let Some((status, path)) = line.split_once('\t') else { continue };
        if status != "A" && !DRAFTED.contains(&path) && path != ".gitignore" && !path.starts_with("agent-playbook/") {
            found.push(format!("改动了接入范围以外的已有文件：{path}"));
        }
    }
    for path in KEEP_LINES {
        let Ok(before) = git(wt, &["show", &format!("{}:{path}", state.base)]).await else { continue };
        // 软链接在 git 里存的是目标路径，不是内容：只要求它还是原来的链接
        if git(wt, &["ls-tree", &state.base, "--", path]).await?.starts_with("120000") {
            if std::fs::read_link(wt.join(path)).ok().as_deref() != Some(Path::new(&before)) {
                found.push(format!("{path} 原来是指向 {before} 的软链接，要保留"));
            }
            continue;
        }
        let text = read(path);
        let now: BTreeSet<&str> = text.lines().map(str::trim).collect();
        let lost: Vec<&str> = before.lines().map(str::trim).filter(|l| !l.is_empty() && !now.contains(l)).collect();
        if !lost.is_empty() {
            found.push(format!("{path} 原来的 {} 行不见了，要保留，比如：{}", lost.len(), lost.iter().take(3).map(|l| l.chars().take(100).collect::<String>()).collect::<Vec<_>>().join(" / ")));
        }
    }

    for path in [SCOPE, maps::OVERALL, maps::TECH, maps::BUSINESS] {
        if read(path).trim().is_empty() {
            found.push(format!("{path} 还没写"));
        }
    }
    found.extend(maps::problems(wt));
    found.extend(maps::overall_problems(&read(maps::OVERALL)).into_iter().map(|p| format!("{}：{p}", maps::OVERALL)));
    let here = Project { path: wt.into(), ..project.clone() };
    let view = crate::maps::view(&here).await?;
    if !view.missing.is_empty() {
        found.push(format!("技术地图里这些模块在仓库里不存在：{}", some(view.missing.iter().map(|m| m.path.as_str()))));
    }
    if !view.unlisted.is_empty() {
        found.push(format!("这些代码没有任何模块覆盖：{}", some(view.unlisted.iter().map(String::as_str))));
    }
    found.extend(unmapped(wt).await?);

    let agents = read("AGENTS.md");
    for wanted in ["agent-playbook/core.md", maps::OVERALL, RECORD] {
        if !agents.contains(wanted) {
            found.push(format!("AGENTS.md 里没有提到 {wanted}"));
        }
    }
    let linked = std::fs::read_link(wt.join("CLAUDE.md")).is_ok_and(|to| to.ends_with("AGENTS.md"));
    let claude = read("CLAUDE.md");
    if !linked && !["@AGENTS.md", "@agent-playbook/core.md"].iter().all(|l| claude.lines().any(|x| x.trim() == *l)) {
        found.push("CLAUDE.md 里要有单独成行的 @AGENTS.md 和 @agent-playbook/core.md".into());
    }
    for (script, wanted) in [
        ("scripts/check", &["guard.py", "check_knowledge.py", "check_gates.py", "check_links.py", "check_unit_gate.py"][..]),
        ("scripts/verify", &["scripts/check", "check_knowledge.py --changed", "guard.py --changed"][..]),
    ] {
        let text: String = read(script).lines().filter(|l| !l.trim_start().starts_with('#')).map(|l| format!("{l}\n")).collect();
        for w in wanted.iter().filter(|w| !text.contains(**w)) {
            found.push(format!("{script} 里没有调用 {w}"));
        }
    }
    found.extend(gate_problems(&read("quality-gates.json"), baseline::verdict(&state.outcomes)));
    Ok(found)
}

fn some<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let all: Vec<&str> = items.collect();
    let more = if all.len() > LISTED { format!(" 等 {} 个", all.len()) } else { String::new() };
    format!("{}{more}", all[..all.len().min(LISTED)].join("、"))
}

fn gate_problems(text: &str, verdict: Verdict) -> Vec<String> {
    let Ok(config) = serde_json::from_str::<Value>(text) else { return vec!["quality-gates.json 不是合法的 JSON".into()] };
    let unit = &config["gates"]["unit"];
    let status = unit["status"].as_str().unwrap_or_default();
    let mut found = Vec::new();
    match (verdict, status) {
        (Verdict::Ready | Verdict::Excludable, "已接入") | (Verdict::Unusable, "待定" | "已接入") | (Verdict::NoTests, "待定") => {}
        (Verdict::Ready | Verdict::Excludable, _) => found.push("基线里的测试能用，unit 门禁要标“已接入”".into()),
        _ => found.push("这次的基线接不了单元测试，unit 门禁要保持“待定”".into()),
    }
    if status == "已接入" && (unit["command"] != UNIT || unit["entry"] != "scripts/check") {
        found.push(format!("unit 门禁的 command 要写 {UNIT}，entry 要写 scripts/check"));
    }
    if verdict == Verdict::Excludable && config["skips"].as_array().is_none_or(Vec::is_empty) {
        found.push("排除了本来就失败的测试，要在 quality-gates.json 的 skips 里逐项登记".into());
    }
    found
}

/// 知识地图没有覆盖的代码文件：以后改到它们会被对齐检查拦住。判断方式直接用框架脚本里的。
async fn unmapped(wt: &Path) -> Result<Vec<String>> {
    // 先把脚本目录换到最前面再导入别的，免得仓库根目录下同名的文件被当成标准库
    const CODE: &str = "import sys; sys.path[0] = 'agent-playbook/scripts'; import check_knowledge as k; c = k.load(k.CONFIG, {}); r = k.load_rules(c); print('\\n'.join(f for f in k.git('ls-files') if k.is_code(f, c) and not any(k.match(f, x['code']) for x in r)))";
    let out = command::run(wt, &format!("python3 -B -c \"{CODE}\""), Duration::from_secs(120)).await?;
    if out.code != Some(0) {
        return Ok(vec![format!("knowledge-map.json 读不出来：{}", tail(&out.text))]);
    }
    let files: Vec<&str> = out.text.lines().filter(|l| !l.is_empty()).collect();
    Ok(if files.is_empty() { Vec::new() } else { vec![format!("knowledge-map.json 没有登记这些代码：{}", some(files.into_iter()))] })
}

/// 在全新的检出里真的跑一遍：以后每个需求都从这样的检出开始。再按确认过的命令重跑，和接入前比。
pub async fn verify(wt: &Path, state: &State) -> Result<Vec<String>> {
    // 连同被忽略的依赖和产物一起清掉；这是 Crewforge 自己的工作区
    git(wt, &["clean", "-q", "-ffdx"]).await?;
    let each = Duration::from_secs(state.timeout_minutes.max(1) * 60);
    let whole = each * (state.commands.len() as u32 + 1);
    let gates: Value = serde_json::from_str(&std::fs::read_to_string(wt.join("quality-gates.json"))?)?;
    let base = &state.base;
    let commands = if gates["gates"]["unit"]["status"] == "已接入" {
        vec!["python3 -B agent-playbook/scripts/check_gates.py --run unit".to_string(), format!("scripts/verify {base}")]
    } else {
        // 单元门禁待定时 scripts/check 会如实失败，这里跑其余的检查
        ["guard.py", "check_knowledge.py", "check_gates.py", "check_links.py"]
            .iter()
            .map(|s| format!("python3 -B agent-playbook/scripts/{s}"))
            .chain(["check_knowledge.py", "guard.py"].iter().map(|s| format!("python3 -B agent-playbook/scripts/{s} --changed {base}")))
            .collect()
    };
    let mut found = Vec::new();
    for c in &commands {
        let out = command::run(wt, c, whole).await?;
        if out.code != Some(0) {
            ready(&out.text)?;
            let why = if out.timed_out { "超时".to_string() } else { tail(&out.text) };
            found.push(format!("{c} 没通过：\n{why}"));
            break;
        }
    }
    if found.is_empty() {
        let after = baseline::run(wt, &state.commands, each, &|_| Ok(())).await?;
        after.iter().filter(|o| o.status != Status::Passed).try_for_each(|o| ready(&o.output))?;
        found = worse(&state.outcomes, &after);
    }
    let head = git(wt, &["rev-parse", "HEAD"]).await?;
    reset(wt, &head).await?;
    Ok(found)
}

/// 失败是因为这台电脑上的服务没启动时停下告诉人：改文件没有用，退给架构师只会白跑。
fn ready(output: &str) -> Result<()> {
    let missing = baseline::not_running(output);
    if !missing.is_empty() {
        bail!("这台电脑的环境没准备好，缺{}。不是起草的问题：准备好后点“重新检查”，已写好的都还在", missing.join("、"));
    }
    Ok(())
}

/// 接入后比接入前多出来的失败。
fn worse(before: &[Outcome], after: &[Outcome]) -> Vec<String> {
    let mut found = Vec::new();
    for now in after {
        let Some(old) = before.iter().find(|o| o.kind == now.kind && o.command == now.command) else { continue };
        let known: BTreeSet<&String> = old.failing.iter().chain(&old.flaky).collect();
        let new: Vec<&str> = now.failing.iter().filter(|n| !known.contains(n)).map(String::as_str).collect();
        if !new.is_empty() {
            found.push(format!("接入后 {} 多了失败的测试（可能扫到了框架文件）：{}", now.command, some(new.into_iter())));
        } else if old.status == Status::Passed && !matches!(now.status, Status::Passed | Status::Flaky) {
            found.push(format!("接入前 {} 能通过，现在不行：\n{}", now.command, tail(&now.output)));
        }
    }
    found
}

/// 接入分支上的一个改动文件。
#[derive(Debug, Clone, Serialize)]
pub struct Change {
    /// A 新增 | M 修改 | D 删除
    pub status: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Changes {
    pub files: Vec<Change>,
    /// 框架副本里的文件数，不逐个列
    pub framework: usize,
    /// 不含框架副本
    pub diff: String,
}

const DIFF_LIMIT: usize = 300_000;

pub async fn changes(wt: &Path, base: &str) -> Result<Changes> {
    let mut out = Changes::default();
    for line in git(wt, &["diff", "--name-status", "--no-renames", base, "HEAD"]).await?.lines() {
        let Some((status, path)) = line.split_once('\t') else { continue };
        if path.starts_with("agent-playbook/") { out.framework += 1 } else { out.files.push(Change { status: status.into(), path: path.into() }) }
    }
    out.diff = git(wt, &["diff", base, "HEAD", "--", ".", ":(exclude)agent-playbook"]).await?.chars().take(DIFF_LIMIT).collect();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(status: Status, failing: &[&str]) -> Outcome {
        Outcome { kind: "test".into(), command: "t".into(), status, exit_code: None, duration_ms: 0, failing: failing.iter().map(|s| s.to_string()).collect(), flaky: Vec::new(), parsed: true, missing: Vec::new(), output: "输出".into() }
    }

    #[test]
    fn only_new_failures_count_against_the_import() {
        let before = [outcome(Status::Failed, &["旧"])];
        assert!(worse(&before, &[outcome(Status::Failed, &["旧"])]).is_empty());
        assert!(worse(&before, &[outcome(Status::Failed, &["旧", "新"])])[0].contains("新"));
        assert!(worse(&[outcome(Status::Passed, &[])], &[outcome(Status::Timeout, &[])])[0].contains("现在不行"));
    }

    #[test]
    fn unit_gate_must_match_the_baseline() {
        let gates = |status: &str, skips: &str| format!(r#"{{"gates": {{"unit": {{"status": "{status}", "command": "scripts/unit", "entry": "scripts/check"}}}}, "skips": {skips}}}"#);
        assert!(gate_problems(&gates("已接入", "[]"), Verdict::Ready).is_empty());
        assert!(gate_problems(&gates("待定", "[]"), Verdict::Ready)[0].contains("已接入"));
        assert!(gate_problems(&gates("已接入", "[]"), Verdict::Excludable)[0].contains("skips"));
        assert!(gate_problems(&gates("已接入", r#"[{"path": "a"}]"#), Verdict::Excludable).is_empty());
        assert!(gate_problems(&gates("已接入", "[]"), Verdict::NoTests)[0].contains("待定"));
        assert!(gate_problems(&gates("不适用", "[]"), Verdict::Unusable)[0].contains("待定"));
    }

    #[test]
    fn model_text_cannot_break_the_record() {
        assert_eq!(cell("a|b\n`docs/没有.md` [x](y.md)"), "a／b docs/没有.md [x] (y.md)");
    }
}
