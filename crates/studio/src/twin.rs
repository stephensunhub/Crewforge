//! 决定“测什么、怎么测”的清单由两个角色各写一份：架构师和测试互不知道对方写了什么，系统逐项比对，
//! 不一致的由架构师回到原文核对，剩下的给人看。单元测试清单和集成测试清单共用。
//! 见 docs/design-test-runner.md 第 3.1 节、docs/design-integration-test.md 第 5 节。

use crate::flow::{self, Observer};
use crate::role::Role;
use crate::session::{self, Approver, Mode, REVIEW, Request, git, prepare_worktree};
use anyhow::{Result, bail};
use crewforge_store::app::{AppData, Project};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::Path;

const ATTEMPTS: usize = 3;

/// 两份独立整理的清单比对的结果。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Compared {
    /// 架构师核对之后仍不一致的
    pub left: Vec<String>,
    /// 架构师逐条核对的说明；一开始就一致是空
    pub explained: String,
    /// 测试没能独立写出来的原因
    pub missing: String,
}

/// 一种清单：叫什么、从哪整理、怎么查。
pub(crate) struct Kind<T> {
    pub what: &'static str,
    /// 整理自什么（“脚本”“文档”），核对时让他回到这里看
    pub source: &'static str,
    pub purpose: &'static str,
    /// 各字段怎么写
    pub fields: String,
    /// 不运行就看得出来的问题
    pub problems: fn(&T, &Path) -> Vec<String>,
    /// 两份有哪些不同；最后一个参数是两份的叫法
    pub differences: fn(&T, &T, (&str, &str)) -> Vec<String>,
}

pub(crate) struct Draft<T> {
    pub found: T,
    pub compared: Compared,
}

/// `first`、`second`：给架构师和测试的要求。都只看不改。架构师交不出来是内层的 Err；你点了停止是外层的 Err。
pub(crate) async fn draft<T: Serialize + DeserializeOwned, A: Approver>(app: &mut AppData, project: &Project, kind: &Kind<T>, first: &str, second: &str, approver: &A, observer: &dyn Observer) -> Result<std::result::Result<Draft<T>, String>> {
    let (worktree, _) = prepare_worktree(app.root(), &project.path, REVIEW).await?;
    let base = git(&project.path, &["rev-parse", "HEAD"]).await?;
    crate::gates::reset(&worktree, &base).await?;
    let mut desk = Desk { app, project, worktree: &worktree, base: &base, approver, observer, kind };
    let (mut found, _) = match desk.ask(Role::Architect, first).await? {
        Ok(made) => made,
        Err(why) => return Ok(Err(why)),
    };
    // 不告诉测试已经有一份：看了答案再找错，容易跟着认同
    let mut compared = Compared::default();
    match desk.ask(Role::Tester, second).await? {
        Err(why) => compared.missing = why,
        Ok((other, _)) => {
            const NAMES: (&str, &str) = ("架构师", "测试");
            compared.left = (kind.differences)(&found, &other, NAMES);
            if !compared.left.is_empty() {
                let Kind { what, source, fields, .. } = kind;
                let instruction = format!(
                    "你整理过一份{what}，另有一份是别人没看过你的、独立整理的。系统逐项比对，有这些不同：\n- {}\n\n\
                     （“架构师”是你的，“测试”是另一份。）你的清单：\n```json\n{}\n```\n另一份：\n```json\n{}\n```\n\n\
                     不要默认自己是对的，也不要为了一致就照抄：逐条回到{source}原文核对，写明{source}里哪一处说明了谁对。然后回复改好的完整清单（```json 代码块），\
                     代码块前面逐条写一行结论：采用哪边、依据是什么。只看不改任何文件，不要运行测试。\n\n{fields}",
                    compared.left.join("\n- "),
                    serde_json::to_string_pretty(&found)?,
                    serde_json::to_string_pretty(&other)?,
                );
                match desk.ask(Role::Architect, &instruction).await? {
                    Ok((settled, reply)) => {
                        found = settled;
                        compared.explained = reply;
                        compared.left = (kind.differences)(&found, &other, NAMES);
                    }
                    Err(why) => compared.explained = format!("架构师没能核对这些不同：{why}"),
                }
            }
        }
    }
    Ok(Ok(Draft { found, compared }))
}

