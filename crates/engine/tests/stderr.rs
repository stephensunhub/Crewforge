//! 回归：stderr 比 stdout 的结束晚到时，原来拿到空串，看不到 CLI 退出的原因（CI 上偶发过）。

use crewforge_engine::provider::claude::{ClaudeProcess, ClaudeSpec};
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn stderr_written_after_stdout_closes_is_still_read() {
    let d = tempfile::tempdir().unwrap();
    let program = d.path().join("slow_stderr");
    std::fs::write(&program, "#!/bin/sh\nread -r line\nexec 1>&-\nsleep 0.3\necho 'Error: Session ID abc is already in use' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut spec = ClaudeSpec::new("s".into(), false, String::new(), d.path().into());
    spec.program = program.to_string_lossy().into_owned();
    let mut process = ClaudeProcess::spawn(&spec, "任务").await.unwrap();
    assert!(process.next_event().await.unwrap().is_none(), "stdout 先结束");
    assert!(process.stderr_tail().await.contains("already in use"));
}
