//! 要提出人定的事：写在需求的设计文件的“待提出人决定”一节，有编号、选项、推荐和影响，定了之后由系统把结果写回去。
//! 角色只能提，不能替人写“决定”；没定完不能往下走。见 docs/design-decisions.md。
//!
//! ```markdown
//! ## 待提出人决定
//!
//! ### D1 订单状态按哪边的文字写
//! - 问题：用例写“已撤销”，页面显示“取消”。
//! - 选项A：按页面文字改用例（推荐）
//! - 选项B：用例不变，页面文字记成 bug
//! - 影响：用例（现货交易的撤单）
//! - 决定：选项A：按页面文字改用例（提出人，2026-12-25）
//!
//! ### 默认做法
//! - 编号沿用原编号的数字
//! - 决定：同意（提出人，2026-12-25）
//! ```

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const HEADING: &str = "## 待提出人决定";
const DEFAULTS: &str = "默认做法";
/// 角色中途发现新的要定的事时，回复第一行的开头；后面按上面的格式列
pub const RAISE: &str = "要提出人决定：";
const RECOMMENDED: &str = "（推荐）";
const DECIDED: &str = "决定";
const DONE: &str = "落实";
const AFFECTS: [&str; 4] = ["用例", "设计", "任务", "不用改"];

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Choice {
    /// A、B、C
    pub key: String,
    pub text: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Item {
    /// D1、D2
    pub id: String,
    pub title: String,
    pub question: String,
    pub choices: Vec<Choice>,
    pub affects: String,
    /// 定的结果；空是还没定
    pub decided: String,
    /// 改在哪里；由系统核对过才写，空是还没落实（只有影响用例的要写）
    pub done: String,
}

impl Item {
    /// 影响里写了这一类。
    pub fn touches(&self, what: &str) -> bool {
        self.affects.contains(what)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Decisions {
    pub items: Vec<Item>,
    /// 小事：不逐条问，一起确认
    pub defaults: Vec<String>,
    /// 对“默认做法”的答复；空是还没确认
    pub defaults_decided: String,
}

impl Decisions {
    /// 还有没定的。
    pub fn pending(&self) -> bool {
        self.items.iter().any(|i| i.decided.is_empty()) || (!self.defaults.is_empty() && self.defaults_decided.is_empty())
    }

    /// 定了、影响用例、还没落实的编号。
    pub fn unsettled(&self) -> Vec<String> {
        self.items.iter().filter(|i| !i.decided.is_empty() && i.touches("用例") && i.done.is_empty()).map(|i| i.id.clone()).collect()
    }

    /// 定过的编号。
    pub fn decided(&self) -> Vec<String> {
        self.items.iter().filter(|i| !i.decided.is_empty()).map(|i| i.id.clone()).collect()
    }

    /// 已经定了的，写进给角色的话里；一条都没有是空。
    pub fn told(&self) -> String {
        let mut lines: Vec<String> = self.items.iter().filter(|i| !i.decided.is_empty()).map(|i| format!("- {} {}（影响：{}）。问题：{} 决定：{}", i.id, i.title, i.affects, i.question, i.decided)).collect();
        if !self.defaults.is_empty() && !self.defaults_decided.is_empty() {
            lines.push(format!("- 默认做法：{}。提出人的答复：{}", self.defaults.join("；"), self.defaults_decided));
        }
        lines.join("\n")
    }
}

/// 人对一条的答复：选了哪项、自己写了什么，至少有一个。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub choice: String,
    #[serde(default)]
    pub text: String,
}

/// 告诉角色怎么写的格式说明。
pub fn format_rule() -> String {
    format!(
        "每件事写成一小节，标题 `### D1 一句话说清要定什么`（编号从 D1 往后），下面每行一项：\n\
         `- 问题：现在是什么情况、为什么要定`\n\
         `- 选项A：具体怎么做{RECOMMENDED}`\n\
         `- 选项B：另一种做法`（至少两个选项，只给一个标{RECOMMENDED}，推荐要有依据）\n\
         `- 影响：用例`（写会影响哪些：用例、设计、任务，都不影响写“不用改”；后面可以括号说明是哪块业务，用例还没写出来时不要编编号）\n\
         不用提出人选的小事（编号、排版、保留哪些历史记录等）不要写成 D，统一放在一小节 `### {DEFAULTS}`，每行一条 `- 做法`。\n\
         你已经替提出人定下的，只要他可能想改，也按这个格式列出来，不要另起一节写“替提出人定下的”。\n\
         不要写“决定”和“落实”这两行，那是系统写的；已经定过的不改、不删、不再问一遍。"
    )
}

/// 这一节在全文里的行范围（不含标题行）；没有是 None。
fn span(lines: &[&str]) -> Option<(usize, usize)> {
    let start = lines.iter().position(|l| l.trim_end() == HEADING)? + 1;
    let end = lines[start..].iter().position(|l| l.starts_with("# ") || l.starts_with("## ")).map_or(lines.len(), |n| start + n);
    Some((start, end))
}

/// `- 名称：内容`；冒号中英文都认。
fn field(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.strip_prefix("- ")?.split_once(['：', ':'])?;
    Some((name.trim(), value.trim()))
}

/// 小节的标题和它的行范围（不含标题行）。
fn blocks(lines: &[&str], (start, end): (usize, usize)) -> Vec<(String, usize, usize)> {
    let heads: Vec<usize> = (start..end).filter(|i| lines[*i].starts_with("### ")).collect();
    heads.iter().enumerate().map(|(n, at)| (lines[*at][4..].trim().to_string(), at + 1, heads.get(n + 1).copied().unwrap_or(end))).collect()
}

fn id_of(title: &str) -> Option<(&str, &str)> {
    let (id, rest) = title.split_once(|c: char| c.is_whitespace() || c == '：' || c == ':').unwrap_or((title, ""));
    let digits = id.strip_prefix('D')?;
    (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())).then_some((id, rest.trim()))
}

/// 读出这一节，同时返回格式上的问题（给写它的角色改）。没有这一节就是没有要定的。
pub fn parse(text: &str) -> (Decisions, Vec<String>) {
    let lines: Vec<&str> = text.lines().collect();
    let mut problems: Vec<String> = Vec::new();
    // 另起一节列要人定的，系统认不出来，等于没问
    for line in lines.iter().filter(|l| l.starts_with('#') && l.trim_end() != HEADING) {
        if ["待提出人", "由提出人定", "提出人决定", "要提出人定", "替提出人", "替你定"].iter().any(|w| line.contains(w)) {
            problems.push(format!("“{}”：要提出人定的事、替他定下的事都写进“{HEADING}”一节（小事放进“默认做法”），不要另起一节", line.trim_start_matches('#').trim()));
        }
    }
    let Some(range) = span(&lines) else { return (Decisions::default(), problems) };
    let mut found = Decisions::default();
    let first = (range.0..range.1).find(|i| lines[*i].starts_with("### ")).unwrap_or(range.1);
    if lines[range.0..first].iter().any(|l| l.trim_start().starts_with("- ")) {
        problems.push("“待提出人决定”里有没写进小节的条目：要选的写成 `### D1 标题`，小事放进 `### 默认做法`".into());
    }
    for (title, from, to) in blocks(&lines, range) {
        if title == DEFAULTS {
            for line in lines[from..to].iter().filter_map(|l| l.strip_prefix("- ")) {
                match field(&format!("- {line}")) {
                    Some((DECIDED, value)) => found.defaults_decided = value.into(),
                    _ => found.defaults.push(line.trim().into()),
                }
            }
            continue;
        }
        let Some((id, name)) = id_of(&title) else {
            problems.push(format!("小节“{title}”认不出来：标题要写成 `### D1 标题` 或 `### {DEFAULTS}`"));
            continue;
        };
        // 一项可以折行，接在上一项后面
        let mut fields: Vec<(String, String)> = Vec::new();
        for line in &lines[from..to] {
            match (field(line), fields.last_mut()) {
                (Some((k, v)), _) => fields.push((k.into(), v.into())),
                (None, Some((_, value))) if !line.trim().is_empty() => {
                    value.push(' ');
                    value.push_str(line.trim());
                }
                _ => {}
            }
        }
        let mut item = Item { id: id.into(), title: name.into(), ..Default::default() };
        for (key, value) in fields {
            match key.as_str() {
                "问题" => item.question = value,
                "影响" => item.affects = value,
                DECIDED => item.decided = value,
                DONE => item.done = value,
                _ => {
                    if let Some(letter) = key.strip_prefix("选项") {
                        item.choices.push(Choice { key: letter.trim().into(), recommended: value.contains(RECOMMENDED), text: value.replace(RECOMMENDED, "").trim().into() });
                    }
                }
            }
        }
        let mut wrong = |what: &str| problems.push(format!("{id}：{what}"));
        if item.title.is_empty() {
            wrong("标题没写要定什么");
        }
        if item.question.is_empty() {
            wrong("缺“问题”");
        }
        if item.choices.len() < 2 || item.choices.iter().any(|c| c.key.is_empty() || c.text.is_empty()) {
            wrong("要有至少两个选项，写成“- 选项A：…”“- 选项B：…”");
        }
        if item.choices.iter().filter(|c| c.recommended).count() != 1 {
            wrong("要有且只有一个选项标“（推荐）”");
        }
        if !AFFECTS.iter().any(|a| item.affects.contains(a)) {
            wrong("“影响”要写用例、设计、任务，或“不用改”");
        }
        if found.items.iter().any(|i| i.id == item.id) {
            wrong("编号重复");
        }
        found.items.push(item);
    }
    (found, problems)
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn join(lines: Vec<String>) -> String {
    lines.join("\n").trim_end().to_string() + "\n"
}

/// 在一个小节的末尾写上（或换掉、去掉）`- 名称：` 那一行。
fn set_line(text: &str, title_is: impl Fn(&str) -> bool, name: &str, value: Option<&str>) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let Some(range) = span(&lines) else { return text.into() };
    let Some((_, from, to)) = blocks(&lines, range).into_iter().find(|(t, _, _)| title_is(t)) else { return text.into() };
    let mut body: Vec<String> = lines[from..to].iter().filter(|l| !matches!(field(l), Some((k, _)) if k == name)).map(|l| l.to_string()).collect();
    if let Some(value) = value {
        let at = body.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |n| n + 1);
        body.insert(at, format!("- {name}：{value}"));
    }
    join(lines[..from].iter().map(|l| l.to_string()).chain(body).chain(lines[to..].iter().map(|l| l.to_string())).collect())
}

