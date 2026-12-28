//! 界面代码里不需要人判断就知道错的写法。

use std::path::Path;

fn sources(dir: &Path, found: &mut Vec<(String, String)>) {
    for path in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|x| x == "ts" || x == "tsx") {
            found.push((path.display().to_string(), std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// 对话框插件把 window.confirm 换成了异步的：当条件用永远成立，没等人回答就把事做了。要用 ui/src/confirm.ts。
#[test]
fn nothing_asks_with_the_browser_confirm() {
    let mut all = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/src"), &mut all);
    assert!(all.len() > 10, "没读到界面代码");
    let wrong: Vec<String> = all
        .iter()
        .flat_map(|(path, text)| text.lines().enumerate().filter(|(_, l)| !l.trim_start().starts_with("//") && (l.contains("window.confirm") || l.contains("globalThis.confirm"))).map(move |(n, _)| format!("{path}:{}", n + 1)))
        .collect();
    assert!(wrong.is_empty(), "改用 ui/src/confirm.ts 的 ifConfirmed：\n{}", wrong.join("\n"));
}
