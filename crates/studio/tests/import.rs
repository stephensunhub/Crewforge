//! 已有的目录进 Crewforge：预检只看不写；移除过的 Crewforge 项目能登记回来。

use crewforge_store::app::{AppData, Company, Project};
use crewforge_studio::import::{Kind, Preflight, preflight, reconnect};
use crewforge_studio::{flow, manage};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["-c", "core.quotepath=false", "-c", "user.name=某人", "-c", "user.email=someone@example.com", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Fixture {
    tmp: tempfile::TempDir,
    app: AppData,
    company: Company,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AppData::open(tmp.path().join("data")).unwrap();
        let company = app.create_company("公司", "").unwrap();
        Self { tmp, app, company }
    }

    /// 一个和 Crewforge 无关的仓库。
    fn plain(&self, files: &[(&str, &str)]) -> PathBuf {
        let dir = self.tmp.path().join("old");
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        commit(&dir, &[&[("src/main.py", "print(1)\n")], files].concat());
        dir
    }

    fn project(&mut self) -> Project {
        self.app.create_project_with_scope(&self.company.id, "商店", "算退款", "做：退款", &self.tmp.path().join("shop")).unwrap()
    }

    async fn look(&self, path: &Path) -> Preflight {
        preflight(&self.app, path).await.unwrap()
    }

    async fn blocked(&self, path: &Path, reason: &str) {
        let found = self.look(path).await;
        assert_eq!(found.kind, Kind::Blocked, "{found:?}");
        assert!(found.problems.join("\n").contains(reason), "{found:?}");
    }
}

fn commit(dir: &Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "改动"]);
}

#[tokio::test]
async fn ordinary_repository_is_importable_and_left_untouched() {
    let mut f = Fixture::new();
    let dir = f.plain(&[("AGENTS.md", "# 老项目\n"), ("docs/说明.md", "旧文档\n")]);
    std::fs::write(dir.join("草稿.txt"), "没提交").unwrap();
    let state = || (git(&dir, &["status", "--porcelain"]), git(&dir, &["for-each-ref"]), std::fs::read_to_string(dir.join(".git/config")).unwrap());
    let before = state();

    let found = f.look(&dir).await;
    assert_eq!((found.kind, found.name.as_str(), found.branch.as_str()), (Kind::Importable, "老项目", "main"), "{found:?}");
    assert!(found.notes.join("").contains("没提交的改动"), "{found:?}");
    let error = reconnect(&mut f.app, &f.company.id, "老项目", "", "", &dir).await.unwrap_err();
    assert!(error.to_string().contains("还不是 Crewforge 项目"), "{error}");
    assert_eq!(state(), before, "预检不写任何东西");
    assert!(f.app.projects().unwrap().is_empty());
}

#[tokio::test]
async fn unusable_directories_are_refused_with_a_reason() {
    let mut f = Fixture::new();
    let root = f.tmp.path().to_path_buf();
    f.blocked(Path::new("相对路径"), "绝对路径").await;
    f.blocked(&root.join("没有"), "不存在").await;
    let empty = root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    f.blocked(&empty, "不是 git 仓库").await;
    git(&empty, &["init", "-q", "-b", "main"]);
    f.blocked(&empty, "没有任何提交").await;
    let bare = root.join("bare");
    git(&root, &["init", "-q", "--bare", "bare"]);
    f.blocked(&bare, "裸仓库").await;

    let dir = f.plain(&[]);
    f.blocked(&dir.join("src"), "根目录").await;
    let extra = root.join("extra");
    git(&dir, &["worktree", "add", "-q", "-b", "side", extra.to_str().unwrap()]);
    f.blocked(&extra, "附加工作区").await;
    git(&dir, &["checkout", "-q", "--detach"]);
    f.blocked(&dir, "游离 HEAD").await;

    let project = f.project();
    f.blocked(&project.path, "已经登记为项目“商店”").await;
    let link = root.join("link");
    std::os::unix::fs::symlink(&project.path, &link).unwrap();
    f.blocked(&link, "已经登记为项目“商店”").await;
}

#[tokio::test]
async fn branches_crewforge_would_take_over_are_refused() {
    let f = Fixture::new();
    let dir = f.plain(&[]);
    for branch in ["review", "Upgrade", "arch/v2", "req/001", "vibe"] {
        git(&dir, &["branch", branch]);
        f.blocked(&dir, branch).await;
        git(&dir, &["branch", "-D", branch]);
    }
    git(&dir, &["branch", "review-notes"]);
    assert_eq!(f.look(&dir).await.kind, Kind::Importable, "只是名字相近的不拦");
}