/// 把人的答复写进去。没定的每条都要有答复，已经定过的不能再改。返回新的全文和这次定的编号。
pub fn decide(text: &str, answers: &BTreeMap<String, Answer>, defaults: &str, today: &str) -> Result<(String, Vec<String>)> {
    let (found, _) = parse(text);
    let by = format!("（提出人，{today}）");
    let mut out = text.to_string();
    let mut made = Vec::new();
    for item in found.items.iter().filter(|i| i.decided.is_empty()) {
        let answer = answers.get(&item.id).cloned().unwrap_or_default();
        let own = one_line(&answer.text);
        let picked = item.choices.iter().find(|c| c.key == answer.choice);
        let value = match (picked, own.is_empty()) {
            (Some(c), true) => format!("选项{}：{}", c.key, c.text),
            (Some(c), false) => format!("选项{}：{}；提出人补充：{own}", c.key, c.text),
            (None, false) => own,
            (None, true) => bail!("{} 还没定：{}", item.id, item.title),
        };
        out = set_line(&out, |t| id_of(t).is_some_and(|(id, _)| id == item.id), DECIDED, Some(&format!("{value}{by}")));
        made.push(item.id.clone());
    }
    if !found.defaults.is_empty() && found.defaults_decided.is_empty() {
        let own = one_line(defaults);
        let value = if own.is_empty() { "同意".to_string() } else { own };
        out = set_line(&out, |t| t == DEFAULTS, DECIDED, Some(&format!("{value}{by}")));
        made.push(DEFAULTS.into());
    }
    Ok((out, made))
}

