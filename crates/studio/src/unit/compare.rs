//! 两份独立整理的测试清单逐项比对：漏了一套测试、一步检查、多跳过一条，光跑一条是验证不出来的。
//! 只比会影响“跑不跑、跑哪些”的内容；名字、命令的写法不同不算。

use super::manifest::{Check, Manifest, Suite, class_of};
use std::collections::BTreeSet;

/// `甲`、`乙` 是两份清单在说明里的叫法。
pub fn differences(a: &Manifest, b: &Manifest, names: (&str, &str)) -> Vec<String> {
    let mut found = Vec::new();
    let mut lone = |what: String, left: BTreeSet<String>, right: BTreeSet<String>| {
        found.extend(left.difference(&right).map(|x| format!("{what} {x}：只有{}写了", names.0)));
        found.extend(right.difference(&left).map(|x| format!("{what} {x}：只有{}写了", names.1)));
    };

    let env = |m: &Manifest| m.env.iter().map(|e| e.name.clone()).collect();
    lone("环境变量".into(), env(a), env(b));

    let checks = |m: &Manifest, o: &Manifest| m.checks.iter().filter(|c| !o.checks.iter().any(|x| same_check(c, x))).map(|c| format!("“{}”（{}）", c.name, c.command)).collect();
    lone("其他检查".into(), checks(a, b), checks(b, a));

    // 每套最多配一次对
    let mut taken = BTreeSet::new();
    let (mut pairs, mut only_a) = (Vec::new(), BTreeSet::new());
    for s in &a.suites {
        match b.suites.iter().enumerate().find(|(i, o)| !taken.contains(i) && same_suite(s, o)) {
            Some((i, o)) => {
                taken.insert(i);
                pairs.push((s, o));
            }
            None => {
                only_a.insert(shown(s));
            }
        }
    }
    let only_b = b.suites.iter().enumerate().filter(|(i, _)| !taken.contains(i)).map(|(_, s)| shown(s)).collect();
    lone("测试".into(), only_a, only_b);

    for (s, o) in pairs {
        let skipped = |s: &Suite| s.exclude.iter().map(|e| entry(s, e)).collect();
        lone(format!("{} 跳过的", s.name), skipped(s), skipped(o));
        let retry = |s: &Suite| s.retry.iter().map(|(k, n)| format!("{} 最多 {n} 次", entry(s, k))).collect();
        lone(format!("{} 重跑的", s.name), retry(s), retry(o));
        let when = |s: &Suite| s.only_when_changed.iter().map(|p| p.trim_start_matches("./").trim_end_matches("/**").trim_end_matches('/').to_string()).collect();
        lone(format!("{} 只在改到这里才跑的", s.name), when(s), when(o));
        // 装依赖的命令写法很多，只看有没有
        let prepares = |s: &Suite| if s.prepare.is_empty() { BTreeSet::new() } else { BTreeSet::from(["（装依赖等）".to_string()]) };
        lone(format!("{} 运行前的准备", s.name), prepares(s), prepares(o));
    }
    found
}

fn shown(s: &Suite) -> String {
    format!("“{}”（{}，目录 {}）", s.name, if s.framework.is_empty() { s.one.first().map_or("", String::as_str) } else { &s.framework }, s.dir)
}

fn entry(s: &Suite, e: &str) -> String {
    // 只有 Maven 的类名可以省掉包名
    if s.framework != "maven" {
        return e.to_string();
    }
    match e.split_once('#') {
        Some((_, name)) => format!("{}#{name}", class_of(e)),
        None => class_of(e).to_string(),
    }
}

/// 框架一样、目录一样或一个在另一个里面（在工作区根目录跑还是在子包里跑，两种写法都行）。
fn same_suite(a: &Suite, b: &Suite) -> bool {
    let dir = |s: &Suite| s.dir.trim_start_matches("./").trim_matches(['/', '.']).to_string();
    let (x, y) = (dir(a), dir(b));
    let within = |x: &str, y: &str| y.is_empty() || x == y || x.strip_prefix(y).is_some_and(|r| r.starts_with('/'));
    a.framework == b.framework && (within(&x, &y) || within(&y, &x))
}

/// 跑的是同一个脚本就算同一项；没有脚本文件的比整条命令。
fn same_check(a: &Check, b: &Check) -> bool {
    let scripts = |c: &Check| -> BTreeSet<String> {
        c.command
            .split(|ch: char| ch.is_whitespace() || "'\"();&|$={}".contains(ch))
            .filter(|w| [".sh", ".py", ".js", ".mjs", ".ts"].iter().any(|x| w.ends_with(x)))
            .map(|w| w.rsplit('/').next().unwrap_or(w).to_string())
            .collect()
    };
    let (x, y) = (scripts(a), scripts(b));
    if x.is_empty() && y.is_empty() { a.command.split_whitespace().eq(b.command.split_whitespace()) } else { !x.is_disjoint(&y) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest(v: serde_json::Value) -> Manifest {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn only_what_changes_which_tests_run_is_reported() {
        let a = manifest(json!({
            "env": [{"name": "PW", "command": "docker exec db printenv PW", "secret": true}],
            "suites": [
                {"name": "后端", "framework": "maven", "args": ["-o"], "exclude": ["demo.EventTest#one"], "retry": {"PlanTest": 2}},
                {"name": "网页", "framework": "vitest", "dir": "web/packages/portal", "prepare": ["pnpm -C ../.. install"]},
                {"name": "手机", "framework": "flutter", "dir": "mobile", "only_when_changed": ["mobile/**"]}
            ],
            "checks": [{"name": "守卫自测", "command": "sh -c 'cd /tmp && \"$repo/scripts/test-guard.sh\"'"}]
        }));
        let same = manifest(json!({
            "env": [{"name": "PW", "command": "docker exec db sh -c 'echo $PW'", "secret": true}],
            "suites": [
                {"name": "手机端", "framework": "flutter", "dir": "./mobile", "only_when_changed": ["mobile/"]},
                {"name": "用户端", "framework": "vitest", "dir": "web", "prepare": ["pnpm install"]},
                {"name": "Java", "framework": "maven", "exclude": ["EventTest#one"], "retry": {"demo.PlanTest": 2}}
            ],
            "checks": [{"name": "自测", "command": "scripts/test-guard.sh"}]
        }));
        assert_eq!(differences(&a, &same, ("架构师", "测试")), Vec::<String>::new(), "写法不同不算");

        let b = manifest(json!({"suites": [{"name": "后端", "framework": "maven", "exclude": ["EventTest"], "retry": {"PlanTest": 3}}, {"name": "后台网页", "framework": "vitest", "dir": "admin"}]}));
        let found = differences(&a, &b, ("架构师", "测试")).join("\n");
        for want in ["环境变量 PW：只有架构师写了", "守卫自测", "“网页”（vitest，目录 web/packages/portal）：只有架构师写了", "“后台网页”（vitest，目录 admin）：只有测试写了", "跳过的 EventTest#one：只有架构师写了", "跳过的 EventTest：只有测试写了", "PlanTest 最多 3 次：只有测试写了", "“手机”"] {
            assert!(found.contains(want), "缺 {want}：\n{found}");
        }
    }
}
