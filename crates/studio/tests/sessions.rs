//! 会话页：从事件汇总出所有 agent 会话，活跃的在最上面，标出关联的需求。

use crewforge_store::app::{AppData, Project};
use crewforge_studio::{flow, sessions};
use serde_json::json;

fn project() -> (tempfile::TempDir, AppData, Project) {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = AppData::open(tmp.path().join("data")).unwrap();
    let company = app.create_company("公司", "").unwrap();
    let project = app.create_project(&company.id, "商店", "算退款", &tmp.path().join("shop")).unwrap();
    (tmp, app, project)
}

fn event(app: &mut AppData, project: &Project, kind: &str, session: &str, role: &str, target: &str, extra: serde_json::Value) {
    let mut data = json!({"session_id": session, "role": role, "target": target, "requirement": target.split('-').next().unwrap(), "engine": "claude", "model": "", "purpose": "design", "read_only": false});
    data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    app.append_event(kind, Some(&project.id), data).unwrap();
}

#[tokio::test]
async fn lists_every_session_with_its_requirement_and_puts_active_ones_first() {
    let (_tmp, mut app, project) = project();
    flow::create_requirement(&project, "退款", "M", "退款").await.unwrap();
    let p = &project;

    // 需求 001 的架构师：两轮，第一轮改了设计，都结束了
    event(&mut app, p, "session_ready", "s-arch1", "architect", "001", json!({}));
    event(&mut app, p, "run_started", "s-arch1", "architect", "001", json!({"instruction": "整理这个需求\n第二行", "resumed": false}));
    event(&mut app, p, "run_finished", "s-arch1", "architect", "001", json!({"changed": ["docs/设计/001-退款.md"], "cost_usd": 0.5, "duration_ms": 1000, "is_error": false}));
    event(&mut app, p, "run_started", "s-arch1", "architect", "001", json!({"purpose": "revise", "instruction": "按意见改", "resumed": true}));
    event(&mut app, p, "run_finished", "s-arch1", "architect", "001", json!({"changed": ["docs/设计/001-退款.md", "docs/需求/001-退款.md"], "cost_usd": 0.25, "is_error": false}));
    // 任务 001-2 的开发：最近一轮失败
    event(&mut app, p, "session_ready", "s-dev", "developer", "001-2", json!({}));
    event(&mut app, p, "run_started", "s-dev", "developer", "001-2", json!({"purpose": "implement"}));
    event(&mut app, p, "run_failed", "s-dev", "developer", "001-2", json!({"error": "中途退出"}));
    // 对话里的开发：正在执行
    event(&mut app, p, "session_ready", "s-chat", "developer", "v1", json!({}));
    event(&mut app, p, "run_started", "s-chat", "developer", "v1", json!({"purpose": "vibe", "instruction": "改个文案"}));
    // 架构会话：执行中断留下的（没有结束，但现在没有在执行）
    event(&mut app, p, "session_ready", "s-arch", "architect", "arch", json!({"read_only": true}));
    event(&mut app, p, "run_started", "s-arch", "architect", "arch", json!({"purpose": "arch"}));

    // 已经取消的旧“项目准备”留下的会话：不能当成需求
    event(&mut app, p, "session_ready", "s-old", "architect", "prepare", json!({}));
    event(&mut app, p, "run_started", "s-old", "architect", "prepare", json!({"purpose": "discuss"}));
    event(&mut app, p, "run_finished", "s-old", "architect", "prepare", json!({"changed": [], "is_error": false}));

    let list = sessions::list(&app, &project, &["vibe".to_string()]).unwrap();
    assert_eq!(list.iter().map(|s| s.id.as_str()).collect::<Vec<_>>()[0], "s-chat", "活跃的在最上面");
    assert!(list[0].active && list[0].kind == "对话" && list[0].requirement.is_empty());
    assert_eq!(list.len(), 5);
    let old = list.iter().find(|s| s.id == "s-old").unwrap();
    assert_eq!((old.kind.as_str(), old.requirement.as_str()), ("准备", ""), "{old:?}");

    let by = |id: &str| list.iter().find(|s| s.id == id).unwrap();
    let architect = by("s-arch1");
    assert_eq!((architect.kind.as_str(), architect.requirement.as_str(), architect.requirement_name.as_str(), architect.requirement_status.as_str()), ("需求", "001", "退款", "设计"));
    assert_eq!(architect.role_name, "架构师");
    assert_eq!(architect.runs.len(), 2);
    assert_eq!(architect.runs[0].instruction, "整理这个需求", "只取第一行");
    assert!(architect.runs[1].resumed && architect.runs[1].purpose == "revise");
    assert_eq!(architect.changed, ["docs/设计/001-退款.md", "docs/需求/001-退款.md"], "各轮改过的文件合起来，不重复");
    assert!((architect.cost_usd - 0.75).abs() < 1e-9 && !architect.active);

    let task = by("s-dev");
    assert_eq!((task.kind.as_str(), task.requirement.as_str(), task.target.as_str()), ("任务", "001", "001-2"));
    assert!(task.runs[0].failed && task.runs[0].error == "中途退出" && task.runs[0].finished);

    // 没结束的执行，但那个对象现在没在跑（比如应用中途退出过）：不算活跃
    let arch = by("s-arch");
    assert!(!arch.active && arch.kind == "架构" && arch.requirement.is_empty() && arch.read_only);
    // 现在正在跑架构会话时才算活跃
    let running = sessions::list(&app, &project, &["arch".into()]).unwrap();
    assert!(running.iter().find(|s| s.id == "s-arch").unwrap().active);
    assert!(!running.iter().find(|s| s.id == "s-chat").unwrap().active, "对话没在跑");
}