/// 角色改过设计之后，保住人定过的：改了、删了的恢复原样，角色自己写的“决定”去掉。没有要恢复的返回 None。
pub fn protect(before: &str, after: &str) -> Option<String> {
    let ((old, _), (new, _)) = (parse(before), parse(after));
    let mut out = after.to_string();
    for item in old.items.iter().filter(|i| !i.decided.is_empty()) {
        match new.items.iter().find(|i| i.id == item.id) {
            // 整条都要原样：改了问题或选项，“选项A”的意思就变了
            Some(now) if now == item => {}
            Some(_) => out = replace_block(&out, &item.id, &block_of(before, &item.id)),
            None => out = insert(&out, &block_of(before, &item.id)),
        }
    }
    for item in new.items.iter().filter(|i| !i.decided.is_empty() || !i.done.is_empty()) {
        if !old.items.iter().any(|o| o.id == item.id && !o.decided.is_empty()) {
            for name in [DECIDED, DONE] {
                out = set_line(&out, |t| id_of(t).is_some_and(|(id, _)| id == item.id), name, None);
            }
        }
    }
    // 默认做法加了新的就要重新确认；没变的保留答复
    let kept = (old.defaults == new.defaults && !old.defaults_decided.is_empty()).then_some(old.defaults_decided.as_str());
    if new.defaults_decided != kept.unwrap_or_default() {
        out = set_line(&out, |t| t == DEFAULTS, DECIDED, kept);
    }
    (parse(&out).0 != new).then_some(out)
}

