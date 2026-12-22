//! 应用数据目录：公司与项目清单（TOML，可手改）、公司工程规范（Markdown）、事件（JSONL 追加写）。
//! 这里的东西丢了，项目仓库照样能继续。只有应用主进程写这些文件。
//!
//! 局限：程序改写清单时不保留手写的注释和未知字段。

use crate::{files, scaffold};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Company {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub company_id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// 边界：做什么、不做什么（Crewforge 的基础资料；新建时用来生成项目里第一版 docs/范围.md，之后两边各自维护）
    #[serde(default)]
    pub scope: String,
    pub path: PathBuf,
    /// 正在导入：还没有接入框架文件，只能走导入流程（见 docs/design-import-project.md）
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub importing: bool,
}

/// 登记项目时填的基础资料。
#[derive(Debug, Clone, Copy)]
pub struct Basics<'a> {
    pub name: &'a str,
    pub description: &'a str,
    pub scope: &'a str,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Unix 毫秒
    pub at: i64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default)]
    pub data: serde_json::Value,
}

#[derive(Debug, Default)]
pub struct Events {
    pub events: Vec<Event>,
    /// 读不出的行数（写入中途退出，或手改坏了）
    pub skipped: usize,
}

#[derive(Default, Serialize, Deserialize)]
struct Companies {
    #[serde(default)]
    company: Vec<Company>,
}

#[derive(Default, Serialize, Deserialize)]
struct Projects {
    #[serde(default)]
    project: Vec<Project>,
}

pub struct AppData {
    root: PathBuf,
}

