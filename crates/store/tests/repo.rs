//! 需求、任务、用例、bug 的读写，以及手改文件后重新读取。

use crewforge_store::repo::{Case, CaseKind, NewRequirement, NewTask, Repo, TaskState, Verify};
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

    let tasks = [
        NewTask { title: "接口".into(), cases: vec!["C-退款-001".into()], depends: vec![] },
        NewTask { title: "页面".into(), cases: vec![], depends: vec![1] },
    ];
    let made = repo.create_tasks("001", &tasks).unwrap();
    assert_eq!(made[1].depends, ["001-1"]);
    assert!(repo.create_tasks("001", &tasks).is_err(), "不覆盖已有进度");
    assert!(repo.create_requirement(&NewRequirement { name: "../越界".into(), ..Default::default() }).is_err());
}

#[test]
fn cases_are_updated_in_place_and_bugs_hang_on_cases() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // 手写的文件：文件说明和别的内容要保留
    write(
        root,
        "docs/用例/退款.md",
        "# 退款\n\n退款相关规则。\n\n## C-退款-001 7 天内可退款\n类型：集成　验证：自动　需求：001、003\n\n当订单支付不超过 7 天时，系统应当允许申请退款。\n\n## C-退款-002 到账提醒\n类型：集成 验证：人工验证\n\n步骤：看短信。\n",
    );
    let repo = Repo::open(root).unwrap();
    let cases = repo.cases().unwrap();
    assert_eq!(cases[0].requirements, ["001", "003"]);
    assert_eq!(cases[1].verify, Verify::Manual);

    let mut changed = cases[0].clone();
    changed.title = "30 天内可退款".into();
    changed.body = "当订单支付不超过 30 天时，系统应当允许申请退款。".into();
    // 即使传了别的功能名，也改原来的那一条
    repo.save_case("订单", &changed).unwrap();
    assert!(!root.join("docs/用例/订单.md").exists());
    let after = repo.cases().unwrap();
    assert_eq!(after, [changed, cases[1].clone()]);
    assert!(read(root, "docs/用例/退款.md").starts_with("# 退款\n\n退款相关规则。\n\n## C-退款-001 30 天内可退款\n"));

    assert_eq!(repo.next_case_id("退款").unwrap(), "C-退款-003");
    let unit = Case {
        id: "C-退款-003".into(),
        title: "金额取整".into(),
        kind: CaseKind::Unit,
        verify: Verify::Auto,
        requirements: vec![],
        body: "金额保留两位。".into(),
    };
    repo.save_case("退款", &unit).unwrap();
    assert_eq!(repo.cases().unwrap()[2], unit);

    assert!(repo.create_bug("没有用例", "C-退款-099", "").is_err());
    let bug = repo.create_bug("超期仍可退款", "C-退款-001", "第 31 天还能申请。").unwrap();
    assert_eq!((bug.id.as_str(), bug.case.as_str(), bug.status.as_str()), ("B001", "C-退款-001", "未修复"));
    repo.set_bug_status("B001", "已修复").unwrap();
    assert_eq!(repo.bug("B001").unwrap().status, "已修复");
    assert!(read(root, "docs/bug/B001-超期仍可退款.md").contains("第 31 天还能申请。"));
}
