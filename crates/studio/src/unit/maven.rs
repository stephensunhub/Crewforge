//! Maven（JUnit 5 + surefire）的内置配方。

use super::manifest::{Suite, class_of};
use super::{Batch, Job, Listed};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const TESTS: &str = "src/test/java";

/// 有测试目录的模块；单模块项目是空字符串。
pub fn modules(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut todo = vec![String::new()];
    while let Some(m) = todo.pop() {
        let here = dir.join(&m);
        let Ok(pom) = std::fs::read_to_string(here.join("pom.xml")) else { continue };
        for child in between(&pom, "<module>", "</module>") {
            todo.push(if m.is_empty() { child } else { format!("{m}/{child}") });
        }
        if here.join(TESTS).is_dir() {
            found.push(m);
        }
    }
    found.sort();
    found
}

fn between(text: &str, open: &str, close: &str) -> Vec<String> {
    text.split(open).skip(1).filter_map(|t| t.split_once(close)).map(|(v, _)| v.trim().to_string()).filter(|v| !v.is_empty() && !v.contains("..")).collect()
}

/// 每个模块用到的同项目模块（含自己，一层层算下去）：它们改了，结果也算过时。
pub fn depends(dir: &Path, modules: &[String]) -> BTreeMap<String, BTreeSet<String>> {
    let name = |m: &str| m.rsplit('/').next().unwrap_or(m).to_string();
    let direct: BTreeMap<&String, Vec<&String>> = modules
        .iter()
        .map(|m| {
            let pom = std::fs::read_to_string(dir.join(m).join("pom.xml")).unwrap_or_default();
            let used = between(&pom, "<artifactId>", "</artifactId>");
            (m, modules.iter().filter(|o| *o != m && !o.is_empty() && used.contains(&name(o))).collect())
        })
        .collect();
    modules
        .iter()
        .map(|m| {
            let mut all = BTreeSet::from([m.clone()]);
            let mut todo = vec![m];
            while let Some(next) = todo.pop() {
                for d in &direct[next] {
                    if all.insert((*d).clone()) {
                        todo.push(d);
                    }
                }
            }
            (m.clone(), all)
        })
        .collect()
}

pub fn list(dir: &Path) -> Vec<Listed> {
    let mut found = Vec::new();
    for module in modules(dir) {
        let mut files = Vec::new();
        java_files(&dir.join(&module).join(TESTS), &mut files);
        files.sort();
        for file in files {
            let Ok(text) = std::fs::read_to_string(&file) else { continue };
            let Some(class) = file.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            // surefire 默认只认这几种类名；基准测试、集成测试（*IT）不在里面
            if !(class.starts_with("Test") || class.ends_with("Test") || class.ends_with("Tests") || class.ends_with("TestCase")) {
                continue;
            }
            let (package, is_abstract, inherits, tests) = scan(&text, &class);
            // 自己没有测试、也没有继承的不是测试类；继承来的跑过才知道有哪些
            if is_abstract || (tests.is_empty() && !inherits) {
                continue;
            }
            let group = if package.is_empty() { class } else { format!("{package}.{class}") };
            found.push(Listed { module: module.clone(), group, tests });
        }
    }
    found
}

fn java_files(dir: &Path, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for path in entries.filter_map(|e| Some(e.ok()?.path())) {
        if path.is_dir() {
            java_files(&path, found);
        } else if path.extension().is_some_and(|x| x == "java") {
            found.push(path);
        }
    }
}

/// 包名、是不是抽象类、有没有父类、测试方法名。不是完整的 Java 解析：去掉注释后按行找注解后面的方法。
fn scan(text: &str, class: &str) -> (String, bool, bool, Vec<String>) {
    const MARKS: [&str; 5] = ["@Test", "@ParameterizedTest", "@RepeatedTest", "@TestFactory", "@TestTemplate"];
    let (mut package, mut is_abstract, mut inherits, mut tests) = (String::new(), false, false, Vec::new());
    let (mut in_comment, mut marked) = (false, false);
    let mut in_text = false;
    for raw in text.lines() {
        // 文本块（"""）里的内容不是代码
        let quotes = raw.matches("\"\"\"").count();
        if in_text {
            in_text = quotes % 2 == 0;
            continue;
        }
        in_text = quotes % 2 == 1;
        let mut line = String::new();
        let mut rest = raw;
        loop {
            if in_comment {
                let Some((_, after)) = rest.split_once("*/") else { break };
                in_comment = false;
                rest = after;
            }
            match rest.split_once("/*") {
                Some((before, after)) => {
                    line.push_str(before);
                    in_comment = true;
                    rest = after;
                }
                None => {
                    line.push_str(rest);
                    break;
                }
            }
        }
        let line = line.trim();
        if line.starts_with("//") || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix("package ") {
            package = name.trim_end_matches(';').trim().to_string();
        }
        if let Some((before, after)) = line.split_once(&format!("class {class}")) {
            is_abstract = before.split_whitespace().any(|w| w == "abstract");
            inherits = after.split('{').next().is_some_and(|h| h.split_whitespace().any(|w| w == "extends"));
        }
        if MARKS.iter().any(|m| line.strip_prefix(m).is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric()))) {
            marked = true;
        }
        // 注解可能和方法同一行，也可能隔着别的注解
        if marked {
            let code = line.split("//").next().unwrap_or(line);
            if let Some(name) = method(code) {
                tests.push(name);
                marked = false;
            }
        }
    }
    (package, is_abstract, inherits, tests)
}

