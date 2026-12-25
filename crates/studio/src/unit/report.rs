//! 读测试结果：JUnit XML 报告（大多数框架都能出），或按正则从输出里认。用 python 解析，和别处数测试数一样。

use super::manifest::Reading;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Seen {
    #[serde(default)]
    pub group: String,
    pub name: String,
    /// passed | failed | skipped | flaky
    pub result: String,
    #[serde(default)]
    pub ms: u64,
    #[serde(default)]
    pub message: String,
}

const XML: &str = r#"
import json, sys, xml.etree.ElementTree as E
out = []
for path in sys.argv[1:]:
    for c in E.parse(path).getroot().iter('testcase'):
        kinds = {k.tag: k for k in c}
        bad = next((kinds[t] for t in ('failure', 'error') if t in kinds), None)
        flaky = next((kinds[t] for t in ('flakyFailure', 'flakyError') if t in kinds), None)
        why = bad if bad is not None else flaky
        text = '' if why is None else ((why.get('message') or '') + '\n' + (why.text or '')).strip()
        result = 'failed' if bad is not None else 'flaky' if flaky is not None else 'skipped' if 'skipped' in kinds else 'passed'
        try: ms = int(float((c.get('time') or '0').replace(',', '')) * 1000)
        except ValueError: ms = 0
        out.append(dict(group=c.get('classname') or '', name=c.get('name') or '', result=result, ms=ms, message=text[:4000]))
json.dump(out, sys.stdout)
"#;

const TEXT: &str = r#"
import json, re, sys
rule = json.load(open(sys.argv[1], encoding='utf-8')); text = open(sys.argv[2], encoding='utf-8').read()
out = []
for m in re.finditer(rule['pattern'], text, re.M):
    g = m.groupdict()
    r = g.get('result')
    result = 'listed' if r is None else 'passed' if r in rule.get('passed', []) else 'skipped' if r in rule.get('skipped', []) else 'failed'
    out.append(dict(group=g.get('group') or '', name=g.get('name') or '', result=result))
json.dump(out, sys.stdout)
"#;

async fn python(code: &str, args: &[PathBuf]) -> Result<Vec<Seen>> {
    let out = tokio::process::Command::new("python3").args(["-I", "-B", "-c", code]).args(args).output().await.context("无法运行 python3")?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        bail!("读不出测试结果：{}", why.lines().last().unwrap_or_default());
    }
    serde_json::from_slice(&out.stdout).context("读不出测试结果")
}

/// 现有的报告和写入时间。运行前记一次，之后只认新写的：不能把上次的结果当成这次的。
pub type Before = HashMap<PathBuf, SystemTime>;

/// `path` 是报告目录，或单个文件。
pub fn existing(path: &Path) -> Before {
    let files: Vec<PathBuf> = if path.is_file() { vec![path.to_path_buf()] } else { std::fs::read_dir(path).map(|d| d.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "xml")).collect()).unwrap_or_default() };
    files.into_iter().filter_map(|p| Some((p.clone(), p.metadata().ok()?.modified().ok()?))).collect()
}

/// 运行之后新写的报告里的结果。
pub async fn junit(path: &Path, before: &Before) -> Result<Vec<Seen>> {
    let fresh: Vec<PathBuf> = existing(path).into_iter().filter(|(p, t)| before.get(p) != Some(t)).map(|(p, _)| p).collect();
    if fresh.is_empty() { Ok(Vec::new()) } else { python(XML, &fresh).await }
}

/// 按正则从输出里认；用来列出测试时没有 result 组。
pub async fn text(reading: &Reading, output: &str) -> Result<Vec<Seen>> {
    let at = |ext: &str| std::env::temp_dir().join(format!("crewforge-{}.{ext}", uuid::Uuid::new_v4()));
    let (rule, body) = (at("json"), at("txt"));
    std::fs::write(&rule, serde_json::to_string(reading)?)?;
    std::fs::write(&body, output)?;
    let found = python(TEXT, &[rule.clone(), body.clone()]).await;
    let _ = std::fs::remove_file(&rule);
    let _ = std::fs::remove_file(&body);
    found
}

/// 去掉参数和第几次：`put(Path)`、`many(String)[2]` → put、many
pub fn base(name: &str) -> &str {
    name.split(['(', '[', '{']).next().unwrap_or(name).trim()
}