fn block_of(text: &str, id: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let found = span(&lines).and_then(|range| blocks(&lines, range).into_iter().find(|(t, _, _)| id_of(t).is_some_and(|(i, _)| i == id)));
    found.map(|(_, from, to)| lines[from - 1..to].join("\n").trim_end().to_string()).unwrap_or_default()
}

fn replace_block(text: &str, id: &str, block: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let Some((_, from, to)) = span(&lines).and_then(|range| blocks(&lines, range).into_iter().find(|(t, _, _)| id_of(t).is_some_and(|(i, _)| i == id))) else { return text.into() };
    join(lines[..from - 1].iter().map(|l| l.to_string()).chain([block.to_string(), String::new()]).chain(lines[to..].iter().map(|l| l.to_string())).collect())
}

/// 把一段小节加到这一节末尾；没有这一节就在文件末尾新建。
fn insert(text: &str, block: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    match span(&lines) {
        Some((_, end)) => {
            let head = lines[..end].join("\n").trim_end().to_string();
            let tail = lines[end..].join("\n");
            format!("{head}\n\n{block}\n{}", if tail.is_empty() { String::new() } else { format!("\n{}\n", tail.trim_end()) })
        }
        None => format!("{}\n\n{HEADING}\n\n{block}\n", text.trim_end()),
    }
}

/// 角色回复里提的要定的事：不是这种回复返回 None；格式不对返回问题。
pub fn raised(reply: &str) -> Option<std::result::Result<Decisions, Vec<String>>> {
    let rest = reply.trim_start().strip_prefix(RAISE)?;
    // 当成设计里的那一节来认；回复里自己写了节标题的也行
    let body: Vec<&str> = rest.lines().filter(|l| l.trim() != HEADING).collect();
    let (mut found, mut problems) = parse(&format!("{HEADING}\n\n{}", body.join("\n")));
    found.items.iter_mut().for_each(|i| {
        i.decided.clear();
        i.done.clear();
    });
    found.defaults_decided.clear();
    if found.items.is_empty() && problems.is_empty() {
        problems.push("没有列出要定的事（只有小事就不用停下来问，自己定）".into());
    }
    Some(if problems.is_empty() { Ok(found) } else { Err(problems) })
}

/// 把提出来的加进设计，编号接着已有的往后排。
pub fn add(text: &str, more: &Decisions) -> String {
    let have = parse(text).0;
    let mut next = have.items.iter().filter_map(|i| i.id[1..].parse::<u32>().ok()).max().unwrap_or(0);
    let mut out = text.to_string();
    for item in &more.items {
        next += 1;
        let choices: Vec<String> = item.choices.iter().map(|c| format!("- 选项{}：{}{}", c.key, c.text, if c.recommended { RECOMMENDED } else { "" })).collect();
        out = insert(&out, &format!("### D{next} {}\n- 问题：{}\n{}\n- 影响：{}", item.title, item.question, choices.join("\n"), item.affects));
    }
    out
}

/// 记下一条落实在哪里（系统核对过之后）。
pub fn settled(text: &str, id: &str, done: &str) -> String {
    set_line(text, |t| id_of(t).is_some_and(|(i, _)| i == id), DONE, Some(&one_line(done)))
}

