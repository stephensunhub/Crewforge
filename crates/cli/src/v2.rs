//! `crewforge v2 …` 的各个子命令。数据目录和应用相同。

use anyhow::{Context, Result, bail};
use crewforge_engine::provider::claude::{AgentEvent, ApprovalRequest, Decision};
use crewforge_store::app::{AppData, Project};
use crewforge_store::repo::{NewRequirement, Repo};
use crewforge_studio::role::Role;
use crewforge_studio::session::{self, Approver, Mode, Request};
use std::io::Write;
use std::path::Path;
use tokio::io::{AsyncBufReadExt, BufReader};

const USAGE: &str = "用法：
  crewforge v2 company add <名称> [说明]
  crewforge v2 company list
  crewforge v2 company standards <公司> <规范文件>
  crewforge v2 project add <公司> <名称> <新目录> [目标]
  crewforge v2 project list
  crewforge v2 req add <项目> <名称> <S|M|L|高风险> <目标>
  crewforge v2 run <项目> <需求或任务编号> <架构师|测试|开发> <指示>";

struct Terminal;

impl Approver for Terminal {
    async fn ask(&self, role: Role, request: &ApprovalRequest, reason: &str) -> Decision {
        let input: String = request.input.to_string().chars().take(300).collect();
        eprintln!("\n需要审批 [{}] {} — {reason}\n  参数：{input}", role.name(), request.tool_name);
        eprint!("  允许？[y/N] ");
        let mut line = String::new();
        // 读不到输入（非交互运行）就按拒绝处理
        let read = BufReader::new(tokio::io::stdin()).read_line(&mut line).await;
        if read.is_ok() && matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
            Decision::Allow
        } else {
            Decision::Deny("人类拒绝了该操作".into())
        }
    }
}

pub async fn main(args: &[String]) -> Result<()> {
    let mut app = AppData::open(AppData::default_root()?)?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["company", "add", name, rest @ ..] => {
            let company = app.create_company(name, &rest.join(" "))?;
            println!("已建公司：{}", company.name);
        }
        ["company", "list"] => {
            for company in app.companies()? {
                println!("{}\t{}", company.name, company.id);
            }
        }
        ["company", "standards", company, file] => {
            let id = company_id(&app, company)?;
            let text = std::fs::read_to_string(file).with_context(|| format!("无法读取 {file}"))?;
            app.set_standards(&id, &text)?;
            println!("已保存工程规范（只影响之后新建的项目）");
        }
        ["project", "add", company, name, path, rest @ ..] => {
            let id = company_id(&app, company)?;
            let path = std::path::absolute(Path::new(path))?;
            let project = app.create_project(&id, name, &rest.join(" "), &path)?;
            println!("已建项目：{}（{}）", project.name, project.path.display());
        }
        ["project", "list"] => {
            for project in app.projects()? {
                println!("{}\t{}", project.name, project.path.display());
            }
        }
        ["req", "add", project, name, level, goal] => {
            let project = find_project(&app, project)?;
            let requirement = Repo::open(&project.path)?.create_requirement(&NewRequirement {
                name: name.to_string(),
                level: level.to_string(),
                goal: goal.to_string(),
                ..Default::default()
            })?;
            // 会话在需求分支上工作，需求文件要先提交
            let file = requirement.path.to_string_lossy().into_owned();
            let title = format!("需求 {}：{name}", requirement.id);
            git(&project.path, &["add", "--", &file])?;
            git(&project.path, &["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local", "commit", "-q", "-m", &crewforge_engine::workspace::signed(&title), "--", &file])?;
            println!("已建需求 {}：{file}", requirement.id);
        }
        ["run", project, target, role, instruction] => {
            let project = find_project(&app, project)?;
            let role = Role::parse(role)?;
            let request = Request { project: &project, target, role, instruction, mode: Mode::Normal, purpose: "manual" };
            let out = session::run(&mut app, &request, &Terminal, &print_event).await?;
            let _ = std::io::stdout().flush();
            println!("\n分支 {}，工作区 {}", out.branch, out.worktree.display());
            println!("改动 {} 个文件：{}", out.changed.len(), out.changed.join("、"));
            if !out.review.is_empty() {
                println!("需要你看：{}", out.review.join("、"));
            }
            println!(
                "用量：输入 {:?}，缓存读 {:?}，输出 {:?}，费用估算 {:?}",
                out.result.input_tokens, out.result.cache_read_tokens, out.result.output_tokens, out.result.cost_usd
            );
            match &out.commit {
                Some(commit) => println!("已提交 {commit}（没有合并）"),
                None if !out.forbidden.is_empty() => {
                    bail!("这些文件不该由{}修改，本次没有提交：{}", role.name(), out.forbidden.join("、"))
                }
                None if out.result.is_error => bail!("会话以错误结束：{}，没有提交", out.result.error_reason()),
                None => println!("没有改动，没有提交"),
            }
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

fn print_event(event: &AgentEvent) {
    match event {
        AgentEvent::Text(text) => println!("{text}"),
        AgentEvent::ToolUse { name, input, .. } => {
            let target = ["file_path", "command", "pattern"].iter().find_map(|k| input[*k].as_str()).unwrap_or("");
            println!("  · {name} {}", target.chars().take(120).collect::<String>());
        }
        _ => {}
    }
}

fn company_id(app: &AppData, name: &str) -> Result<String> {
    app.companies()?
        .into_iter()
        .find(|c| c.name == name || c.id == name)
        .map(|c| c.id)
        .with_context(|| format!("公司不存在：{name}"))
}

fn find_project(app: &AppData, name: &str) -> Result<Project> {
    let mut found: Vec<Project> = app.projects()?.into_iter().filter(|p| p.name == name || p.id == name).collect();
    match found.len() {
        0 => bail!("项目不存在：{name}"),
        1 if found[0].importing => bail!("{}", crewforge_studio::session::IMPORTING),
        1 => Ok(found.remove(0)),
        _ => bail!("有多个同名项目，请用项目 id（见 {}）", app.root().join("projects.toml").display()),
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let out = std::process::Command::new("git").current_dir(dir).args(args).output()?;
    if !out.status.success() {
        bail!("git 失败：{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    }
    Ok(())
}
