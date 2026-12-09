//! 使用真实 git 验证检查点提交。

use crewforge_engine::workspace::WorkspaceManager;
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
