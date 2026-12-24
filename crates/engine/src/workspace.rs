//! Git 工作区路径与检查点：每个线程（需求、对话、升级等）在数据目录下有独立的 worktree。
//!
//! worktree 放在数据目录下，而不是项目仓库内。放进仓库会让 Cargo 等工具向上找到
//! 用户自己的根配置而报错。创建、合并在 `studio` 的 `flow.rs`，这里只提供路径和检查点提交。

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio::process::Command;

const MAX_CHANGED_FILES: usize = 5000;

/// 认得的缓存和构建产物目录：里面新增的文件到这个数才报（几个 `__pycache__` 文件不值得停下来）。
const CACHE_FILES: usize = 200;
/// 依赖缓存、构建产物常用的目录名。只列不会拿来放源码的名字（`dist`、`build`、`vendor` 可能是人写的，不列）。
const CACHE_DIRS: &[&str] = &[
    ".pnpm-store", "node_modules", ".npm", ".yarn", ".bun", ".turbo", ".next", ".nuxt", ".parcel-cache", ".gradle", ".m2", ".ivy2", "target", "__pycache__", ".venv", "venv", ".tox",
    ".mypy_cache", ".pytest_cache", ".ruff_cache", ".uv-cache", "Pods", "DerivedData", ".dart_tool", ".pub-cache", ".cache",
];

/// 一个目录里成批多出来的文件，多半是缓存或构建产物，不该提交。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Bulk {
    /// 仓库内相对路径，不带结尾的“/”
    pub dir: String,
    pub count: usize,
    /// 目录名是认得的缓存或构建产物；认不出来的只是文件太多
    pub known: bool,
}

/// 同步地读 git（界面看进度用），返回 stdout，中文路径不转义。看进度随时会和流程的提交同时发生，
/// 所以不许 git 顺手更新索引：那会占住 index.lock，让正在进行的提交失败。看状态都走这里，不要另起 git。
pub fn read_git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .context("无法运行 git，请确认已安装 git")?;
    if !out.status.success() {
        bail!("git {} 失败: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 找出工作区里成批的新文件（没跟踪的，和已暂存但没提交过的）。只报最近一次提交里没有的目录，所以清掉它不会丢已提交的内容。
/// 认得的缓存目录报到那一层；认不出来的报文件仍然太多的最里面一层，免得把旁边写好的内容也算进去。
pub fn bulk(worktree: &Path) -> Result<Vec<Bulk>> {
    use std::collections::{BTreeMap, HashSet};
    let list = |args: &[&str]| -> Result<Vec<String>> { Ok(read_git(worktree, args)?.split('\0').filter(|p| !p.is_empty()).map(str::to_string).collect()) };
    let mut files = list(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    // 提交失败时文件已经暂存了。合并停在一半时，暂存的新文件是对方分支带来的，不算
    if list(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_err() {
        files.extend(list(&["diff", "--cached", "--name-only", "--no-renames", "--diff-filter=A", "-z", "HEAD"])?);
    }
    if files.len() < CACHE_FILES {
        return Ok(Vec::new());
    }
    let committed: HashSet<String> = list(&["ls-tree", "-r", "-d", "--name-only", "-z", "HEAD"])?.into_iter().collect();
    let (mut known, mut other): (BTreeMap<String, usize>, BTreeMap<String, usize>) = Default::default();
    for file in &files {
        let parents: Vec<&str> = file.match_indices('/').map(|(at, _)| &file[..at]).filter(|dir| !committed.contains(*dir)).collect();
        match parents.iter().find(|dir| CACHE_DIRS.contains(&dir.rsplit('/').next().unwrap_or(dir))) {
            Some(dir) => *known.entry(dir.to_string()).or_default() += 1,
            None => parents.iter().for_each(|dir| *other.entry(dir.to_string()).or_default() += 1),
        }
    }
    known.retain(|_, count| *count >= CACHE_FILES);
    other.retain(|_, count| *count > MAX_CHANGED_FILES);
    let inner = |dir: &str| other.keys().any(|d| d.starts_with(&format!("{dir}/")));
    let mut found: Vec<Bulk> = other.iter().filter(|(dir, _)| !inner(dir)).map(|(dir, count)| Bulk { dir: dir.clone(), count: *count, known: false }).collect();
    found.extend(known.into_iter().map(|(dir, count)| Bulk { dir, count, known: true }));
    found.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.dir.cmp(&b.dir)));
    Ok(found)
}

/// 给人看的说明：多了多少文件、来自哪、像什么。
pub fn describe_bulk(found: &[Bulk]) -> String {
    let each: Vec<String> = found
        .iter()
        .map(|b| format!("`{}` 多出 {} 个文件，{}", b.dir, b.count, if b.known { "像是依赖缓存或构建产物" } else { "认不出是什么，数量不像手写的" }))
        .collect();
    format!("{}。这些不该提交：清掉它们，写好的内容不受影响；还会再生成的话，把目录加进项目的 .gitignore", each.join("；"))
}

/// 删掉这些目录并取消暂存。只删 [`bulk`] 此刻仍报出来的，别的一律拒绝。只能用在 Crewforge 自己的工作区。
pub async fn clear_bulk(worktree: &Path, dirs: &[String]) -> Result<Vec<Bulk>> {
    let found: Vec<Bulk> = bulk(worktree)?.into_iter().filter(|b| dirs.contains(&b.dir)).collect();
    if dirs.is_empty() || found.len() != dirs.len() {
        bail!("工作区里的文件已经变了，请重新查看再清");
    }
    for item in &found {
        git(worktree, &["--literal-pathspecs", "rm", "-r", "-q", "-f", "--cached", "--ignore-unmatch", "--", &item.dir]).await?;
        let path = worktree.join(&item.dir);
        // 只暂存过、文件已经不在的，取消暂存就够了
        if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            tokio::task::spawn_blocking(move || std::fs::remove_dir_all(path)).await?.with_context(|| format!("没能删掉 {}", item.dir))?;
        }
    }
    Ok(found)
}

#[derive(Debug, Clone, Serialize)]
pub struct Checkpoint {
    pub commit: String,
    pub files: usize,
    pub insertions: u32,
    pub deletions: u32,
}

struct Output {
    ok: bool,
    stdout: String,
    stderr: String,
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<Output> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .output()
        .await
        .context("无法运行 git，请确认已安装 git")?;
    Ok(Output {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
    })
}

/// 运行 git，失败则返回带 stderr 的错误；成功返回去掉尾部换行的 stdout。
async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let o = run_git(dir, args).await?;
    if !o.ok {
        bail!("git {} 失败: {}", args.join(" "), o.stderr);
    }
    Ok(o.stdout.trim_end().to_string())
}

