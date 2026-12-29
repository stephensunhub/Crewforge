//! 业务地图和技术地图：文字是正本（格式固定），SVG 由这里按文字生成。

use crate::{files, markdown};
use anyhow::Result;
use serde::Serialize;
use std::path::Path;

pub const TECH: &str = "docs/技术地图.md";
pub const BUSINESS: &str = "docs/业务地图.md";
const TECH_SVG: &str = "docs/图/技术地图.svg";
const BUSINESS_SVG: &str = "docs/图/业务地图.svg";

/// 给写地图的角色看的格式说明。和 `check_links.py`、项目 AGENTS.md 模板里的要求一致。
pub const FORMAT: &str = "两张地图格式固定，系统按它画图：\n\
- docs/技术地图.md 里有一张表头为 `| 模块 | 负责 | 不负责 | 允许依赖 |` 的表。模块列写实际路径（目录或文件），允许依赖列写其他模块的路径，没有写“—”。\n\
- docs/业务地图.md 里有 `## 功能` 一节，用缩进两格的 `- ` 列表写功能结构，有用例的节点写成 `- 名称 → [用例](用例/文件.md)`；协作关系另写一行 `协作：甲 → 乙、丙`。状态机、资金流向等另起小节自由写。\n\
- 图（docs/图/）由系统生成，不要手画。";

/// 项目级的总体设计：技术栈和总体架构。属于现行设计，需求阶段不改，做完需求才并入。
pub const OVERALL: &str = "docs/技术设计/总体设计.md";

