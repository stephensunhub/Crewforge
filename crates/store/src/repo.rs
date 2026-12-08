//! 读写项目仓库里的需求、任务、用例、bug。格式见各结构体的说明。
//! 状态改写只动对应的那一处，人手写的其他内容原样保留。提交到 git 由调用方决定。

use crate::{files, markdown};
use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};

/// `docs/需求/001-名称.md`：标题下是级别、状态、改动设计、改动用例；分节是目标、不做、停止条件。
#[derive(Debug, Clone, PartialEq)]
pub struct Requirement {
    pub id: String,
    pub name: String,
    pub level: String,
    pub status: String,
    pub designs: Vec<String>,
    pub cases: Vec<String>,
    pub goal: String,
    pub non_goals: String,
    pub stop: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct NewRequirement {
    pub name: String,
    pub level: String,
    pub goal: String,
    pub non_goals: String,
    pub stop: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// `[ ]`
    Pending,
    /// `[~]`
    InProgress,
    /// `[x]`
    Done,
    /// `[!]`
    Blocked,
    /// `[-]`
    Cancelled,
}

impl TaskState {
    fn from_mark(mark: char) -> Option<Self> {
        match mark {
            ' ' => Some(Self::Pending),
            '~' => Some(Self::InProgress),
            'x' | 'X' => Some(Self::Done),
            '!' => Some(Self::Blocked),
            '-' => Some(Self::Cancelled),
            _ => None,
        }
    }

