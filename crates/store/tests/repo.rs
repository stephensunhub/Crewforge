//! 需求、任务、用例、bug 的读写，以及手改文件后重新读取。

use crewforge_store::repo::{NewRequirement, Repo, TaskState, Verify};
use std::path::Path;

fn write(dir: &Path, path: &str, content: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn read(dir: &Path, path: &str) -> String {
    std::fs::read_to_string(dir.join(path)).unwrap()
}

const TASKS: &str = "\
# 001 退款 任务

- [x] 001-1 保存订单（C-退款-001、C-退款-002）
- [ ] 001-2 订单查询（含分页） 依赖：001-1
- [!] 001-3 导出（C-退款-003）依赖：001-1、001-2 阻塞：缺少样例数据

## 进度

- [ ] 手写的备忘，不是任务
- 试过且失败：直接查库

```
- [ ] 001-9 代码块里的示例
```
";

#[test]
fn reads_tasks_and_writes_state_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "docs/任务/001-退款.md", TASKS);
    let repo = Repo::open(root).unwrap();

    let tasks = repo.tasks("001").unwrap();
    assert_eq!(tasks.len(), 3);
    assert_eq!(tasks[0].state, TaskState::Done);
    assert_eq!(tasks[0].title, "保存订单");
    assert_eq!(tasks[0].cases, ["C-退款-001", "C-退款-002"]);
    assert_eq!(tasks[1].title, "订单查询（含分页）", "不是用例编号的括号留在标题里");
    assert_eq!(tasks[1].depends, ["001-1"]);
    assert_eq!(tasks[2].depends, ["001-1", "001-2"]);
    assert_eq!(tasks[2].blocked.as_deref(), Some("缺少样例数据"));

    repo.set_task_state("001-2", TaskState::InProgress, None).unwrap();
    repo.set_task_state("001-3", TaskState::Pending, None).unwrap();
    let expected = TASKS
        .replace("- [ ] 001-2", "- [~] 001-2")
        .replace("- [!] 001-3", "- [ ] 001-3")
        .replace(" 阻塞：缺少样例数据", "");
    assert_eq!(read(root, "docs/任务/001-退款.md"), expected, "只改目标处，其他原样保留");

    assert!(repo.set_task_state("001-3", TaskState::Blocked, None).is_err(), "阻塞要有原因");
    repo.set_task_state("001-3", TaskState::Blocked, Some("等接口")).unwrap();
    assert_eq!(repo.tasks("001").unwrap()[2].blocked.as_deref(), Some("等接口"));
    assert!(repo.set_task_state("001-9", TaskState::Done, None).is_err());

    // 原因里写了“依赖：”，不能变成任务的依赖；解除阻塞后也不留下
    let before = repo.tasks("001").unwrap();
    let plain = before.iter().find(|t| t.depends.is_empty()).unwrap().id.clone();
    repo.set_task_state(&plain, TaskState::Blocked, Some("缺少外部依赖：libfoo 装不上，阻塞:等人")).unwrap();
    let task = |id: &str| repo.tasks("001").unwrap().into_iter().find(|t| t.id == id).unwrap();
    assert_eq!((task(&plain).depends.len(), task(&plain).blocked.as_deref()), (0, Some("缺少外部依赖 libfoo 装不上，阻塞 等人")));
    repo.set_task_state(&plain, TaskState::InProgress, None).unwrap();
    assert!(task(&plain).depends.is_empty() && task(&plain).blocked.is_none());
}

#[test]
fn hand_edits_are_visible_on_next_read() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, "docs/任务/001-退款.md", TASKS);
    let repo = Repo::open(root).unwrap();
    repo.tasks("001").unwrap();

    let edited = read(root, "docs/任务/001-退款.md")
        .replace("- [ ] 001-2 订单查询（含分页）", "- [X] 001-2 订单查询与排序")
        .replace("\n## 进度", "- [-] 001-4 手工加的任务\n\n## 进度")
        .replace('\n', "\r\n");
    write(root, "docs/任务/001-退款.md", &edited);
    let tasks = repo.tasks("001").unwrap();
    assert_eq!(tasks[1].title, "订单查询与排序");
    assert_eq!(tasks[1].state, TaskState::Done);
    assert_eq!(tasks[3].state, TaskState::Cancelled);
    repo.set_task_state("001-4", TaskState::Pending, None).unwrap();
    assert_eq!(read(root, "docs/任务/001-退款.md"), edited.replace("- [-] 001-4", "- [ ] 001-4"), "保留 CRLF");

    // 改坏了要报出位置，不能悄悄漏掉任务
    write(root, "docs/任务/001-退款.md", "- [?] 001-1 看不懂\n");
    assert!(repo.tasks("001").unwrap_err().to_string().contains(":1"));
}

#[test]
fn requirements_and_tasks_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = Repo::open(tmp.path()).unwrap();
    assert!(repo.requirements().unwrap().is_empty());
    assert!(repo.tasks("001").unwrap().is_empty());

    let new = NewRequirement {
        name: "订单 退款".into(),
        level: "L".into(),
        goal: "允许退款".into(),
        non_goals: "部分退款".into(),
        stop: "需要改支付接口".into(),
    };
    let first = repo.create_requirement(&new).unwrap();
    assert_eq!((first.id.as_str(), first.name.as_str(), first.status.as_str()), ("001", "订单-退款", "设计"));
    assert_eq!((first.goal.as_str(), first.non_goals.as_str(), first.stop.as_str()), ("允许退款", "部分退款", "需要改支付接口"));
    assert_eq!(repo.create_requirement(&new).unwrap().id, "002");

    repo.set_requirement_status("001", "实施").unwrap();
    repo.set_requirement_changes("001", &["docs/技术设计/支付.md".into()], &["C-退款-001".into()]).unwrap();
    let again = repo.requirement("001").unwrap();
    assert_eq!(again.status, "实施");
    assert_eq!(again.designs, ["docs/技术设计/支付.md"]);
    assert_eq!(again.cases, ["C-退款-001"]);
    assert_eq!(again.goal, "允许退款");

    assert!(repo.create_requirement(&NewRequirement { name: "../越界".into(), ..Default::default() }).is_err());
}

#[test]
fn cases_and_bugs_are_read_from_hand_written_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        "docs/用例/退款.md",
        "# 退款\n\n退款相关规则。\n\n## C-退款-001 7 天内可退款\n类型：集成　验证：自动　需求：001、003\n\n当订单支付不超过 7 天时，系统应当允许申请退款。\n\n## C-退款-002 到账提醒\n类型：集成 验证：人工验证\n\n步骤：看短信。\n",
    );
    write(root, "docs/bug/B001-超期仍可退款.md", "# B001 超期仍可退款\n用例：C-退款-001\n状态：未修复\n\n## 现象\n\n第 31 天还能申请。\n");
    let repo = Repo::open(root).unwrap();
    let cases = repo.cases().unwrap();
    assert_eq!(cases[0].requirements, ["001", "003"]);
    assert_eq!(cases[1].verify, Verify::Manual);

    let bug = repo.bug("B001").unwrap();
    assert_eq!((bug.case.as_str(), bug.status.as_str()), ("C-退款-001", "未修复"));
}