/// 起草时反复用到的东西。
struct Desk<'a, T, A: Approver> {
    app: &'a mut AppData,
    project: &'a Project,
    worktree: &'a Path,
    base: &'a str,
    approver: &'a A,
    observer: &'a dyn Observer,
    kind: &'a Kind<T>,
}

impl<T: DeserializeOwned, A: Approver> Desk<'_, T, A> {
    /// 让一个角色交一份清单，格式不对退回去改。返回（清单，代码块以外的说明）；交不出来是原因。
    async fn ask(&mut self, role: Role, instruction: &str) -> Result<std::result::Result<(T, String), String>> {
        let mut instruction = instruction.to_string();
        let mut problems = Vec::new();
        for _ in 0..ATTEMPTS {
            let request = Request { project: self.project, target: REVIEW, role, instruction: &instruction, mode: Mode::ReadOnly, purpose: self.kind.purpose };
            self.observer.changed();
            let observer = self.observer;
            let outcome = session::run(self.app, &request, self.approver, &|event| observer.event(role, event)).await;
            crate::gates::reset(self.worktree, self.base).await?;
            let text = match outcome {
                // 你点了停止：整件事都停下
                Err(e) if e.to_string() == session::STOPPED => return Err(e),
                Err(e) => return Ok(Err(format!("{e:#}"))),
                Ok(out) if out.result.is_error => return Ok(Err(format!("{}的会话以错误结束：{}", role.name(), out.result.error_reason()))),
                Ok(out) => out.result.text,
            };
            problems = match block(&text).map(serde_json::from_str::<T>) {
                None => vec!["回复里没有 ```json 代码块".into()],
                Some(Err(e)) => vec![format!("JSON 读不出来：{e}")],
                Some(Ok(found)) => {
                    let wrong = (self.kind.problems)(&found, self.worktree);
                    if wrong.is_empty() {
                        let said = text[..text.rfind("```json").unwrap_or(0)].trim().to_string();
                        return Ok(Ok((found, said)));
                    }
                    wrong
                }
            };
            // 每次都是新会话，看不到上一次写的，所以把要求和上次的内容都带上
            instruction = format!("{instruction}\n\n你上次的回复有问题：\n- {}\n上次写的：\n{text}\n\n请改好后重新回复完整的 ```json 代码块。", problems.join("\n- "));
        }
        Ok(Err(format!("{}写了 {ATTEMPTS} 次清单仍不合格：\n- {}", role.name(), problems.join("\n- "))))
    }
}

/// 最后一个 ```json 代码块。
fn block(text: &str) -> Option<&str> {
    let start = text.rfind("```json")? + "```json".len();
    text[start..].split("```").next().map(str::trim)
}

/// 把确认过的清单写进项目并提交；提交不进去就还原，不留半成品在主目录里。
pub(crate) async fn install<T: Serialize>(project: &Project, file: &str, found: &T, message: &str) -> Result<()> {
    if !git(&project.path, &["status", "--porcelain", "--", file]).await?.is_empty() {
        bail!("项目里的 {file} 有没提交的改动，先处理它");
    }
    let path = project.path.join(file);
    let before = std::fs::read_to_string(&path).ok();
    std::fs::write(&path, serde_json::to_string_pretty(found)? + "\n")?;
    if let Err(e) = flow::commit_file(&project.path, &path, message).await {
        // 写之前确认过这个文件没有别人的改动
        git(&project.path, &["reset", "-q", "--", file]).await?;
        match before {
            Some(text) => std::fs::write(&path, text)?,
            None => std::fs::remove_file(&path)?,
        }
        return Err(e.context("清单验证通过了，但提交不进去，已还原"));
    }
    Ok(())
}
