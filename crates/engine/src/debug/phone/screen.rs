//! 在手机界面上读和操作。和网页一样：一行一项、都有编号，按编号点。

use super::driver::Driver;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::sync::Mutex;
use std::time::Duration;

const LINE_LIMIT: usize = 300;
const ITEMS: usize = 300;
const SETTLE: Duration = Duration::from_millis(400);
const AGAIN: &str = "界面已经变了，编号不能用了，先用 app_read 重新读";

/// 控件种类（XCUIElement.ElementType 的编号）。没列的只写文字。
fn kind(number: u64) -> &'static str {
    match number {
        7 => "弹窗",
        9 => "按钮",
        39 => "链接",
        40 => "开关",
        49 | 45 | 52 => "输入框",
        50 => "密码框",
        33 => "滑块",
        12 => "复选框",
        10 => "单选",
        _ => "",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Item {
    line: String,
    x: f64,
    y: f64,
    w: f64,
    value: String,
    input: bool,
}

#[derive(Debug, Default)]
pub(super) struct Screen {
    items: Vec<Item>,
    title: String,
    system: bool,
    width: f64,
    height: f64,
    /// 键盘上边缘的位置；没弹出来是 None
    keyboard: Option<f64>,
    /// 人操作过，编号作废了
    touched: bool,
}

impl Screen {
    pub fn touch(&mut self) {
        *self = Self { touched: true, ..Self::default() };
    }
}

fn parse(tree: &Value) -> Screen {
    let number = |v: &Value| v.as_f64().unwrap_or(0.0);
    let (width, height) = (number(&tree["width"]), number(&tree["height"]));
    let mut items: Vec<Item> = Vec::new();
    for row in tree["rows"].as_array().into_iter().flatten() {
        let (x, y) = (number(&row["x"]), number(&row["y"]));
        let label = row["label"].as_str().unwrap_or_default().split('\n').map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" / ");
        let number = row["type"].as_u64().unwrap_or(0);
        let kind = kind(number);
        // 屏幕外面的点不到；滚动条不算内容
        let scroll_bar = number == 1 && ["scroll bar", "捲軸", "滚动条"].iter().any(|s| label.contains(s));
        if x < 0.0 || y < 0.0 || x > width || y > height || scroll_bar {
            continue;
        }
        let shown: String = if label.chars().count() > LINE_LIMIT { label.chars().take(LINE_LIMIT).chain(['…']).collect() } else { label };
        let value = row["value"].as_str().unwrap_or_default().to_string();
        let mut line = if kind.is_empty() { shown } else { format!("{kind}“{shown}”") };
        match (number, value.as_str()) {
            (40, "1") => line.push_str(" 开"),
            (40, "0") => line.push_str(" 关"),
            (_, "") => {}
            (_, v) => line.push_str(&format!(" 值“{}”", v.chars().take(LINE_LIMIT).collect::<String>())),
        }
        for (name, text, when) in [("enabled", " 不可用", false), ("selected", " 选中", true), ("focused", " 光标在这", true)] {
            if row[name] == when {
                line.push_str(text);
            }
        }
        let item = Item { line, x, y, w: row["w"].as_f64().unwrap_or(0.0), value, input: matches!(number, 45 | 49 | 50 | 52) };
        // 有的控件里外两层一模一样，只列一个
        if items.last().is_none_or(|l| l.line != item.line || (l.y - item.y).abs() > 1.0) {
            items.push(item);
        }
    }
    Screen { items, title: tree["title"].as_str().unwrap_or_default().into(), system: tree["system"] == true, width, height, keyboard: tree["keyboard"].as_f64(), touched: false }
}

/// 应用界面的操作，带着上一次读到的内容。
pub(in crate::debug) struct Hand<'a> {
    pub(super) driver: &'a Driver,
    pub(super) seen: &'a Mutex<Screen>,
}

