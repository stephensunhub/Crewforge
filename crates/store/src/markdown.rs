//! 项目文档用到的少量 Markdown 约定：一级标题、标题下的“键：值”文件头、二级标题分节。
//! 改写时只动目标行，其他内容和换行符原样保留。代码块里的内容不当结构解析。

/// 代码块之外的行：(行下标, 不含换行符的内容)。下标对应 `split_inclusive('\n')`。
pub(crate) fn lines(text: &str) -> Vec<(usize, &str)> {
    let mut fence: Option<&str> = None;
    let mut result = Vec::new();
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let line = raw.trim_end_matches(['\n', '\r']);
        let mark = line.trim_start().get(..3);
        match fence {
            Some(open) => {
                if mark == Some(open) {
                    fence = None;
                }
            }
            None => match mark {
                Some(m @ ("```" | "~~~")) => fence = Some(m),
                _ => result.push((i, line.trim_start_matches('\u{feff}'))),
            },
        }
    }
    result
}

/// 把第 index 行换成 new（保留原换行符）。
pub(crate) fn replace_line(text: &str, index: usize, new: &str) -> String {
    text.split_inclusive('\n')
        .enumerate()
        .map(|(i, raw)| {
            if i == index {
                format!("{new}{}", &raw[raw.trim_end_matches(['\n', '\r']).len()..])
            } else {
                raw.to_string()
            }
        })
        .collect()
}

/// “键：值”，中英文冒号都认。
fn key_value(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(['：', ':'])?;
    Some((key.trim(), value.trim()))
}

/// 文件头：第一个二级标题之前的“键：值”行。
fn header_lines(text: &str) -> impl Iterator<Item = (usize, &str, &str)> {
    lines(text)
        .into_iter()
        .take_while(|(_, l)| !l.starts_with("## "))
        .filter(|(_, l)| !l.starts_with('#'))
        .filter_map(|(i, l)| key_value(l).map(|(k, v)| (i, k, v)))
}

pub(crate) fn header<'a>(text: &'a str, key: &str) -> &'a str {
    header_lines(text).find(|(_, k, _)| *k == key).map(|(_, _, v)| v).unwrap_or("")
}

pub(crate) fn set_header(text: &str, key: &str, value: &str) -> String {
    let new = format!("{key}：{value}");
    if let Some((i, _, _)) = header_lines(text).find(|(_, k, _)| *k == key) {
        return replace_line(text, i, &new);
    }
    // 没有这一项：接在已有文件头后面，否则放在标题下
    let after = header_lines(text)
        .last()
        .map(|(i, _, _)| i)
        .or_else(|| lines(text).into_iter().find(|(_, l)| l.starts_with("# ")).map(|(i, _)| i));
    let mut parts: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let at = after.map(|i| i + 1).unwrap_or(0);
    if at > 0 && !parts[at - 1].ends_with('\n') {
        parts[at - 1].push('\n');
    }
    parts.insert(at, format!("{new}\n"));
    parts.concat()
}

/// “## 名称”一节的正文（去掉首尾空行）。
pub(crate) fn section(text: &str, name: &str) -> String {
    let heading = format!("## {name}");
    let Some(start) = lines(text).into_iter().find(|(_, l)| l.trim_end() == heading).map(|(i, _)| i) else {
        return String::new();
    };
    let end = lines(text).into_iter().find(|(i, l)| *i > start && l.starts_with("## ")).map(|(i, _)| i);
    let all: Vec<&str> = text.split_inclusive('\n').collect();
    all[start + 1..end.unwrap_or(all.len())].concat().trim().to_string()
}

/// 用例编号：C-<功能>-<至少三位数字>。
pub(crate) fn is_case_id(token: &str) -> bool {
    token.strip_prefix("C-").and_then(|rest| rest.rsplit_once('-')).is_some_and(|(feature, number)| {
        !feature.is_empty()
            && feature.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-')
            && number.len() >= 3
            && number.chars().all(|c| c.is_ascii_digit())
    })
}

/// 按顿号、逗号、空白切分的清单。
pub(crate) fn list(value: &str) -> Vec<String> {
    value
        .split(|c: char| c.is_whitespace() || matches!(c, '、' | '，' | ',' | '；' | ';'))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_header_keeps_other_content_and_crlf() {
        let text = "# 标题\r\n状态：设计\r\n\r\n## 目标\r\n状态：这行是正文\r\n";
        assert_eq!(set_header(text, "状态", "完成"), "# 标题\r\n状态：完成\r\n\r\n## 目标\r\n状态：这行是正文\r\n");
        assert_eq!(set_header("# 标题", "状态", "完成"), "# 标题\n状态：完成\n");
    }

    #[test]
    fn fenced_content_is_not_structure() {
        let text = "# 标题\n```\n## 目标\n状态：假的\n```\n状态：真的\n## 目标\n内容\n";
        assert_eq!(header(text, "状态"), "真的");
        assert_eq!(section(text, "目标"), "内容");
    }
}