    fn mark(self) -> char {
        match self {
            Self::Pending => ' ',
            Self::InProgress => '~',
            Self::Done => 'x',
            Self::Blocked => '!',
            Self::Cancelled => '-',
        }
    }
}

/// `docs/任务/001-名称.md` 里的一行：
/// `- [ ] 001-2 标题（C-功能-001、C-功能-002）依赖：001-1 阻塞：原因`
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub state: TaskState,
    pub cases: Vec<String>,
    pub depends: Vec<String>,
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct NewTask {
    pub title: String,
    pub cases: Vec<String>,
    /// 依赖的任务序号（本需求内，从 1 开始）
    pub depends: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseKind {
    Integration,
    Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verify {
    Auto,
    Manual,
}

/// `docs/用例/<业务功能>.md` 里的一节：
/// `## C-功能-001 标题`，下一行 `类型：集成　验证：自动　需求：001、003`，然后是规则正文。
#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    pub id: String,
    pub title: String,
    pub kind: CaseKind,
    pub verify: Verify,
    pub requirements: Vec<String>,
    pub body: String,
}

/// `docs/bug/B001-名称.md`：标题下是用例、状态，之后是现象等正文。
#[derive(Debug, Clone, PartialEq)]
pub struct Bug {
    pub id: String,
    pub name: String,
    pub case: String,
    pub status: String,
    pub path: PathBuf,
}

pub struct Repo {
    root: PathBuf,
}

impl Repo {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        if !root.is_dir() {
            bail!("项目目录不存在：{}", root.display());
        }
        Ok(Self { root })
    }

    // ---- 需求 ----

    pub fn requirements(&self) -> Result<Vec<Requirement>> {
        self.numbered("docs/需求", "")?
            .into_iter()
            .map(|(id, name, path)| {
                let text = files::read(&path)?;
                Ok(Requirement {
                    id,
                    name,
                    level: markdown::header(&text, "级别").into(),
                    status: markdown::header(&text, "状态").into(),
                    designs: markdown::list(markdown::header(&text, "改动设计")),
                    cases: markdown::list(markdown::header(&text, "改动用例")),
                    goal: markdown::section(&text, "目标"),
                    non_goals: markdown::section(&text, "不做"),
                    stop: markdown::section(&text, "停止条件"),
                    path,
                })
            })
            .collect()
    }

    pub fn requirement(&self, id: &str) -> Result<Requirement> {
        self.requirements()?.into_iter().find(|r| r.id == id).with_context(|| format!("需求不存在：{id}"))
    }

    pub fn create_requirement(&self, new: &NewRequirement) -> Result<Requirement> {
        let name = file_name(&new.name)?;
        let id = format!("{:03}", self.next_number("docs/需求", "")?);
        let text = format!(
            "# {id} {}\n级别：{}\n状态：设计\n改动设计：\n改动用例：\n\n## 目标\n\n{}\n\n## 不做\n\n{}\n\n## 停止条件\n\n{}\n",
            new.name.trim(),
            new.level,
            new.goal.trim(),
            new.non_goals.trim(),
            new.stop.trim(),
        );
        files::write_atomic(&self.root.join(format!("docs/需求/{id}-{name}.md")), &text)?;
        self.requirement(&id)
    }

    pub fn set_requirement_status(&self, id: &str, status: &str) -> Result<()> {
        self.set_header(&self.requirement(id)?.path, "状态", status)
    }

    pub fn set_requirement_changes(&self, id: &str, designs: &[String], cases: &[String]) -> Result<()> {
        let path = self.requirement(id)?.path;
        self.set_header(&path, "改动设计", &designs.join("、"))?;
        self.set_header(&path, "改动用例", &cases.join("、"))
    }

    // ---- 任务 ----

    /// 这个需求的任务清单；还没拆任务时为空。
    pub fn tasks(&self, requirement: &str) -> Result<Vec<Task>> {
        let Some(path) = self.task_file(requirement)? else { return Ok(Vec::new()) };
        Ok(parse_tasks(&files::read(&path)?, requirement, &path)?.into_iter().map(|(_, t)| t).collect())
    }

    /// 建任务文件（与需求同名）。已经有了就拒绝，避免覆盖进度。
    pub fn create_tasks(&self, requirement: &str, tasks: &[NewTask]) -> Result<Vec<Task>> {
        let req = self.requirement(requirement)?;
        if self.task_file(requirement)?.is_some() {
            bail!("需求 {requirement} 已经有任务文件");
        }
        let mut text = format!("# {requirement} {} 任务\n\n", req.name);
        for (i, task) in tasks.iter().enumerate() {
            let number = i + 1;
            let title = single_line(&task.title)?;
            text.push_str(&format!("- [ ] {requirement}-{number} {title}"));
            if !task.cases.is_empty() {
                text.push_str(&format!("（{}）", task.cases.join("、")));
            }
            if !task.depends.is_empty() {
                if task.depends.iter().any(|d| *d == 0 || *d > tasks.len() || *d == number) {
                    bail!("任务 {requirement}-{number} 的依赖序号无效");
                }
                let ids: Vec<String> = task.depends.iter().map(|d| format!("{requirement}-{d}")).collect();
                text.push_str(&format!(" 依赖：{}", ids.join("、")));
            }
            text.push('\n');
        }
        text.push_str("\n## 进度\n");
        let file = req.path.file_name().context("需求文件名无效")?;
        files::write_atomic(&self.root.join("docs/任务").join(file), &text)?;
        self.tasks(requirement)
    }

    /// 改状态。阻塞要有原因（原来写过可以不传）；改成其他状态时去掉阻塞原因。
    pub fn set_task_state(&self, task_id: &str, state: TaskState, reason: Option<&str>) -> Result<()> {
        let (requirement, _) = task_id.split_once('-').with_context(|| format!("任务编号无效：{task_id}"))?;
        let path = self.task_file(requirement)?.with_context(|| format!("需求 {requirement} 没有任务文件"))?;
        let text = files::read(&path)?;
        let (index, task) = parse_tasks(&text, requirement, &path)?
            .into_iter()
            .find(|(_, t)| t.id == task_id)
            .with_context(|| format!("任务不存在：{task_id}"))?;
        let line = text.split_inclusive('\n').nth(index).context("任务行不存在")?.trim_end_matches(['\n', '\r']);
        // parse_tasks 已确认这一行是“- [m] ”开头
        let open = line.find('[').context("任务行缺少状态框")?;
        let after = open + 1 + line[open + 1..].chars().next().context("任务行缺少状态框")?.len_utf8();
        let mut new = format!("{}{}{}", &line[..=open], state.mark(), &line[after..]);

        if let Some(start) = find_field(&new, "阻塞") {
            let end = find_field(&new, "依赖").filter(|d| *d > start);
            let rest = end.map(|e| format!(" {}", &new[e..])).unwrap_or_default();
            new = format!("{}{rest}", new[..start].trim_end());
        }
        if state == TaskState::Blocked {
            let reason = match reason {
                Some(r) => single_line(r)?.to_string(),
                None => task.blocked.with_context(|| format!("任务 {task_id} 标为阻塞要写原因"))?,
            };
            new = format!("{} 阻塞：{reason}", new.trim_end());
        }
        files::write_atomic(&path, &markdown::replace_line(&text, index, &new))
    }

    fn task_file(&self, requirement: &str) -> Result<Option<PathBuf>> {
        Ok(self.numbered("docs/任务", "")?.into_iter().find(|(id, _, _)| id == requirement).map(|(_, _, p)| p))
    }

    // ---- 用例 ----

    /// 全部用例，按文件名和文件内顺序。编号重复时报错。
    pub fn cases(&self) -> Result<Vec<Case>> {
        let mut all: Vec<Case> = Vec::new();
        for path in markdown_files(&self.root.join("docs/用例"))? {
            for (_, case) in parse_cases(&files::read(&path)?, &path)? {
                if all.iter().any(|c| c.id == case.id) {
                    bail!("用例编号重复：{}（{}）", case.id, path.display());
                }
                all.push(case);
            }
        }
        Ok(all)
    }

    pub fn next_case_id(&self, feature: &str) -> Result<String> {
        let prefix = format!("C-{}-", file_name(feature)?);
        let max = self
            .cases()?
            .iter()
            .filter_map(|c| c.id.strip_prefix(&prefix)?.parse::<u32>().ok())
            .max()
            .unwrap_or(0);
        Ok(format!("{prefix}{:03}", max + 1))
    }

    /// 新增用例；编号已存在时改原用例（它在哪个文件就改哪个文件）。
    pub fn save_case(&self, feature: &str, case: &Case) -> Result<()> {
        if !markdown::is_case_id(&case.id) {
            bail!("用例编号无效：{}（格式 C-功能-001）", case.id);
        }
        let title = single_line(&case.title)?;
        if markdown::lines(&case.body).iter().any(|(_, l)| l.starts_with("# ") || l.starts_with("## ")) {
            bail!("用例正文里不能有一级或二级标题");
        }
        let kind = match case.kind {
            CaseKind::Integration => "集成",
            CaseKind::Unit => "单元",
        };
        let verify = match case.verify {
            Verify::Auto => "自动",
            Verify::Manual => "人工",
        };
        let mut block = format!("## {} {title}\n类型：{kind}　验证：{verify}", case.id);
        if !case.requirements.is_empty() {
            block.push_str(&format!("　需求：{}", case.requirements.join("、")));
        }
        block.push_str(&format!("\n\n{}\n", case.body.trim()));

        for path in markdown_files(&self.root.join("docs/用例"))? {
            let text = files::read(&path)?;
            let found = parse_cases(&text, &path)?.into_iter().find(|(_, c)| c.id == case.id);
            if let Some((range, _)) = found {
                let lines: Vec<&str> = text.split_inclusive('\n').collect();
                let tail = lines[range.end..].concat();
                let gap = if tail.is_empty() { "" } else { "\n" };
                return files::write_atomic(&path, &format!("{}{block}{gap}{tail}", lines[..range.start].concat()));
            }
        }
        let name = file_name(feature)?;
        let path = self.root.join(format!("docs/用例/{name}.md"));
        let text = files::read_optional(&path)?.unwrap_or_else(|| format!("# {}\n", feature.trim()));
        files::write_atomic(&path, &format!("{}\n\n{block}", text.trim_end()))
    }

    // ---- bug ----

    pub fn bugs(&self) -> Result<Vec<Bug>> {
        self.numbered("docs/bug", "B")?
            .into_iter()
            .map(|(number, name, path)| {
                let text = files::read(&path)?;
                Ok(Bug {
                    id: format!("B{number}"),
                    name,
                    case: markdown::header(&text, "用例").into(),
                    status: markdown::header(&text, "状态").into(),
                    path,
                })
            })
            .collect()
    }

    pub fn bug(&self, id: &str) -> Result<Bug> {
        self.bugs()?.into_iter().find(|b| b.id == id).with_context(|| format!("bug 不存在：{id}"))
    }

    /// bug 必须挂在已有的用例下；没有对应用例时先补用例。
    pub fn create_bug(&self, name: &str, case: &str, body: &str) -> Result<Bug> {
        if !self.cases()?.iter().any(|c| c.id == case) {
            bail!("用例不存在：{case}。先补用例，再开 bug。");
        }
        let file = file_name(name)?;
        let id = format!("B{:03}", self.next_number("docs/bug", "B")?);
        let text = format!("# {id} {}\n用例：{case}\n状态：未修复\n\n## 现象\n\n{}\n", name.trim(), body.trim());
        files::write_atomic(&self.root.join(format!("docs/bug/{id}-{file}.md")), &text)?;
        self.bug(&id)
    }

    pub fn set_bug_status(&self, id: &str, status: &str) -> Result<()> {
        self.set_header(&self.bug(id)?.path, "状态", status)
    }

    // ---- 公共 ----

    fn set_header(&self, path: &Path, key: &str, value: &str) -> Result<()> {
        if value.contains('\n') {
            bail!("{key}不能换行");
        }
        files::write_atomic(path, &markdown::set_header(&files::read(path)?, key, value))
    }

    /// 目录里形如 `<前缀><编号>-<名称>.md` 的文件，按编号排序。同一编号出现两次时报错。
    fn numbered(&self, dir: &str, prefix: &str) -> Result<Vec<(String, String, PathBuf)>> {
        let mut found = Vec::new();
        for path in markdown_files(&self.root.join(dir))? {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            let Some((number, name)) = stem.strip_prefix(prefix).and_then(|s| s.split_once('-')) else { continue };
            if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            found.push((number.to_string(), name.to_string(), path.clone()));
        }
        found.sort_by_key(|(n, _, _)| n.parse::<u64>().unwrap_or(u64::MAX));
        if let Some(pair) = found.windows(2).find(|w| w[0].0 == w[1].0) {
            bail!("编号重复：{} 和 {}", pair[0].2.display(), pair[1].2.display());
        }
        Ok(found)
    }

    fn next_number(&self, dir: &str, prefix: &str) -> Result<u64> {
        let last = self.numbered(dir, prefix)?.last().and_then(|(n, _, _)| n.parse::<u64>().ok());
        Ok(last.unwrap_or(0) + 1)
    }
}

fn markdown_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("无法读取 {}", dir.display())),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "md") && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// 名称进文件名：空白换成连字符，拒绝会破坏路径或链接的字符。
fn file_name(name: &str) -> Result<String> {
    let joined = name.split_whitespace().collect::<Vec<_>>().join("-");
    if joined.is_empty() || joined.starts_with('.') || joined.contains(['/', '\\', '`', ':', '(', ')', '[', ']', '#']) {
        bail!("名称不能为空、以点开头，或包含 / \\ ` : ( ) [ ] #：{name}");
    }
    Ok(joined)
}