impl Hand<'_> {
    async fn look(&self) -> Result<Screen> {
        Ok(parse(&self.driver.ask(json!({"do": "tree"})).await?))
    }

    pub async fn read(&self) -> Result<String> {
        let mut screen = self.look().await?;
        let mut text = describe(&screen);
        let total = screen.items.len();
        for (i, item) in screen.items.iter().take(ITEMS).enumerate() {
            let hidden = if screen.keyboard.is_some_and(|k| item.y > k) { "（被键盘盖住）" } else { "" };
            text.push_str(&format!("\n[{}] {}{hidden}", i + 1, item.line));
        }
        if total > ITEMS {
            text.push_str(&format!("\n（太多，后面还有 {} 项没列）", total - ITEMS));
        }
        if total == 0 {
            text.push_str("\n（没有能读到的内容，用 app_screenshot 看看，按坐标点）");
        }
        screen.items.truncate(ITEMS);
        *self.seen.lock().unwrap() = screen;
        Ok(text)
    }

    /// 操作之后说明界面现在怎么样。
    pub async fn state(&self) -> Result<String> {
        tokio::time::sleep(SETTLE).await;
        Ok(describe(&self.look().await?))
    }

    /// 编号对应的那一项现在在哪。每次都重新看一眼：同样的内容还在才点。
    async fn target(&self, number: usize) -> Result<Item> {
        let old = {
            let seen = self.seen.lock().unwrap();
            if seen.items.is_empty() {
                bail!("{}", if seen.touched { "提出人刚操作过手机，先用 app_read 重新读" } else { "还没有读过界面，先用 app_read" });
            }
            number.checked_sub(1).and_then(|i| seen.items.get(i)).cloned().with_context(|| format!("没有编号 {number}，只有 1 到 {}", seen.items.len()))?
        };
        let now = self.look().await?;
        let same: Vec<&Item> = now.items.iter().filter(|i| i.line == old.line).collect();
        let found = same.iter().find(|i| (i.x - old.x).abs() < 3.0 && (i.y - old.y).abs() < 3.0).or(if same.len() == 1 { same.first() } else { None });
        let item = (*found.context(AGAIN)?).clone();
        if now.keyboard.is_some_and(|k| item.y > k) {
            bail!("“{}”被键盘盖住了，点不到。先往下滚，或点别处收起键盘", item.line);
        }
        Ok(item)
    }

    pub async fn tap(&self, number: usize) -> Result<String> {
        let item = self.target(number).await?;
        self.driver.ask(json!({"do": "tap", "x": item.x, "y": item.y})).await?;
        Ok(item.line)
    }

    pub async fn tap_at(&self, x: f64, y: f64) -> Result<()> {
        self.driver.ask(json!({"do": "tap", "x": x, "y": y})).await.map(|_| ())
    }

    /// 把输入框的内容换成 `text`。
    pub async fn fill(&self, number: usize, text: &str) -> Result<String> {
        let item = self.target(number).await?;
        if !item.input {
            bail!("“{}”不是输入框", item.line);
        }
        // 点最右边，光标落在末尾，才删得干净
        self.driver.ask(json!({"do": "tap", "x": item.x + (item.w / 2.0 - 8.0).max(0.0), "y": item.y})).await?;
        tokio::time::sleep(SETTLE).await;
        self.driver.ask(json!({"do": "type", "text": text, "clear": item.value.chars().count()})).await?;
        Ok(item.line)
    }

    /// 看下面（或上、左、右）的内容。给了编号就在那一项上滚。
    pub async fn scroll(&self, direction: &str, number: Option<usize>) -> Result<()> {
        let screen = self.look().await?;
        // 键盘上滑不动
        let bottom = screen.keyboard.unwrap_or(screen.height);
        let (x, y) = match number {
            Some(n) => {
                let item = self.target(n).await?;
                (item.x, item.y)
            }
            None => (screen.width / 2.0, bottom / 2.0),
        };
        let (dx, dy) = match direction {
            "down" => (0.0, -1.0),
            "up" => (0.0, 1.0),
            "right" => (-1.0, 0.0),
            "left" => (1.0, 0.0),
            other => bail!("direction 只能是 down、up、left、right：{other}"),
        };
        // 手指从中心的一侧划到另一侧，离边缘留一段，免得碰到系统手势
        let reach = |at: f64, d: f64, length: f64| ((at - d * length * 0.25).clamp(60.0, length - 60.0), (at + d * length * 0.25).clamp(60.0, length - 60.0));
        let ((x1, x2), (y1, y2)) = (if dx == 0.0 { (x, x) } else { reach(x, dx, screen.width) }, if dy == 0.0 { (y, y) } else { reach(y, dy, bottom) });
        self.driver.ask(json!({"do": "swipe", "x": x1, "y": y1, "x2": x2, "y2": y2})).await.map(|_| ())
    }

    #[cfg(test)]
    pub async fn poke(&self, action: &str) -> Result<()> {
        self.driver.ask(json!({"do": action})).await.map(|_| ())
    }

    pub async fn home(&self) -> Result<()> {
        self.driver.ask(json!({"do": "home"})).await?;
        // 回桌面有一段动画，做完之前还算在应用里
        for _ in 0..10 {
            if self.look().await?.system {
                break;
            }
            tokio::time::sleep(SETTLE).await;
        }
        Ok(())
    }

    /// JPEG 的 base64。
    pub async fn screenshot(&self) -> Result<String> {
        let shot = self.driver.ask(json!({"do": "shot"})).await?;
        Ok(shot["data"].as_str().context("没有截到图")?.to_string())
    }
}

fn describe(s: &Screen) -> String {
    let mut text = match (s.system, s.items.iter().find(|i| i.line.starts_with("弹窗“"))) {
        (true, Some(alert)) => format!("系统弹出了{}，先处理它", alert.line),
        (true, None) => "现在在系统桌面，应用不在前面。用 app_run 重新打开".into(),
        (false, _) => format!("应用：{}（{}×{}）", s.title, s.width, s.height),
    };
    if s.keyboard.is_some() {
        text.push_str("\n键盘开着");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screen_is_listed_like_a_person_sees_it() {
        let row = |t: u64, label: &str, value: &str, y: f64| json!({"type": t, "label": label, "value": value, "x": 200.0, "y": y, "w": 300.0, "h": 40.0, "enabled": true, "selected": false, "focused": false});
        let mut off = row(9, "提交", "", 300.0);
        off["enabled"] = json!(false);
        let tree = json!({"width": 402.0, "height": 874.0, "title": "小店", "keyboard": 585.0, "rows": [
            row(48, "BTC\n /USDT\n51,500.00", "", 100.0), row(49, "姓名", "张三", 200.0), off,
            row(40, "记住我", "1", 400.0), row(40, "记住我", "1", 400.5), row(1, "Vertical scroll bar, 1 page", "0%", 400.0), row(48, "屏幕外", "", 900.0), row(48, "键盘下面", "", 700.0),
        ]});
        let s = parse(&tree);
        let lines: Vec<&str> = s.items.iter().map(|i| i.line.as_str()).collect();
        assert_eq!(lines, ["BTC / /USDT / 51,500.00", "输入框“姓名” 值“张三”", "按钮“提交” 不可用", "开关“记住我” 开", "键盘下面"]);
        assert_eq!(describe(&s), "应用：小店（402×874）\n键盘开着");
        let system = parse(&json!({"width": 402.0, "height": 874.0, "system": true, "rows": [row(7, "想发通知", "", 300.0)]}));
        assert!(describe(&system).contains("系统弹出了弹窗“想发通知”"));
    }
}