/// 回复里写某一条的那些行：`D1 已改：…`。前面的列表符号、加粗、反引号不算。
fn lines_about(reply: &str) -> impl Iterator<Item = (String, String)> + '_ {
    reply.lines().filter_map(|line| {
        let line = line.replace(['*', '`'], "");
        let line = line.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '#' | '|' | '•')).to_string();
        let digits = line.strip_prefix('D')?.chars().take_while(|c| c.is_ascii_digit()).count();
        let (id, rest) = line.split_at(1 + digits);
        (digits > 0).then(|| (id.to_string(), rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '：' | ':' | '|')).trim().to_string()))
    })
}

/// 测试对一条决定的回报。
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    /// 改在哪几条用例、哪个用例文件（文件开头的公共说明）
    Changed(Vec<String>),
    /// 不用改用例，和原因
    Same(String),
}

/// 测试怎么回报，见 [`reports`]。
pub fn report_rule(ids: &[String]) -> String {
    format!(
        "回复里给 {} 每条单独写一行，两种写法选一种：`D1 已改：C-功能-001、C-功能-002`（改在哪几条用例，全部列出；改的是用例文件开头的公共说明就写文件名，如 `功能.md`），\
         或 `D1 不用改：原因`（用例本来就符合）。系统会核对列出的地方确实改过。",
        ids.join("、")
    )
}

pub fn reports(reply: &str) -> BTreeMap<String, Report> {
    let mut found = BTreeMap::new();
    for (id, rest) in lines_about(reply) {
        if let Some(what) = rest.strip_prefix("已改") {
            let mut places = crate::flow::case_refs(what);
            places.extend(what.split(|c: char| c.is_whitespace() || matches!(c, '、' | '，' | ',' | '；' | '：' | ':' | '（' | '）')).filter(|w| w.ends_with(".md")).map(|w| w.rsplit('/').next().unwrap_or(w).to_string()));
            found.insert(id, Report::Changed(places));
        } else if let Some(why) = rest.strip_prefix("不用改") {
            found.insert(id, Report::Same(why.trim_start_matches(['：', ':', ' ']).trim().to_string()));
        }
    }
    found
}

/// 核对时每个角色怎么逐条写结论，见 [`verdicts`]。
pub fn verdict_rule(ids: &[String]) -> String {
    format!(
        "提出人定过的 {} 逐条核对：对照设计里“决定”的原文，看用例、设计、任务里写的是不是这个意思，有没有漏改的地方。“落实”那一行只说明改过哪里，不代表改对了，要自己看。\
         每条单独写一行：`D1 已落实`，或 `D1 没落实：哪里不对`。一条都不能漏；有没落实的，第一行就写“有问题”。",
        ids.join("、")
    )
}

/// 每条的结论；没写的不在里面。同一条写了两次又不一致的，按没落实算。
pub fn verdicts(reply: &str) -> BTreeMap<String, bool> {
    let mut found: BTreeMap<String, bool> = BTreeMap::new();
    for (id, rest) in lines_about(reply) {
        let ok = rest.starts_with("已落实");
        if ok || rest.starts_with("没落实") || rest.starts_with("未落实") {
            found.entry(id).and_modify(|old| *old &= ok).or_insert(ok);
        }
    }
    found
}