/// 旧记录里续接的费用是会话累计值，会话页按每轮自己的显示和合计。
#[tokio::test]
async fn resumed_runs_show_their_own_cost() {
    let (_tmp, mut app, project) = project();
    for cost in [0.5, 0.75] {
        event(&mut app, &project, "run_started", "s", "architect", "001", json!({}));
        event(&mut app, &project, "run_finished", "s", "architect", "001", json!({"cost_usd": cost, "is_error": false}));
    }
    let session = &sessions::list(&app, &project, &[]).unwrap()[0];
    assert_eq!(session.runs.iter().map(|r| r.cost_usd).collect::<Vec<_>>(), [0.5, 0.25]);
    assert_eq!(session.cost_usd, 0.75);
}

#[tokio::test]
async fn a_project_without_sessions_has_an_empty_list() {
    let (_tmp, app, project) = project();
    assert!(sessions::list(&app, &project, &[]).unwrap().is_empty());
}

/// Codex 自己分配会话编号：开始和结束记的编号不同，不能多出一个永远“正在执行”的会话；每个会话只取自己说过的话。
#[tokio::test]
async fn engines_that_assign_their_own_id_show_one_session_with_its_own_words() {
    let (_tmp, mut app, project) = project();
    let p = &project;
    let say = |app: &AppData, kind: &str, role: &str, text: &str| crewforge_studio::transcript::append(app.root(), &p.id, "001", kind, role, json!({"text": text, "what": text})).unwrap();
    event(&mut app, p, "run_started", "我们生成的", "tester", "001", json!({"engine": "codex", "purpose": "cases"}));
    say(&app, "run_start", "tester", "写用例");
    event(&mut app, p, "session_ready", "它给的", "tester", "001", json!({"engine": "codex"}));
    say(&app, "text", "tester", "用例写好了");
    say(&app, "run_end", "tester", "");
    event(&mut app, p, "run_finished", "它给的", "tester", "001", json!({"engine": "codex", "changed": [], "is_error": false}));
    event(&mut app, p, "run_started", "开发的", "developer", "001-1", json!({}));
    event(&mut app, p, "session_ready", "开发的", "developer", "001-1", json!({}));
    say(&app, "run_start", "developer", "实现");
    say(&app, "text", "developer", "做完了");
    say(&app, "run_end", "developer", "");
    event(&mut app, p, "run_finished", "开发的", "developer", "001-1", json!({"changed": [], "is_error": false}));
    say(&app, "check_start", "", "测试");

    let list = sessions::list(&app, &project, &["001".into()]).unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    let tester = list.iter().find(|s| s.id == "它给的").unwrap();
    assert!(!tester.active && tester.runs.len() == 1 && tester.runs[0].finished);

    let words = |id: &str| sessions::transcript(&app, &project, id).unwrap().iter().filter(|e| e.kind == "text").map(|e| e.data["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(words("它给的"), ["用例写好了"]);
    assert_eq!(words("开发的"), ["做完了"]);
    assert!(sessions::transcript(&app, &project, "开发的").unwrap().iter().all(|e| !e.kind.starts_with("check")));
    assert!(sessions::transcript(&app, &project, "没有的").is_err());
}