/// Crewforge 写的提交说明：结尾带署名行。有的项目用自己的提交检查要求这一行，
/// 我们不绕过项目的检查，所以每个提交都带上。角色和系统的提交、合并都要经过这里。
pub fn signed(message: &str) -> String {
    format!("{}\n\nCo-Authored-By: Crewforge <crewforge@crewforge.local>", message.trim_end())
}

/// 用系统（不是某个角色）的身份提交或合并。`-m` 的说明自动带上署名行，调用方不用各自记得。
pub async fn git_as_system(dir: &Path, args: &[&str]) -> Result<String> {
    let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    match args.iter().position(|a| a == "-m") {
        Some(at) if at + 1 < args.len() => args[at + 1] = signed(&args[at + 1]),
        _ => bail!("系统提交要用 -m 写说明"),
    }
    let mut all = vec!["-c", "user.name=Crewforge", "-c", "user.email=crewforge@crewforge.local"];
    all.extend(args.iter().map(String::as_str));
    git(dir, &all).await
}

/// 供提交使用的身份，不依赖用户本机的 git 配置。
fn identity(name: &str) -> [String; 4] {
    ["-c".into(), format!("user.name={name}"), "-c".into(), format!("user.email={name}@crewforge.local")]
}

async fn git_as(dir: &Path, who: &str, args: &[&str]) -> Result<String> {
    let id = identity(who);
    let mut all: Vec<&str> = id.iter().map(String::as_str).collect();
    all.extend_from_slice(args);
    git(dir, &all).await
}

/// 供其他模块使用：运行 git，成功返回 stdout。
pub async fn git_output(dir: &Path, args: &[&str]) -> Result<String> {
    let o = run_git(dir, args).await?;
    if !o.ok {
        bail!("git {} 失败: {}", args.join(" "), o.stderr);
    }
    Ok(o.stdout)
}

fn fnv(s: &str) -> u32 {
    s.bytes().fold(0x811c9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x01000193))
}

pub struct WorkspaceManager {
    root: PathBuf,
}

impl WorkspaceManager {
    /// `data_dir` 下的 `worktrees/` 用于存放所有 worktree。
    pub fn new(data_dir: &Path) -> Self {
        Self { root: data_dir.join("worktrees") }
    }

    pub fn worktree_path(&self, repo_root: &Path, employee_slug: &str) -> PathBuf {
        let name = repo_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into());
        let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        self.root
            .join(format!("{safe}-{:08x}", fnv(&repo_root.to_string_lossy())))
            .join(employee_slug)
    }

    /// 把 worktree 中的改动提交为检查点；没有改动则返回 None。
    pub async fn checkpoint(&self, worktree: &Path, employee: &str, message: &str) -> Result<Option<Checkpoint>> {
        let status = git(worktree, &["status", "--porcelain"]).await?;
        if status.is_empty() {
            return Ok(None);
        }
        let n = status.lines().count();
        if n > MAX_CHANGED_FILES {
            bail!("改动文件多达 {n} 个，疑似包含构建产物。请检查项目的 .gitignore 后再提交");
        }
        git(worktree, &["add", "-A"]).await?;
        git_as(worktree, employee, &["commit", "-q", "-m", &signed(message)]).await?;
        let commit = git(worktree, &["rev-parse", "HEAD"]).await?;
        let stat = git(worktree, &["show", "--numstat", "--format=", "HEAD"]).await?;
        let (mut files, mut ins, mut del) = (0, 0, 0);
        for l in stat.lines() {
            let mut it = l.split('\t');
            files += 1;
            ins += it.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
            del += it.next().and_then(|x| x.parse::<u32>().ok()).unwrap_or(0);
        }
        Ok(Some(Checkpoint { commit, files, insertions: ins, deletions: del }))
    }
}