fn single_line(text: &str) -> Result<&str> {
    let text = text.trim();
    if text.is_empty() || text.contains('\n') {
        bail!("内容不能为空，也不能换行：{text}");
    }
    Ok(text)
}

/// “依赖：”或“阻塞：”在行里的起始位置。
fn find_field(line: &str, key: &str) -> Option<usize> {
    [format!("{key}："), format!("{key}:")].iter().filter_map(|k| line.find(k.as_str())).min()
}

/// 只认编号属于本需求的清单行；其他清单（比如进度里的勾选项）忽略。
fn parse_tasks(text: &str, requirement: &str, path: &Path) -> Result<Vec<(usize, Task)>> {
    let mut tasks: Vec<(usize, Task)> = Vec::new();
    let prefix = format!("{requirement}-");
    for (index, line) in markdown::lines(text) {
        let Some(rest) = line.trim_start().strip_prefix("- [") else { continue };
        let mut chars = rest.chars();
        let (Some(mark), Some(']')) = (chars.next(), chars.next()) else { continue };
        let body = chars.as_str().trim();
        let id_end = body.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(body.len());
        let id = &body[..id_end];
        if !id.strip_prefix(&prefix).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) {
            continue;
        }
        let at = || format!("{}:{}", path.display(), index + 1);
        let state = TaskState::from_mark(mark)
            .ok_or_else(|| anyhow!("{} 认不出的状态框 [{mark}]，应为 空格、~、x、!、- 之一", at()))?;
        if tasks.iter().any(|(_, t)| t.id == id) {
            bail!("{} 任务编号重复：{id}", at());
        }
        let body = body[id_end..].trim();
        let depends_at = find_field(body, "依赖");
        let blocked_at = find_field(body, "阻塞");
        let field = |start: Option<usize>, other: Option<usize>| {
            start.map(|s| {
                let end = other.filter(|o| *o > s).unwrap_or(body.len());
                body[s..end].split_once(['：', ':']).map(|(_, v)| v.trim()).unwrap_or("").to_string()
            })
        };
        let head_end = [depends_at, blocked_at].into_iter().flatten().min().unwrap_or(body.len());
        let (title, cases) = split_cases(body[..head_end].trim());
        let task = Task {
            id: id.into(),
            title,
            state,
            cases,
            depends: field(depends_at, blocked_at).map(|v| markdown::list(&v)).unwrap_or_default(),
            blocked: field(blocked_at, depends_at),
        };
        tasks.push((index, task));
    }
    Ok(tasks)
}