/// 给写总体设计的角色看的格式说明。和 `overall_problems`、项目 AGENTS.md 模板里的要求一致。
pub const OVERALL_FORMAT: &str = "总体设计（docs/技术设计/总体设计.md）是项目级的，格式固定：\n\
- `## 目标与约束`：给谁用、有哪些硬约束（性能、合规、部署环境等）。\n\
- `## 技术栈`：表头为 `| 项目 | 选型 | 版本 | 原因 |` 的表，覆盖语言、框架、数据库、中间件、构建和测试命令；版本写具体号，不写“最新”。必须有“集成测试”一行：集成测试是像用户一样操作真实的产品，选型写按产品形态用什么驱动（网页用浏览器，如 Playwright；桌面客户端启动真实应用操作，如 tauri-driver / WebDriver、Electron 的 Playwright、macOS 的 XCUITest；手机应用在模拟器里操作，如 XCUITest、Espresso；命令行和服务起真实进程、发真实输入和请求），AI 测试员按它操作产品做集成测试。\n\
- `## 总体架构`：先用文字说明部署方式和关键数据流，再写表头为 `| 部分 | 类型 | 技术 | 负责 | 依赖 |` 的组成表（部分指服务、进程、客户端等；依赖写其他部分的名字，没有写“—”）。暂时不要画图，图由系统之后按这张表生成。\n\
- `## 外部依赖`：外部系统和第三方服务，没有写“无”。";

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Module {
    /// 实际路径
    pub path: String,
    pub duty: String,
    pub excludes: String,
    pub depends: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Node {
    pub name: String,
    /// 用例文件，相对 docs/
    pub cases: String,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Tech {
    pub modules: Vec<Module>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Business {
    pub nodes: Vec<Node>,
    /// 协作关系原文（“推送 → 资讯、分析”）
    pub links: Vec<String>,
}

fn cells(line: &str) -> Option<Vec<String>> {
    let line = line.trim().strip_prefix('|')?;
    let line = line.strip_suffix('|').unwrap_or(line);
    Some(line.split('|').map(|c| c.trim().to_string()).collect())
}

pub fn parse_tech(text: &str) -> Result<Tech, String> {
    let lines = markdown::lines(text);
    let header = lines
        .iter()
        .position(|(_, l)| cells(l).is_some_and(|c| c == ["模块", "负责", "不负责", "允许依赖"]))
        .ok_or("没有找到表头为“模块 | 负责 | 不负责 | 允许依赖”的表")?;
    let path = |text: &str| text.trim().trim_matches('`').trim_end_matches('/').to_string();
    let modules: Vec<Module> = lines[header + 1..]
        .iter()
        .map_while(|(_, l)| cells(l))
        // 分隔行
        .filter(|c| !c.iter().all(|x| x.chars().all(|ch| ch == '-' || ch == ':')))
        .map(|c| {
            let get = |i: usize| c.get(i).cloned().unwrap_or_default();
            let depends = get(3).split(['、', '，', ',']).map(path).filter(|d| !matches!(d.as_str(), "" | "—" | "-" | "无")).collect();
            Module { path: path(&get(0)), duty: get(1), excludes: get(2), depends }
        })
        .filter(|m| !m.path.is_empty())
        .collect();
    if modules.is_empty() {
        return Err("模块表里还没有内容".into());
    }
    Ok(Tech { modules })
}

pub fn parse_business(text: &str) -> Result<Business, String> {
    let lines = markdown::lines(text);
    let start = lines.iter().position(|(_, l)| l.trim_end() == "## 功能").ok_or("没有找到“## 功能”一节")?;
    // (缩进, 节点)；缩进更深的归到前面最近的浅一层
    let mut stack: Vec<(usize, Node)> = Vec::new();
    let mut nodes = Vec::new();
    fn close(stack: &mut Vec<(usize, Node)>, nodes: &mut Vec<Node>, indent: usize) {
        while stack.last().is_some_and(|(i, _)| *i >= indent) {
            let (_, done) = stack.pop().expect("刚判断过非空");
            match stack.last_mut() {
                Some((_, parent)) => parent.children.push(done),
                None => nodes.push(done),
            }
        }
    }
    for (_, line) in lines[start + 1..].iter().take_while(|(_, l)| !l.starts_with("## ")) {
        let Some(item) = line.trim_start().strip_prefix("- ") else { continue };
        let indent = line.len() - line.trim_start().len();
        let (name, link) = item.split_once('→').unwrap_or((item, ""));
        let cases = link.split_once("](").and_then(|(_, rest)| rest.split_once(')')).map(|(target, _)| target.trim().to_string()).unwrap_or_default();
        close(&mut stack, &mut nodes, indent);
        stack.push((indent, Node { name: name.trim().to_string(), cases, children: Vec::new() }));
    }
    close(&mut stack, &mut nodes, 0);
    if nodes.is_empty() {
        return Err("“## 功能”一节里还没有列表".into());
    }
    let links = lines
        .iter()
        .filter_map(|(_, l)| l.trim().strip_prefix("协作：").or_else(|| l.trim().strip_prefix("协作:")))
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    Ok(Business { nodes, links })
}

fn read(root: &Path, path: &str) -> Option<String> {
    std::fs::read_to_string(root.join(path)).ok().filter(|t| !t.trim().is_empty())
}

/// 已经写了、但格式认不出的地图。没写的不算问题。
pub fn problems(root: &Path) -> Vec<String> {
    let tech = read(root, TECH).and_then(|t| parse_tech(&t).err()).map(|e| format!("{TECH}：{e}"));
    let business = read(root, BUSINESS).and_then(|t| parse_business(&t).err()).map(|e| format!("{BUSINESS}：{e}"));
    tech.into_iter().chain(business).collect()
}

/// 某一节（`## 名称` 到下一个 `## ` 之前）的正文。
fn section_of<'a>(content: &'a str, name: &str) -> Option<&'a str> {
    let heading = format!("## {name}");
    // 带着换行符数长度：CRLF 是两个字节
    let start = content.split_inclusive('\n').scan(0usize, |at, l| { let here = *at; *at += l.len(); Some((here, l)) }).find(|(_, l)| l.trim_end() == heading)?.0;
    let body = &content[start..];
    let after = body.find('\n').map_or(body.len(), |i| i + 1);
    let end = body[after..].find("\n## ").map_or(body.len(), |i| after + i);
    Some(&body[after..end])
}

/// 这一节里有没有这个表头的表，并且至少有一行内容。
fn has_table(section: &str, header: &[&str]) -> bool {
    let cells = |line: &str| line.trim().trim_matches('|').split('|').map(|c| c.trim().to_string()).collect::<Vec<_>>();
    let rows: Vec<&str> = section.lines().filter(|l| l.trim_start().starts_with('|')).collect();
    let Some(head) = rows.iter().position(|l| cells(l) == header) else { return false };
    rows[head + 1..].iter().any(|l| !cells(l).iter().all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')) && cells(l).iter().any(|c| !c.is_empty()))
}

/// 总体设计缺什么；没问题返回空。内容正确与否不检查，只查格式。
/// 技术栈表里必须有的一行：集成测试怎么操作真实的产品
pub const INTEGRATION_ROW: &str = "集成测试";

/// 表里有没有第一格是 `first`、第二格不空的一行。
fn has_row(body: &str, first: &str) -> bool {
    body.lines().filter(|l| l.trim_start().starts_with('|')).any(|row| {
        let cells: Vec<&str> = row.trim().trim_matches('|').split('|').map(str::trim).collect();
        cells.len() > 1 && cells[0] == first && !cells[1].is_empty()
    })
}

pub fn overall_problems(content: &str) -> Vec<String> {
    let mut found = Vec::new();
    for name in ["目标与约束", "外部依赖"] {
        if section_of(content, name).is_none_or(|s| s.trim().is_empty()) {
            found.push(format!("缺少“## {name}”一节，或这一节是空的"));
        }
    }
    for (name, header) in [("技术栈", ["项目", "选型", "版本", "原因"].as_slice()), ("总体架构", ["部分", "类型", "技术", "负责", "依赖"].as_slice())] {
        match section_of(content, name) {
            None => found.push(format!("缺少“## {name}”一节")),
            Some(s) if !has_table(s, header) => found.push(format!("“## {name}”里没有表头为 `| {} |` 的表，或表里没有内容", header.join(" | "))),
            // 集成测试怎么操作真实的产品要写清楚（见 docs/决策记录/测试分单元和集成两层.md）
            Some(s) if name == "技术栈" && !has_row(s, INTEGRATION_ROW) => found.push(format!("“## 技术栈”的表里没有“{INTEGRATION_ROW}”一行，或这一行的选型是空的：写明集成测试怎么像用户一样操作真实的产品（网页用浏览器、桌面应用启动真实应用、手机应用用模拟器、命令行和服务起真实进程）")),
            Some(_) => {}
        }
    }
    found
}

/// 按文字重新生成图，返回有变化的文件。认不出格式的地图保留原来的图。
pub fn write_svgs(root: &Path) -> Result<Vec<String>> {
    let tech = read(root, TECH).and_then(|t| parse_tech(&t).ok()).map(|m| (TECH_SVG, tech_svg(&m)));
    let business = read(root, BUSINESS).and_then(|t| parse_business(&t).ok()).map(|m| (BUSINESS_SVG, business_svg(&m)));
    let mut changed = Vec::new();
    for (path, svg) in tech.into_iter().chain(business) {
        if std::fs::read_to_string(root.join(path)).is_ok_and(|old| old == svg) {
            continue;
        }
        files::write_atomic(&root.join(path), &svg)?;
        changed.push(path.to_string());
    }
    Ok(changed)
}

// ---- 画图：扁平样式，浅色背景，连线不穿过节点 ----

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// 粗略的文字宽度：汉字等按一个字号，其余按 0.6 个。
fn width(text: &str, size: f32) -> f32 {
    text.chars().map(|c| if c.is_ascii() { size * 0.6 } else { size }).sum()
}

fn fit(text: &str, size: f32, max: f32) -> String {
    if width(text, size) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    for c in text.chars() {
        if width(&out, size) + size * 2.0 > max {
            break;
        }
        out.push(c);
    }
    out + "…"
}

fn document(width: f32, height: f32, body: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\" font-family=\"sans-serif\">\n\
         <rect width=\"{width}\" height=\"{height}\" fill=\"#ffffff\"/>\n{body}</svg>\n"
    )
}

fn boxed(x: f32, y: f32, w: f32, h: f32) -> String {
    format!("<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"6\" fill=\"#f2f5fa\" stroke=\"#4a6fa5\"/>\n")
}

fn label(x: f32, y: f32, size: f32, color: &str, text: &str) -> String {
    format!("<text x=\"{x}\" y=\"{y}\" font-size=\"{size}\" fill=\"{color}\">{}</text>\n", escape(text))
}

/// 缩进树：一行一个节点，竖线走在子节点左边。
fn business_svg(map: &Business) -> String {
    const ROW: f32 = 40.0;
    const INDENT: f32 = 40.0;
    const BOX: f32 = 220.0;
    fn draw(node: &Node, depth: usize, row: &mut usize, body: &mut String, max_depth: &mut usize) -> f32 {
        let (x, y) = (20.0 + depth as f32 * INDENT, 20.0 + *row as f32 * ROW);
        *row += 1;
        *max_depth = (*max_depth).max(depth);
        body.push_str(&boxed(x, y, BOX, 28.0));
        body.push_str(&label(x + 10.0, y + 19.0, 13.0, "#1f2933", &fit(&node.name, 13.0, BOX - 20.0)));
        for child in &node.children {
            let child_y = draw(child, depth + 1, row, body, max_depth);
            body.push_str(&format!("<path d=\"M{} {} V{} H{}\" fill=\"none\" stroke=\"#8a8f98\"/>\n", x + 14.0, y + 28.0, child_y + 14.0, x + INDENT));
        }
        y
    }
    let (mut row, mut depth, mut body) = (0, 0, String::new());
    for node in &map.nodes {
        draw(node, 0, &mut row, &mut body, &mut depth);
    }
    let mut y = 20.0 + row as f32 * ROW + 14.0;
    let mut w = 40.0 + depth as f32 * INDENT + BOX;
    for link in &map.links {
        let text = format!("协作：{link}");
        w = f32::max(w, width(&text, 13.0) + 40.0);
        body.push_str(&label(20.0, y, 13.0, "#4a6fa5", &text));
        y += 22.0;
    }
    document(w, y + 6.0, &body)
}

/// 模块排成一列，依赖画成右侧的弧线（从依赖方指向被依赖方）。
fn tech_svg(map: &Tech) -> String {
    const BOX: f32 = 420.0;
    const HEIGHT: f32 = 52.0;
    const ROW: f32 = 68.0;
    let top = |i: usize| 20.0 + i as f32 * ROW;
    let mut body = String::from(
        "<defs><marker id=\"end\" viewBox=\"0 0 10 10\" refX=\"9\" refY=\"5\" markerWidth=\"7\" markerHeight=\"7\" orient=\"auto\">\
         <path d=\"M0 0 L10 5 L0 10 z\" fill=\"#c9822b\"/></marker></defs>\n",
    );
    for (i, m) in map.modules.iter().enumerate() {
        let y = top(i);
        body.push_str(&boxed(20.0, y, BOX, HEIGHT));
        body.push_str(&label(32.0, y + 21.0, 14.0, "#1f2933", &fit(&m.path, 14.0, BOX - 24.0)));
        body.push_str(&label(32.0, y + 41.0, 12.0, "#5b6570", &fit(&m.duty, 12.0, BOX - 24.0)));
    }
    let right = 20.0 + BOX;
    let mut reach: f32 = 0.0;
    for (i, m) in map.modules.iter().enumerate() {
        for name in &m.depends {
            let Some(j) = map.modules.iter().position(|o| &o.path == name).filter(|j| *j != i) else { continue };
            let bulge = 30.0 + 22.0 * i.abs_diff(j) as f32;
            reach = reach.max(bulge);
            let (from, to) = (top(i) + HEIGHT / 2.0 - 8.0, top(j) + HEIGHT / 2.0 + 8.0);
            let control = right + bulge;
            body.push_str(&format!(
                "<path d=\"M{right} {from} C{control} {from} {control} {to} {right} {to}\" fill=\"none\" stroke=\"#c9822b\" marker-end=\"url(#end)\"/>\n"
            ));
        }
    }
    let height = top(map.modules.len()) + 20.0;
    body.push_str(&label(20.0, height - 14.0, 11.0, "#8a8f98", "弧线箭头：依赖方 → 被依赖方"));
    document(right + reach + 30.0, height, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TECH_TEXT: &str = "# 技术地图\n\n## 模块\n\n| 模块 | 负责 | 不负责 | 允许依赖 |\n|---|---|---|---|\n| `src/refund/` | 判断能否退款 | 打款 | src/base |\n| src/base | 金额与时间 | 业务规则 | — |\n\n## 设计约束\n\n| 约束 | 检查方式 |\n|---|---|\n| 纯函数 | 人审 |\n";
    const BUSINESS_TEXT: &str = "# 业务地图\n\n## 功能\n\n- 资讯\n  - 采集 → [用例](用例/采集.md)\n- 推送\n  - 实时 <推送> → [用例](用例/推送.md)\n\n协作：推送 → 资讯\n\n## 状态机\n- 这行不是功能\n";

    #[test]
    fn a_section_is_found_whatever_the_line_endings() {
        let text = "# 总体设计\n\n说明一段中文\n\n## 外部依赖\n\n没有\n\n## 技术栈\n\nRust\n";
        for text in [text.to_string(), text.replace('\n', "\r\n")] {
            assert_eq!(section_of(&text, "外部依赖").map(str::trim), Some("没有"));
            assert_eq!(section_of(&text, "技术栈").map(str::trim), Some("Rust"));
            assert_eq!(section_of(&text, "没有的"), None);
        }
    }

    #[test]
    fn parses_the_fixed_format() {
        let tech = parse_tech(TECH_TEXT).unwrap();
        assert_eq!(tech.modules.iter().map(|m| m.path.as_str()).collect::<Vec<_>>(), ["src/refund", "src/base"]);
        assert_eq!(tech.modules[0].depends, ["src/base"]);
        assert!(tech.modules[1].depends.is_empty());

        let business = parse_business(BUSINESS_TEXT).unwrap();
        assert_eq!(business.nodes.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["资讯", "推送"]);
        assert_eq!((business.nodes[0].children[0].name.as_str(), business.nodes[0].children[0].cases.as_str()), ("采集", "用例/采集.md"));
        assert_eq!(business.links, ["推送 → 资讯"]);

        // 试验项目里出现过的写法认不出
        assert!(parse_tech("| 模块 | 职责 | 非职责 |\n|---|---|---|\n| a | b | c |\n").is_err());
        assert!(parse_business("## 功能结构\n\n| 功能 | 输入 |\n").is_err());
    }

    #[test]
    fn svgs_are_generated_once_and_only_for_readable_maps() {
        let dir = tempfile::tempdir().unwrap();
        files::write_atomic(&dir.path().join(TECH), TECH_TEXT).unwrap();
        files::write_atomic(&dir.path().join(BUSINESS), "# 业务地图\n随便写的\n").unwrap();
        assert_eq!(write_svgs(dir.path()).unwrap(), [TECH_SVG]);
        assert!(write_svgs(dir.path()).unwrap().is_empty(), "内容没变就不重写");
        assert_eq!(problems(dir.path()).len(), 1);

        files::write_atomic(&dir.path().join(BUSINESS), BUSINESS_TEXT).unwrap();
        assert_eq!(write_svgs(dir.path()).unwrap(), [BUSINESS_SVG]);
        let svg = std::fs::read_to_string(dir.path().join(BUSINESS_SVG)).unwrap();
        assert!(svg.starts_with("<svg xmlns=") && svg.contains("viewBox") && svg.contains("实时 &lt;推送&gt;"), "{svg}");
        assert!(problems(dir.path()).is_empty());
    }
}

#[cfg(test)]
mod overall_tests {
    use super::*;

    const GOOD: &str = "# 总体设计\n\n## 目标与约束\n\n给交易员用。\n\n## 技术栈\n\n| 项目 | 选型 | 版本 | 原因 |\n|---|---|---|---|\n| 语言 | Rust | 1.85 | 性能 |\n| 集成测试 | 起真实的撮合进程，发真实的委托 | — | 像用户一样用 |\n\n## 总体架构\n\n撮合服务经消息队列推送行情。\n\n| 部分 | 类型 | 技术 | 负责 | 依赖 |\n|---|---|---|---|---|\n| match | 服务 | Rust | 撮合 | — |\n\n## 外部依赖\n\n无\n";

    #[test]
    fn a_complete_overall_design_has_no_problems() {
        assert_eq!(overall_problems(GOOD), Vec::<String>::new());
    }

    #[test]
    fn missing_sections_and_empty_tables_are_reported() {
        assert_eq!(overall_problems("# x\n").len(), 4);
        let no_rows = GOOD.replace("| 语言 | Rust | 1.85 | 性能 |\n| 集成测试 | 起真实的撮合进程，发真实的委托 | — | 像用户一样用 |\n", "");
        let found = overall_problems(&no_rows);
        assert!(found.len() == 1 && found[0].contains("技术栈"), "{found:?}");
        let wrong_header = GOOD.replace("| 部分 | 类型 | 技术 | 负责 | 依赖 |", "| 名称 | 类型 | 技术 | 负责 | 依赖 |");
        assert!(overall_problems(&wrong_header).iter().any(|p| p.contains("总体架构")));
        let no_integration = GOOD.replace("| 集成测试 | 起真实的撮合进程，发真实的委托 | — | 像用户一样用 |\n", "");
        assert!(overall_problems(&no_integration).iter().any(|p| p.contains("没有“集成测试”一行")), "集成测试的驱动方式要写");
        let blank = GOOD.replace("| 集成测试 | 起真实的撮合进程，发真实的委托 |", "| 集成测试 |  |");
        assert!(overall_problems(&blank).iter().any(|p| p.contains("没有“集成测试”一行")), "选型不能空");
        let empty_external = GOOD.replace("无\n", "");
        assert!(overall_problems(&empty_external).iter().any(|p| p.contains("外部依赖")));
        // 表在别的节里不算
        let moved = GOOD.replace("## 外部依赖", "## 附录").replace("## 总体架构\n\n撮合服务经消息队列推送行情。\n\n| 部分 | 类型 | 技术 | 负责 | 依赖 |\n|---|---|---|---|---|\n| match | 服务 | Rust | 撮合 | — |\n", "## 总体架构\n\n只有文字\n");
        assert!(overall_problems(&moved).len() >= 2);
    }
}