/// 用例里不该留下的“还没定”字样。以前的修订记录（日期开头的表格行）是历史，原样保留，不算。
pub fn leftover(line: &str) -> bool {
    let first = line.trim_start().trim_start_matches('|').trim_start().as_bytes();
    if line.trim_start().starts_with('|') && first.len() >= 10 && first[..4].iter().all(u8::is_ascii_digit) && first[4] == b'-' && first[7] == b'-' {
        return false;
    }
    ["待提出人定", "待提出人决定", "待提出人确认", "待你决定", "待你定"].iter().any(|w| line.contains(w))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "### D1 状态文字\n- 问题：两边不一样，\n  页面写“取消”\n- 选项A：按页面写（推荐）\n- 选项B：用例不变\n- 影响：用例（撤单）\n";

    fn design(body: &str) -> String {
        format!("# 退款\n\n正文\n\n{HEADING}\n\n{body}\n## 怎么验证\n\n手工\n")
    }

    fn answer(choice: &str, text: &str) -> Answer {
        Answer { choice: choice.into(), text: text.into() }
    }

    #[test]
    fn reads_choices_and_says_what_is_wrong() {
        let (found, problems) = parse(&design(&format!("{ONE}\n### 默认做法\n- 编号沿用\n- 说明：照旧\n")));
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(found.items[0].question, "两边不一样， 页面写“取消”");
        assert_eq!(found.items[0].choices.iter().map(|c| (c.key.as_str(), c.text.as_str(), c.recommended)).collect::<Vec<_>>(), [("A", "按页面写", true), ("B", "用例不变", false)]);
        assert_eq!(found.defaults, ["编号沿用", "说明：照旧"]);
        assert!(found.pending() && found.told().is_empty());
        assert_eq!(parse("# 退款\n\n正文\n"), (Decisions::default(), vec![]), "没有这一节就是没有要定的");

        let wrong = |body: &str| parse(&design(body)).1.join("\n");
        assert!(wrong("- D1 随手列的\n").contains("没写进小节"));
        assert!(wrong("### D1 只有标题\n").contains("缺“问题”"));
        assert!(wrong(&ONE.replace("（推荐）", "")).contains("只有一个选项标"));
        assert!(wrong(&ONE.replace("- 选项B：用例不变\n", "")).contains("至少两个选项"));
        assert!(wrong(&ONE.replace("用例（撤单）", "不好说")).contains("影响"));
        assert!(wrong(&format!("{ONE}{ONE}")).contains("编号重复"));
        assert!(parse("# 退款\n\n## 和代码不一致的地方（由提出人定）\n").1.join("").contains("不要另起一节"), "真实项目里就是这样漏掉的");
        assert!(parse("# 退款\n\n## 替提出人定下的，可以改\n\n1. 超过算正常\n").1.join("").contains("不要另起一节"), "替人定了不能不问");
    }

    #[test]
    fn answers_are_written_back_and_everything_must_be_answered() {
        let text = design(&format!("{ONE}\n### D2 找不到用户怎么办\n- 问题：没有\n- 选项A：记没测（推荐）\n- 选项B：新建\n- 影响：不用改\n\n### 默认做法\n- 编号沿用\n"));
        let some = BTreeMap::from([("D1".to_string(), answer("A", ""))]);
        assert!(decide(&text, &some, "", "2026-12-25").unwrap_err().to_string().contains("D2 还没定"));
        let all = BTreeMap::from([("D1".to_string(), answer("A", "")), ("D2".to_string(), answer("", "先在本地找\n再说"))]);
        let (out, made) = decide(&text, &all, "", "2026-12-25").unwrap();
        assert_eq!(made, ["D1", "D2", "默认做法"]);
        let (found, problems) = parse(&out);
        assert!(problems.is_empty() && !found.pending());
        assert_eq!(found.items[0].decided, "选项A：按页面写（提出人，2026-12-25）");
        assert_eq!(found.items[1].decided, "先在本地找 再说（提出人，2026-12-25）");
        assert_eq!(found.defaults_decided, "同意（提出人，2026-12-25）");
        assert!(out.contains("## 怎么验证\n\n手工\n") && out.starts_with("# 退款\n\n正文\n"), "别的内容不动：{out}");
        assert!(found.told().contains("D1 状态文字") && found.told().contains("编号沿用"));
        let (again, made) = decide(&out, &BTreeMap::from([("D1".to_string(), answer("B", ""))]), "", "2026-12-26").unwrap();
        assert!(made.is_empty() && parse(&again).0 == found, "定过的不能再改");
    }

    #[test]
    fn roles_cannot_change_or_make_decisions() {
        let (before, _) = decide(&design(ONE), &BTreeMap::from([("D1".to_string(), answer("B", ""))]), "", "2026-12-25").unwrap();
        let decided = parse(&before).0;
        assert_eq!(protect(&before, &before), None);
        assert_eq!(protect(&before, &before.replace("正文", "改了正文")), None, "别处随便改");
        for bad in [before.replace("决定：选项B", "决定：选项A"), before.replace("- 选项B：用例不变", "- 选项B：别的意思"), design(""), "# 退款\n".to_string()] {
            let fixed = protect(&before, &bad).expect("要恢复");
            assert_eq!(parse(&fixed).0, decided, "{fixed}");
        }
        // 自己替人定的去掉，变回没定
        let forged = add(&before, &parse(&design(ONE)).0).replace("- 影响：用例（撤单）\n\n## 怎么验证", "- 影响：用例（撤单）\n- 决定：选项A（提出人，2026-12-25）\n\n## 怎么验证");
        assert!(!parse(&forged).0.pending());
        let fixed = parse(&protect(&before, &forged).unwrap()).0;
        assert!(fixed.items[0].decided == decided.items[0].decided && fixed.items[1].decided.is_empty() && fixed.items[1].id == "D2");
        // 默认做法加了一条，要重新确认
        let (agreed, _) = decide(&design("### 默认做法\n- 编号沿用\n"), &BTreeMap::new(), "", "2026-12-25").unwrap();
        assert!(!parse(&agreed).0.pending());
        assert!(parse(&protect(&agreed, &agreed.replace("- 编号沿用", "- 编号沿用\n- 去掉修订记录")).unwrap()).0.pending());
    }

    #[test]
    fn new_ones_raised_midway_are_numbered_after_the_existing() {
        assert!(raised("写好了").is_none());
        assert!(raised("要提出人决定：\n有点问题").unwrap().unwrap_err()[0].contains("没有列出"));
        assert!(raised(&format!("要提出人决定：\n{}", ONE.replace("（推荐）", ""))).unwrap().is_err());
        let more = raised(&format!("要提出人决定：拆任务时发现\n\n{ONE}")).unwrap().unwrap();
        let out = add(&design(ONE), &more);
        let found = parse(&out).0;
        assert_eq!(found.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["D1", "D2"]);
        assert!(out.contains("## 怎么验证"));
        assert_eq!(parse(&add("# 退款\n\n正文\n", &more)).0.items.len(), 1, "没有这一节就新建");
    }

    #[test]
    fn reports_and_verdicts_are_read_line_by_line() {
        let found = reports("改好了。\n- **D1 已改**：C-退款-001、C-退款-002 和 `退款.md`\nD2 不用改：本来就是\nD3 不用改\nD10：已改：docs/用例/订单.md\nD4 差不多了");
        assert_eq!(found["D1"], Report::Changed(vec!["C-退款-001".into(), "C-退款-002".into(), "退款.md".into()]));
        assert_eq!(found["D2"], Report::Same("本来就是".into()));
        assert_eq!(found["D3"], Report::Same(String::new()));
        assert_eq!(found["D10"], Report::Changed(vec!["订单.md".into()]));
        assert!(!found.contains_key("D4"));
        let found = verdicts("核对通过\n- D1：已落实\n| D2 | 没落实：漏了 003\nD3 已落实\nD3 没落实：再看不对\n数据 D5 已落实");
        assert_eq!(found, BTreeMap::from([("D1".into(), true), ("D2".into(), false), ("D3".into(), false)]));
    }

    #[test]
    fn revision_history_may_keep_its_old_wording() {
        assert!(leftover("待提出人定：D1。两处矛盾") && leftover("| 状态 | 待你定 |"));
        assert!(!leftover("| 2026-12-24 | 迁移 BC-01，标注 D1 至 D10 待提出人定。 |") && !leftover("按页面文字写"));
    }

    #[test]
    fn where_it_was_done_is_recorded_and_protected() {
        let (text, _) = decide(&design(ONE), &BTreeMap::from([("D1".to_string(), answer("A", ""))]), "", "2026-12-25").unwrap();
        assert_eq!(parse(&text).0.unsettled(), ["D1"]);
        let done = settled(&text, "D1", "C-退款-001");
        let found = parse(&done).0;
        assert!(found.unsettled().is_empty() && found.items[0].done == "C-退款-001" && found.items[0].decided.starts_with("选项A"));
        let forged = text.replace("- 决定：", "- 落实：我说改了\n- 决定：");
        assert_eq!(parse(&protect(&text, &forged).unwrap()).0.unsettled(), ["D1"], "角色自己写的落实不算");
    }
}