/// 标题末尾括号里全是用例编号时拆出来。
fn split_cases(head: &str) -> (String, Vec<String>) {
    if let Some(inner) = head.strip_suffix(['）', ')'])
        && let Some(open) = inner.rfind(['（', '('])
    {
        let bracket = &inner[open..];
        let first = bracket.chars().next().map(char::len_utf8).unwrap_or(0);
        let ids = markdown::list(&bracket[first..]);
        if !ids.is_empty() && ids.iter().all(|i| markdown::is_case_id(i)) {
            return (inner[..open].trim().into(), ids);
        }
    }
    (head.into(), Vec::new())
}

/// 返回每条用例占的行范围（含标题，到下一个一级或二级标题前）。
fn parse_cases(text: &str, path: &Path) -> Result<Vec<(std::ops::Range<usize>, Case)>> {
    let all: Vec<&str> = text.split_inclusive('\n').collect();
    let headings: Vec<(usize, &str)> = markdown::lines(text)
        .into_iter()
        .filter(|(_, l)| l.starts_with("# ") || l.starts_with("## "))
        .collect();
    let mut cases = Vec::new();
    for (n, (start, line)) in headings.iter().enumerate() {
        let Some(heading) = line.strip_prefix("## ") else { continue };
        let (id, title) = heading.trim().split_once(char::is_whitespace).unwrap_or((heading.trim(), ""));
        if !markdown::is_case_id(id) {
            continue;
        }
        let end = headings.get(n + 1).map(|(i, _)| *i).unwrap_or(all.len());
        let at = || format!("{}:{} 用例 {id}", path.display(), start + 1);
        let meta_index = (start + 1..end)
            .find(|i| !all[*i].trim().is_empty())
            .filter(|i| all[*i].trim_start().starts_with("类型"))
            .ok_or_else(|| anyhow!("{} 标题下一行要写“类型：… 验证：…”", at()))?;
        let meta = all[meta_index].trim();
        let kind = match meta_value(meta, "类型").as_str() {
            "集成" => CaseKind::Integration,
            "单元" => CaseKind::Unit,
            other => bail!("{} 的类型应为“集成”或“单元”，现在是“{other}”", at()),
        };
        // “人工验证”和“人工”都认
        let verify = match meta_value(meta, "验证").as_str() {
            "自动" => Verify::Auto,
            "人工" | "人工验证" => Verify::Manual,
            other => bail!("{} 的验证应为“自动”或“人工”，现在是“{other}”", at()),
        };
        let case = Case {
            id: id.into(),
            title: title.trim().into(),
            kind,
            verify,
            requirements: markdown::list(&meta_value(meta, "需求")),
            body: all[meta_index + 1..end].concat().trim().into(),
        };
        cases.push((*start..end, case));
    }
    Ok(cases)
}

/// 一行里并排写的几项：取 key 之后、下一项之前的内容。
fn meta_value(meta: &str, key: &str) -> String {
    let find = |k: &str| [format!("{k}："), format!("{k}:")].iter().find_map(|p| meta.find(p).map(|i| (i, i + p.len())));
    let Some((_, start)) = find(key) else { return String::new() };
    let end = ["类型", "验证", "需求"]
        .iter()
        .filter_map(|k| find(k))
        .map(|(i, _)| i)
        .filter(|i| *i >= start)
        .min()
        .unwrap_or(meta.len());
    meta[start..end].trim().into()
}