#[tokio::test]
async fn documents_in_fixed_folders_must_follow_the_format() {
    let f = Fixture::new();
    let dir = f.plain(&[("docs/需求/001-退款.md", "# 退款\n\n状态：草稿\n"), ("docs/用例/退款.md", "# 退款\n\n## C-退款-001 可退\n")]);
    assert_eq!(f.look(&dir).await.kind, Kind::Importable);
    commit(&dir, &[("docs/需求/登录.md", "随便写的\n"), ("docs/bug/闪退.md", "随便写的\n")]);
    f.blocked(&dir, "docs/需求/登录.md").await;
    f.blocked(&dir, "docs/bug/闪退.md").await;
}

/// 文件齐全但没有 Crewforge 的提交：分支是用户自己的，不能当成 Crewforge 项目登记。
#[tokio::test]
async fn hand_adopted_framework_is_not_mistaken_for_a_crewforge_project() {
    let mut f = Fixture::new();
    let project = f.project();
    let copy = f.tmp.path().join("copy");
    std::fs::create_dir(&copy).unwrap();
    git(&copy, &["init", "-q", "-b", "main"]);
    git(&copy, &["--work-tree", project.path.to_str().unwrap(), "add", "-A"]);
    git(&copy, &["commit", "-q", "-m", "手工接入"]);
    git(&copy, &["reset", "-q", "--hard"]);
    assert_eq!(f.look(&copy).await.kind, Kind::Importable);
    git(&copy, &["branch", "review"]);
    f.blocked(&copy, "review").await;
}

#[tokio::test]
async fn removed_project_comes_back_with_its_id_requirements_and_branches() {
    let mut f = Fixture::new();
    let project = f.project();
    flow::create_requirement(&project, "退款", "M", "能退款").await.unwrap();
    git(&project.path, &["branch", "arch"]);
    git(&project.path, &["branch", "req/001"]);
    for round in 1..=2 {
        manage::delete_project(&mut f.app, &project.id).await.unwrap();
        let head = git(&project.path, &["for-each-ref"]);
        let found = f.look(&project.path).await;
        assert_eq!((found.kind, found.name.as_str(), found.description.as_str(), found.scope.as_str()), (Kind::Crewforge, "商店", "算退款", "做：退款"), "第 {round} 次：{found:?}");
        let back = reconnect(&mut f.app, &f.company.id, &found.name, &found.description, &found.scope, &project.path).await.unwrap();
        assert_eq!(back, project, "编号不变，事件接得上");
        assert_eq!(git(&project.path, &["for-each-ref"]), head, "不动仓库");
        assert_eq!(flow::list(f.app.root(), &back).unwrap()[0].name, "退款");
    }
    assert!(reconnect(&mut f.app, &f.company.id, "商店", "", "", &project.path).await.is_err(), "不能重复登记");
}

/// 换了位置的克隆、同一个位置换成了别的项目，都不能接上原来的记录。
#[tokio::test]
async fn another_repository_gets_its_own_id() {
    let mut f = Fixture::new();
    let project = f.project();
    let clone = f.tmp.path().join("clone");
    git(f.tmp.path(), &["clone", "-q", project.path.to_str().unwrap(), "clone"]);
    let found = f.look(&clone).await;
    assert_eq!(found.kind, Kind::Crewforge, "{found:?}");
    assert!(found.notes.join("").contains("core.hooksPath"), "{found:?}");
    let first = reconnect(&mut f.app, &f.company.id, "克隆", "", "", &clone).await.unwrap();
    assert_ne!(first.id, project.id);
    // 登记回来的再移除，还认得出是同一个
    manage::delete_project(&mut f.app, &first.id).await.unwrap();
    assert_eq!(reconnect(&mut f.app, &f.company.id, "克隆", "", "", &clone).await.unwrap().id, first.id);

    // 原来的位置换成一个更早建的 Crewforge 项目
    manage::delete_project(&mut f.app, &project.id).await.unwrap();
    let out = Command::new("git")
        .current_dir(&project.path)
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", "commit", "-q", "--amend", "--no-edit"])
        .envs([("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z"), ("GIT_COMMITTER_NAME", "x"), ("GIT_COMMITTER_EMAIL", "x@example.com")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let other = reconnect(&mut f.app, &f.company.id, "另一个", "", "", &project.path).await.unwrap();
    assert_ne!(other.id, project.id);
}