impl AppData {
    /// 默认位置：旧版数据目录下的 v2/（同样受 CREWFORGE_HOME 控制），不读不改旧数据库。
    pub fn default_root() -> Result<PathBuf> {
        let base = match std::env::var_os("CREWFORGE_HOME") {
            Some(home) => PathBuf::from(home),
            None => PathBuf::from(std::env::var_os("HOME").context("找不到用户主目录")?)
                .join("Library/Application Support/Crewforge"),
        };
        Ok(base.join("v2"))
    }

    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root).with_context(|| format!("无法创建数据目录 {}", root.display()))?;
        Ok(Self { root })
    }

    /// 应用数据目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn companies(&self) -> Result<Vec<Company>> {
        Ok(self.load::<Companies>("companies.toml")?.company)
    }

    pub fn projects(&self) -> Result<Vec<Project>> {
        Ok(self.load::<Projects>("projects.toml")?.project)
    }

    pub fn create_company(&mut self, name: &str, description: &str) -> Result<Company> {
        let name = name.trim();
        if name.is_empty() {
            bail!("公司名称不能为空");
        }
        let mut all = self.load::<Companies>("companies.toml")?;
        if all.company.iter().any(|c| c.name == name) {
            bail!("已有同名公司：{name}");
        }
        let company = Company { id: new_id(), name: name.into(), description: description.trim().into() };
        all.company.push(company.clone());
        self.save("companies.toml", &all)?;
        self.append_event("company_created", None, serde_json::json!({ "company_id": company.id, "name": company.name }))?;
        Ok(company)
    }

    fn company(&self, id: &str) -> Result<Company> {
        self.companies()?.into_iter().find(|c| c.id == id).with_context(|| format!("公司不存在：{id}"))
    }

    /// 改公司的名称和简介（Crewforge 的基础资料，不动任何项目）。
    pub fn update_company(&mut self, id: &str, name: &str, description: &str) -> Result<Company> {
        let name = name.trim();
        if name.is_empty() {
            bail!("公司名称不能为空");
        }
        let mut all = self.load::<Companies>("companies.toml")?;
        if all.company.iter().any(|c| c.name == name && c.id != id) {
            bail!("已有同名公司：{name}");
        }
        let company = all.company.iter_mut().find(|c| c.id == id).with_context(|| format!("公司不存在：{id}"))?;
        company.name = name.into();
        company.description = description.trim().into();
        let updated = company.clone();
        self.save("companies.toml", &all)?;
        self.append_event("company_updated", None, serde_json::json!({ "company_id": id, "name": updated.name }))?;
        Ok(updated)
    }

    /// 删公司。名下还有项目时不能删（先删掉或移走项目，免得留下没有主人的项目）；公司规范一起删。
    pub fn delete_company(&mut self, id: &str) -> Result<()> {
        let company = self.company(id)?;
        let owned: Vec<String> = self.projects()?.into_iter().filter(|p| p.company_id == id).map(|p| p.name).collect();
        if !owned.is_empty() {
            bail!("公司“{}”名下还有项目：{}。先删掉或移到别的公司", company.name, owned.join("、"));
        }
        let mut all = self.load::<Companies>("companies.toml")?;
        all.company.retain(|c| c.id != id);
        self.save("companies.toml", &all)?;
        let dir = self.root.join("companies").join(id);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).with_context(|| format!("无法删除 {}", dir.display()))?;
        }
        self.append_event("company_deleted", None, serde_json::json!({ "company_id": id, "name": company.name }))?;
        Ok(())
    }

    /// 公司工程规范；没写过返回空串。
    pub fn standards(&self, company_id: &str) -> Result<String> {
        self.company(company_id)?;
        Ok(files::read_optional(&self.standards_path(company_id))?.unwrap_or_default())
    }

    /// 规范会成为项目里的规则文件，超出规则文件预算会让项目检查失败，所以在这里就拒绝。
    pub fn set_standards(&mut self, company_id: &str, text: &str) -> Result<()> {
        self.company(company_id)?;
        scaffold::check_standards_budget(text)?;
        files::write_atomic(&self.standards_path(company_id), text)
    }

    fn standards_path(&self, company_id: &str) -> PathBuf {
        self.root.join("companies").join(company_id).join("工程规范.md")
    }

    /// 在 path 建项目仓库（目录须不存在或为空）并登记。
    pub fn create_project(&mut self, company_id: &str, name: &str, description: &str, path: &Path) -> Result<Project> {
        self.create_project_with_scope(company_id, name, description, "", path)
    }

    /// 同 [`create_project`]，带上边界（做什么、不做什么），写进项目第一版 docs/范围.md。
    pub fn create_project_with_scope(&mut self, company_id: &str, name: &str, description: &str, scope: &str, path: &Path) -> Result<Project> {
        let name = name.trim();
        if name.is_empty() || name.contains('\n') {
            bail!("项目名称不能为空，也不能换行");
        }
        if !path.is_absolute() {
            bail!("项目路径要用绝对路径：{}", path.display());
        }
        // 手改过的 TOML 有错时，在动磁盘之前就失败
        let mut all = self.load::<Projects>("projects.toml")?;
        if all.project.iter().any(|p| p.path == path) {
            bail!("这个路径已经登记过项目：{}", path.display());
        }
        let standards = self.standards(company_id)?;
        scaffold::check_standards_budget(&standards)?;
        scaffold::create(path, &scaffold::Spec { name, description: description.trim(), scope: scope.trim(), standards: &standards })?;
        let project = Project {
            id: new_id(),
            company_id: company_id.into(),
            name: name.into(),
            description: description.trim().into(),
            scope: scope.trim().into(),
            path: path.into(),
            importing: false,
        };
        all.project.push(project.clone());
        self.save("projects.toml", &all)?;
        self.append_event("project_created", Some(&project.id), serde_json::json!({ "path": project.path }))?;
        Ok(project)
    }

    /// 登记一个已经在磁盘上的仓库，不写它的内容。能不能登记由调用方先核对。
    /// `id`：以前移除过的项目沿用原来的编号，留空则分配新的。`importing`：普通仓库，登记后走导入流程。
    /// `root`：最早一次提交，记进事件，以后认得出是不是同一个仓库。
    pub fn register_project(&mut self, id: Option<String>, company_id: &str, basics: Basics<'_>, path: &Path, importing: bool, root: &str) -> Result<Project> {
        let name = basics.name.trim();
        if name.is_empty() || name.contains('\n') {
            bail!("项目名称不能为空，也不能换行");
        }
        self.company(company_id)?;
        let id = id.unwrap_or_else(new_id);
        let mut all = self.load::<Projects>("projects.toml")?;
        if all.project.iter().any(|p| p.path == path || p.id == id) {
            bail!("这个项目已经登记过：{}", path.display());
        }
        let project = Project {
            id,
            company_id: company_id.into(),
            name: name.into(),
            description: basics.description.trim().into(),
            scope: basics.scope.trim().into(),
            path: path.into(),
            importing,
        };
        all.project.push(project.clone());
        self.save("projects.toml", &all)?;
        let kind = if importing { "project_import_started" } else { "project_reconnected" };
        self.append_event(kind, Some(&project.id), serde_json::json!({ "path": project.path, "root": root }))?;
        Ok(project)
    }

    /// 接入分支合并了：变成普通项目。
    pub fn finish_import(&mut self, project_id: &str) -> Result<Project> {
        let mut all = self.load::<Projects>("projects.toml")?;
        let project = all.project.iter_mut().find(|p| p.id == project_id).with_context(|| format!("项目不存在：{project_id}"))?;
        project.importing = false;
        let done = project.clone();
        self.save("projects.toml", &all)?;
        self.append_event("import_merged", Some(project_id), serde_json::json!({ "path": done.path }))?;
        Ok(done)
    }

    /// 导入走到哪一步、报告和基线，存在 `imports/<项目编号>.json`；没有返回 None。
    pub fn import_state<T: DeserializeOwned>(&self, project_id: &str) -> Result<Option<T>> {
        let path = self.import_path(project_id);
        files::read_optional(&path)?.map(|text| serde_json::from_str(&text).with_context(|| format!("{} 格式有误", path.display()))).transpose()
    }

    pub fn save_import_state<T: Serialize>(&self, project_id: &str, state: &T) -> Result<()> {
        files::write_atomic(&self.import_path(project_id), &serde_json::to_string_pretty(state)?)
    }

    pub fn remove_import_state(&self, project_id: &str) -> Result<()> {
        match std::fs::remove_file(self.import_path(project_id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context("无法删除导入状态"),
            _ => Ok(()),
        }
    }

    fn import_path(&self, project_id: &str) -> PathBuf {
        self.root.join("imports").join(format!("{project_id}.json"))
    }

    /// 改项目的基础资料：名称、简介、边界、所属公司。只改 Crewforge 的数据，不动项目仓库（项目里的文档由角色维护）。
    pub fn update_project(&mut self, id: &str, name: &str, description: &str, scope: &str, company_id: &str) -> Result<Project> {
        let name = name.trim();
        if name.is_empty() || name.contains('\n') {
            bail!("项目名称不能为空，也不能换行");
        }
        self.company(company_id)?;
        let mut all = self.load::<Projects>("projects.toml")?;
        let project = all.project.iter_mut().find(|p| p.id == id).with_context(|| format!("项目不存在：{id}"))?;
        project.name = name.into();
        project.description = description.trim().into();
        project.scope = scope.trim().into();
        project.company_id = company_id.into();
        let updated = project.clone();
        self.save("projects.toml", &all)?;
        self.append_event("project_updated", Some(id), serde_json::json!({ "name": updated.name, "company_id": company_id }))?;
        Ok(updated)
    }

    /// 从 Crewforge 移除项目：只删登记，项目仓库、分支和提交都不动（按原路径不能直接再“新建”，目录不为空）。
    /// Crewforge 自己建的工作区由调用方先清掉。事件记录保留。
    pub fn delete_project(&mut self, id: &str) -> Result<Project> {
        let mut all = self.load::<Projects>("projects.toml")?;
        let project = all.project.iter().find(|p| p.id == id).cloned().with_context(|| format!("项目不存在：{id}"))?;
        all.project.retain(|p| p.id != id);
        self.save("projects.toml", &all)?;
        self.append_event("project_deleted", Some(id), serde_json::json!({ "name": project.name, "path": project.path, "description": project.description, "scope": project.scope }))?;
        Ok(project)
    }

    pub fn append_event(&mut self, kind: &str, project_id: Option<&str>, data: serde_json::Value) -> Result<()> {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_millis() as i64;
        let event = Event { at, kind: kind.into(), project_id: project_id.map(str::to_string), data };
        let path = self.root.join("events.jsonl");
        let mut file = std::fs::OpenOptions::new().create(true).read(true).append(true).open(&path)?;
        let mut line = serde_json::to_string(&event)?;
        line.push('\n');
        // 上次写到一半就退出时，另起一行，避免新记录接在残行后面
        if file.metadata()?.len() > 0 {
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0u8];
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.insert(0, '\n');
            }
        }
        file.write_all(line.as_bytes()).with_context(|| format!("无法写入 {}", path.display()))
    }

    pub fn events(&self) -> Result<Events> {
        let path = self.root.join("events.jsonl");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Events::default()),
            Err(e) => return Err(e).with_context(|| format!("无法读取 {}", path.display())),
        };
        let mut result = Events::default();
        // 按字节分行：残行可能断在一个汉字中间
        for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            match serde_json::from_slice(line) {
                Ok(event) => result.events.push(event),
                Err(_) => result.skipped += 1,
            }
        }
        Ok(result)
    }

    fn load<T: DeserializeOwned + Default>(&self, name: &str) -> Result<T> {
        let path = self.root.join(name);
        match files::read_optional(&path)? {
            Some(text) => toml::from_str(&text).with_context(|| format!("{} 格式有误", path.display())),
            None => Ok(T::default()),
        }
    }

    fn save<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        files::write_atomic(&self.root.join(name), &toml::to_string_pretty(value)?)
    }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