/// `void 名字(`、`Stream<DynamicTest> 名字(` 里的名字；注解的括号不算。
fn method(line: &str) -> Option<String> {
    let mut rest = line;
    while let Some(after) = rest.trim_start().strip_prefix('@') {
        let word = after.find(|c: char| !(c.is_alphanumeric() || c == '.' || c == '_')).unwrap_or(after.len());
        rest = after[word..].trim_start();
        if let Some(args) = rest.strip_prefix('(') {
            let mut depth = 1;
            let end = args.char_indices().find(|(_, c)| {
                depth += match c { '(' => 1, ')' => -1, _ => 0 };
                depth == 0
            })?;
            rest = &args[end.0 + 1..];
        }
    }
    let (head, _) = rest.split_once('(')?;
    let mut words = head.split_whitespace().rev();
    let name = words.next()?;
    let is_name = name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    (is_name && words.next().is_some()).then(|| name.to_string())
}

/// 跑哪几次。登记了重跑的类单独跑，不让重跑影响别的测试。
pub fn batches(suite: &Suite, dir: &Path, listed: &[Listed], job: &Job) -> Vec<Batch> {
    // 整个模块：登记过整个不跑的类去掉；指名的照跑
    let whole = |c: &str| suite.exclude.iter().any(|e| !e.contains('#') && class_of(e) == class_of(c));
    let of_module: Vec<(String, Vec<String>)>;
    let classes = if job.groups.is_empty() {
        of_module = listed.iter().filter(|l| l.module == job.module && !whole(&l.group)).map(|l| (l.group.clone(), Vec::new())).collect();
        &of_module
    } else {
        &job.groups
    };
    let batch = |classes: &[&(String, Vec<String>)], retry: Option<u32>| {
        let mut select: Vec<String> = classes.iter().map(|(c, names)| if names.is_empty() { c.clone() } else { format!("{c}#{}", names.join("+")) }).collect();
        // 指名要跑的那条照跑；跑整个文件时去掉登记过的
        select.extend(suite.exclude.iter().filter(|e| e.contains('#') && classes.iter().any(|(c, names)| names.is_empty() && class_of(c) == class_of(e))).map(|e| format!("!{e}")));
        let mut argv = if !suite.program.is_empty() { suite.program.clone() } else { vec![if dir.join("mvnw").is_file() { "./mvnw" } else { "mvn" }.to_string()] };
        argv.push("-B".into());
        argv.extend(suite.args.iter().cloned());
        argv.push("test".into());
        if !job.module.is_empty() {
            argv.extend(["-pl".into(), job.module.clone(), "-am".into()]);
        }
        argv.push(format!("-Dtest={}", select.join(",")));
        argv.push("-Dsurefire.failIfNoSpecifiedTests=false".into());
        if let Some(n) = retry {
            argv.push(format!("-Dsurefire.rerunFailingTestsCount={n}"));
        }
        Batch { argv }
    };
    let (again, plain): (Vec<_>, Vec<_>) = classes.iter().partition(|(c, _)| suite.retry.contains_key(class_of(c)));
    let mut found = Vec::new();
    if !plain.is_empty() {
        found.push(batch(&plain, None));
    }
    for class in again {
        found.push(batch(&[class], suite.retry.get(class_of(&class.0)).copied()));
    }
    found
}

pub fn reports(dir: &Path, module: &str) -> PathBuf {
    dir.join(module).join("target/surefire-reports")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_methods_are_found_without_running() {
        let java = r#"package men.demo;

/** 说明里提到 {@code @Test void 不算()} */
class RefundTest extends Base {
    @Test
    void within() { }

    // @Test void commented() {}
    @Test @DisplayName("超期（不退）") void late() throws Exception {
    }

    /* @Test
    void old() {} */
    @ParameterizedTest
    @ValueSource(strings = {"a(", "b)"})
    void many(String s) {
        helper(s);
    }

    @TestFactory
    Stream<DynamicTest> dynamic() { return null; }

    @TestInstance(PER_CLASS)
    void helper(String s) {
        String t = """
            @Test
            void inText() {
            """;
    }
}
"#;
        let (package, is_abstract, inherits, tests) = scan(java, "RefundTest");
        assert_eq!((package.as_str(), is_abstract, inherits), ("men.demo", false, true));
        assert_eq!(tests, ["within", "late", "many", "dynamic"]);
        assert!(scan("abstract class ATest {\n@Test void a(){}\n}", "ATest").1);
    }
}
