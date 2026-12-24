//! 使用真实 git 验证检查点提交。

use crewforge_engine::workspace::{Bulk, WorkspaceManager, bulk, clear_bulk, describe_bulk};
use std::path::Path;
use std::process::Command;

fn sh(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

#[tokio::test]
async fn checkpoint_records_author_and_changes() {
    let data = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let w = repo.path();
    sh(w, &["init", "-q", "-b", "main"]);
    std::fs::write(w.join("app.txt"), "line1\nline2\nline3\n").unwrap();
    sh(w, &["add", "-A"]);
    sh(w, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "seed"]);
    let ws = WorkspaceManager::new(data.path());
    assert!(ws.checkpoint(w, "alice", "nothing").await.unwrap().is_none());

    std::fs::write(w.join("app.txt"), "line1\nCHANGED\nline3\n").unwrap();
    std::fs::write(w.join("new.txt"), "n\n").unwrap();
    let cp = ws.checkpoint(w, "alice", "[crewforge] work\n\nCrewforge-Task: t1").await.unwrap().unwrap();
    assert_eq!(cp.files, 2);
    assert_eq!(sh(w, &["log", "-1", "--format=%an <%ae>"]), "alice <alice@crewforge.local>");
    assert!(sh(w, &["log", "-1", "--format=%B"]).contains("Crewforge-Task: t1"));
}

fn many(root: &Path, dir: &str, count: usize) {
    std::fs::create_dir_all(root.join(dir)).unwrap();
    for i in 0..count {
        std::fs::write(root.join(dir).join(format!("f{i}")), "x").unwrap();
    }
}

/// 成批的缓存文件：认得的报到缓存目录那一层，认不出的报最里面一层；清掉时只删报出来的，写好的内容和已提交的不动。
#[tokio::test]
async fn bulk_files_are_named_and_cleared_without_touching_the_rest() {
    let repo = tempfile::tempdir().unwrap();
    let w = repo.path();
    sh(w, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(w.join("docs")).unwrap();
    std::fs::write(w.join("docs/a.md"), "a\n").unwrap();
    many(w, "vendored/node_modules", 250);
    sh(w, &["add", "-A"]);
    sh(w, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "seed"]);
    assert!(bulk(w).unwrap().is_empty());

    std::fs::write(w.join("docs/a.md"), "改了\n").unwrap();
    std::fs::write(w.join("docs/新 用例.md"), "用例\n").unwrap();
    many(w, "__pycache__", 3);
    many(w, "vendored/node_modules/more", 250);
    assert_eq!(bulk(w).unwrap().iter().map(|b| b.dir.as_str()).collect::<Vec<_>>(), Vec::<&str>::new(), "几个缓存文件不报；已提交过的目录不算缓存");
    many(w, "web/.pnpm-store/v3/files", 300);
    many(w, "新目录/data", 5001);
    std::fs::write(w.join("新目录/说明.md"), "写好的\n").unwrap();
    // 提交失败会把文件留在暂存区，照样认得出
    sh(w, &["add", "-A"]);
    let found = bulk(w).unwrap();
    assert_eq!(found, vec![Bulk { dir: "新目录/data".into(), count: 5001, known: false }, Bulk { dir: "web/.pnpm-store".into(), count: 300, known: true }]);
    let text = describe_bulk(&found);
    assert!(text.contains("`web/.pnpm-store` 多出 300 个文件，像是依赖缓存") && text.contains("认不出是什么"), "{text}");

    for wrong in ["docs", "..", "/", "vendored/node_modules", ""] {
        assert!(clear_bulk(w, &[wrong.to_string()]).await.is_err(), "没报出来的不能删：{wrong}");
    }
    assert!(clear_bulk(w, &[]).await.is_err());
    clear_bulk(w, &["web/.pnpm-store".into()]).await.unwrap();
    assert!(!w.join("web/.pnpm-store").exists() && w.join("新目录/data/f0").is_file(), "只删点名的");
    // 没暂存过的也一样
    sh(w, &["reset", "-q"]);
    clear_bulk(w, &["新目录/data".into()]).await.unwrap();
    assert!(bulk(w).unwrap().is_empty());
    assert!(w.join("新目录/说明.md").is_file() && w.join("docs/新 用例.md").is_file() && w.join("vendored/node_modules/f0").is_file());
    assert_eq!(std::fs::read_to_string(w.join("docs/a.md")).unwrap(), "改了\n");
}
