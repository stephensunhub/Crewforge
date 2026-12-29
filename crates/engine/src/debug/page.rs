//! 在页面上读和操作。模型主要看文字清单，按清单里的编号操作；截图用来看样式。

use super::chrome::{Chrome, Refs, origin_of};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// 一次读页面最多给多少字：再长又贵又看不过来
const READ_LIMIT: usize = 20_000;
const LINE_LIMIT: usize = 400;
/// 操作后等页面反应
const SETTLE: Duration = Duration::from_millis(300);
const LOADING: Duration = Duration::from_secs(10);
const AGAIN: &str = "页面已经变了，编号不能用了，先用 browser_read 重新读页面";

/// 自己就能说明内容的元素：名字里已经有里面的文字，不再往下读
const WHOLE: &[&str] = &["button", "link", "textbox", "searchbox", "checkbox", "radio", "switch", "combobox", "slider", "spinbutton", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "option", "image", "img", "Date", "DateTime", "InputTime", "ColorWell"];

fn role_name(role: &str) -> &str {
    match role {
        "button" => "按钮",
        "link" => "链接",
        "textbox" | "searchbox" => "输入框",
        "checkbox" => "复选框",
        "radio" => "单选",
        "switch" => "开关",
        "combobox" => "下拉框",
        "slider" => "滑块",
        "spinbutton" => "数字框",
        "tab" => "标签",
        "menuitem" | "menuitemcheckbox" | "menuitemradio" => "菜单项",
        "option" => "选项",
        "image" | "img" => "图片",
        "Date" | "DateTime" => "日期框",
        "InputTime" => "时间框",
        "ColorWell" => "颜色框",
        "heading" => "标题",
        "alert" => "提示",
        "dialog" | "alertdialog" => "对话框",
        "Iframe" => "嵌入的页面",
        "Canvas" => "画布（内容要截图看）",
        other => other,
    }
}

/// 把无障碍树整理成一行一项。
fn outline(nodes: &[Value], out: &mut Vec<(i64, String)>) {
    let by_id: HashMap<&str, &Value> = nodes.iter().filter_map(|n| Some((n["nodeId"].as_str()?, n))).collect();
    let Some(root) = nodes.iter().find(|n| n["parentId"].is_null()) else { return };
    // 不用递归：页面嵌套可能很深
    let mut stack = vec![(root, false)];
    while let Some((node, named)) = stack.pop() {
        let role = node["role"]["value"].as_str().unwrap_or_default();
        let name = node["name"]["value"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
        let ignored = node["ignored"] == true;
        let whole = !ignored && WHOLE.contains(&role);
        let titled = !ignored && matches!(role, "heading" | "alert" | "dialog" | "alertdialog" | "Iframe" | "Canvas");
        let text = !ignored && role == "StaticText" && !named;
        if (whole || titled || text && !name.is_empty())
            && let Some(id) = node["backendDOMNodeId"].as_i64()
        {
            let shown: String = if name.chars().count() > LINE_LIMIT { name.chars().take(LINE_LIMIT).chain(['…']).collect() } else { name.clone() };
            let mut line = if text { shown } else { format!("{}“{shown}”", role_name(role)) };
            let value = match &node["value"]["value"] {
                Value::String(v) => v.clone(),
                Value::Null => String::new(),
                v => v.to_string(),
            };
            if !text && !value.is_empty() && value != name {
                line.push_str(&format!(" 值“{}”", value.chars().take(LINE_LIMIT).collect::<String>()));
            }
            for p in node["properties"].as_array().into_iter().flatten() {
                let v = &p["value"]["value"];
                let on = *v == true || *v == "true";
                line.push_str(match p["name"].as_str().unwrap_or_default() {
                    "disabled" if on => " 不可用",
                    "checked" if on => " 已选",
                    "checked" if *v == "false" => " 未选",
                    "selected" if on => " 选中",
                    "expanded" if on => " 已展开",
                    "expanded" => " 已收起",
                    "focused" if on => " 光标在这",
                    "invalid" if on => " 填写有误",
                    _ => "",
                });
            }
            out.push((id, line));
        }
        if role == "InlineTextBox" || whole {
            continue;
        }
        // 标题的名字就是里面的文字，不重复列；里面的链接、按钮照样列
        let named = named || role == "heading" && !name.is_empty();
        let children = node["childIds"].as_array().into_iter().flatten().filter_map(|c| by_id.get(c.as_str()?).copied());
        stack.extend(children.collect::<Vec<_>>().into_iter().rev().map(|c| (c, named)));
    }
}

/// 按键的名字、编码、虚拟键码、输出的字符。
fn key_of(name: &str) -> Option<(String, String, u32, String)> {
    let fixed = |key: &str, code: u32, text: &str| Some((key.to_string(), key.to_string(), code, text.to_string()));
    match name {
        "Enter" => fixed("Enter", 13, "\r"),
        "Tab" => fixed("Tab", 9, ""),
        "Escape" => fixed("Escape", 27, ""),
        "Backspace" => fixed("Backspace", 8, ""),
        "Delete" => fixed("Delete", 46, ""),
        "ArrowLeft" => fixed("ArrowLeft", 37, ""),
        "ArrowUp" => fixed("ArrowUp", 38, ""),
        "ArrowRight" => fixed("ArrowRight", 39, ""),
        "ArrowDown" => fixed("ArrowDown", 40, ""),
        "Home" => fixed("Home", 36, ""),
        "End" => fixed("End", 35, ""),
        "PageUp" => fixed("PageUp", 33, ""),
        "PageDown" => fixed("PageDown", 34, ""),
        "Space" => Some((" ".into(), "Space".into(), 32, " ".into())),
        _ => {
            let mut chars = name.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            let code = if c.is_ascii_alphabetic() { format!("Key{}", c.to_ascii_uppercase()) } else if c.is_ascii_digit() { format!("Digit{c}") } else { String::new() };
            let virtual_key = if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() as u32 } else { 0 };
            Some((c.to_string(), code, virtual_key, c.to_string()))
        }
    }
}

const CENTER_COVERED: &str = "function (x, y) {
  if (window !== window.top) return '';
  const own = this.nodeType === 1 ? this : this.parentElement;
  const hit = document.elementFromPoint(x, y);
  if (!hit || !own) return '';
  let at = hit;
  while (at.shadowRoot) { const inner = at.shadowRoot.elementFromPoint(x, y); if (!inner || inner === at) break; at = inner; }
  const label = own.closest('label');
  if (own.contains(at) || at.contains(own) || own.contains(hit) || (label && label.contains(at)) || own.getRootNode() !== document) return '';
  return (at.tagName.toLowerCase() + ' ' + (at.innerText || at.getAttribute('aria-label') || at.className || '')).trim().slice(0, 80);
}";

/// 返回 ok：已经选中旧内容，等着输入；done：直接设好了；其他：做不了的原因。
const PREPARE_INPUT: &str = "function (text) {
  const el = this.nodeType === 1 ? this : this.parentElement;
  if (el.disabled || el.readOnly) return '这个输入框不可用或只读';
  const tell = () => { el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); };
  if (el.tagName === 'SELECT') {
    const want = [...el.options].find((o) => o.text.trim() === text.trim()) || [...el.options].find((o) => o.value === text);
    if (!want) return '下拉框里没有这一项，有：' + [...el.options].map((o) => o.text.trim()).join('、').slice(0, 500);
    el.value = want.value; tell(); return 'done';
  }
  if (el.tagName === 'INPUT' && ['date', 'time', 'month', 'week', 'datetime-local', 'color', 'range'].includes(el.type)) {
    const before = el.value, set = (v) => Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, v);
    set(text);
    if (el.value !== text) { set(before); return '格式不对，填不进去（类型 ' + el.type + '），日期写成 2026-01-31，时间写成 09:30，还是原来的值：' + before; }
    tell(); return 'done';
  }
  if (el.tagName === 'INPUT' && ['checkbox', 'radio', 'button', 'submit', 'file', 'image', 'reset'].includes(el.type)) return el.type === 'file' ? '还不支持选文件' : '这不是输入框，用 browser_click 点它';
  el.focus();
  if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA') { el.select(); return 'ok'; }
  const area = el.closest('[contenteditable]') || (el.isContentEditable ? el : null);
  if (!area) return '这不是输入框';
  area.focus(); getSelection().selectAllChildren(area); return 'ok';
}";

/// 页面上的一处：编号对应的那一项，或截图上的位置。
pub enum At {
    Item(usize),
    Point(f64, f64),
}

impl Chrome {
    /// 完整的地址。本来就完整的原样返回，由打开时核对。
    /// AI 写的是产品里的路径，不写是首页；提出人写的是网址，省了开头的补上：本机的用 http，别的用 https。
    pub(super) fn address(&self, path: &str) -> String {
        let (path, home) = (path.trim(), self.home());
        if path.starts_with("http://") || path.starts_with("https://") {
            path.into()
        } else if home.is_empty() {
            let host = path.split(['/', ':', '?']).next().unwrap_or_default();
            format!("{}://{path}", if host == "localhost" || host.ends_with(".localhost") || host.starts_with("127.") { "http" } else { "https" })
        } else if path.is_empty() {
            home
        } else {
            format!("{}/{}", origin_of(&home), path.trim_start_matches('/'))
        }
    }

    pub(super) fn ensure_no_dialog(&self) -> Result<()> {
        match self.dialog() {
            Some(d) => bail!("页面弹着框，要先用 browser_dialog 处理：{}“{}”", d.kind, d.message),
            None => Ok(()),
        }
    }

    pub(super) async fn eval(&self, script: &str) -> Result<Value> {
        let Some(done) = self.act("Runtime.evaluate", json!({"expression": script, "returnByValue": true, "awaitPromise": true})).await? else { return Ok(Value::Null) };
        if let Some(e) = done["exceptionDetails"]["exception"]["description"].as_str() {
            bail!("页面里执行出错：{e}");
        }
        Ok(done["result"]["value"].clone())
    }

    /// 当前文档的编号：跳到别的页面就变，页面里自己改网址不变。
    async fn document(&self) -> Result<(String, Value)> {
        let tree = self.send("Page.getFrameTree", json!({})).await?["frameTree"].clone();
        Ok((tree["frame"]["loaderId"].as_str().unwrap_or_default().to_string(), tree))
    }

    /// 读页面：标题、网址、位置，然后一行一项，每项都有编号。
    pub async fn read(&self) -> Result<String> {
        self.ensure_no_dialog()?;
        let (session, _) = self.tab()?;
        let (document, tree) = self.document().await?;
        let mut lines = Vec::new();
        let mut frames = vec![&tree];
        while let Some(frame) = frames.pop() {
            let got = self.send("Accessibility.getFullAXTree", json!({"frameId": frame["frame"]["id"]})).await;
            match got {
                Ok(got) => outline(got["nodes"].as_array().map(Vec::as_slice).unwrap_or_default(), &mut lines),
                Err(e) if std::ptr::eq(frame, &tree) => return Err(e),
                // 别的网站的框架在另一个进程里，读不到；它自己那一行还在
                Err(_) => {}
            }
            frames.extend(frame["childFrames"].as_array().into_iter().flatten().rev());
        }
        let mut text = self.state().await?;
        let place = self.eval("`${Math.round(scrollY)} / ${Math.max(0, document.documentElement.scrollHeight - innerHeight)}`").await?;
        text.push_str(&format!("\n滚动位置：{}\n", place.as_str().unwrap_or("未知")));
        let total = lines.len();
        let (mut shown, mut length) = (0, text.chars().count());
        for (i, (_, line)) in lines.iter().enumerate() {
            let row = format!("\n[{}] {line}", i + 1);
            length += row.chars().count();
            if length > READ_LIMIT {
                break;
            }
            text.push_str(&row);
            shown += 1;
        }
        if shown < total {
            text.push_str(&format!("\n（太长，后面还有 {} 项没列）", total - shown));
        }
        if total == 0 {
            text.push_str("\n（页面上没有能读到的内容，可以截图看看，或用 browser_problems 看有没有报错）");
        }
        lines.truncate(shown);
        *self.refs.lock().unwrap() = Refs { session, document, lines };
        Ok(text)
    }

    /// 一两行说明现在在哪、有没有要处理的事。
    pub async fn state(&self) -> Result<String> {
        if let Some(d) = self.dialog() {
            return Ok(format!("页面弹出了{}：“{}”，先用 browser_dialog 处理", dialog_name(&d.kind), d.message));
        }
        let (_, tabs) = self.tab()?;
        let at = self.eval("[document.title, location.href]").await?;
        let mut text = format!("页面：{}　{}", at[0].as_str().unwrap_or_default(), at[1].as_str().unwrap_or_default());
        if tabs > 1 {
            let number = self.tabs().await.last().map_or(0, |t| t.number);
            text.push_str(&format!("\n开着 {tabs} 个标签页，现在是 {number} 号"));
        }
        if let Some(file) = self.downloads().last() {
            text.push_str(&format!("\n最近下载的文件：{file}"));
        }
        if let Some(blocked) = self.take_blocked() {
            text.push_str(&format!("\n页面想去别的地址，已经拦下：{blocked}"));
        }
        let problems = self.problem_count();
        if problems > 0 {
            text.push_str(&format!("\n有 {problems} 条新的报错，用 browser_problems 看"));
        }
        Ok(text)
    }

    /// 操作之后等页面反应过来。
    pub(super) async fn settle(&self) -> Result<()> {
        tokio::time::sleep(SETTLE).await;
        let began = Instant::now();
        while self.dialog().is_none() && began.elapsed() < LOADING {
            // 正在换页时执行不了，接着等
            if self.eval("document.readyState").await.is_ok_and(|s| s == "complete") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// 编号对应的元素；页面换了就不认。
    async fn target(&self, number: usize) -> Result<(i64, String)> {
        self.ensure_no_dialog()?;
        let (session, _) = self.tab()?;
        let (document, _) = self.document().await?;
        let refs = self.refs.lock().unwrap();
        if refs.lines.is_empty() {
            bail!("还没有读过页面，先用 browser_read");
        }
        if refs.session != session || refs.document != document {
            bail!("{AGAIN}");
        }
        number.checked_sub(1).and_then(|i| refs.lines.get(i)).cloned().with_context(|| format!("没有编号 {number}，只有 1 到 {}", refs.lines.len()))
    }

    /// 在元素上执行一段函数。
    async fn call(&self, node: i64, function: &str, args: Value) -> Result<Value> {
        let object = self.send("DOM.resolveNode", json!({"backendNodeId": node})).await.context(AGAIN)?["object"]["objectId"].clone();
        let args: Vec<Value> = args.as_array().into_iter().flatten().map(|v| json!({"value": v})).collect();
        let done = self.act("Runtime.callFunctionOn", json!({"objectId": object, "functionDeclaration": function, "arguments": args, "returnByValue": true, "userGesture": true})).await?;
        Ok(done.map(|d| d["result"]["value"].clone()).unwrap_or_default())
    }

    /// 滚到看得见的地方，返回中心点。
    async fn center(&self, node: i64) -> Result<(f64, f64)> {
        self.send("DOM.scrollIntoViewIfNeeded", json!({"backendNodeId": node})).await.context(AGAIN)?;
        let got = self.send("DOM.getContentQuads", json!({"backendNodeId": node})).await.context(AGAIN)?;
        let quad: Vec<f64> = got["quads"][0].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        if quad.len() != 8 {
            bail!("这个元素没有显示出来，点不了");
        }
        Ok(((quad[0] + quad[4]) / 2.0, (quad[1] + quad[5]) / 2.0))
    }

    async fn mouse(&self, x: f64, y: f64) -> Result<()> {
        for (kind, buttons) in [("mouseMoved", 0), ("mousePressed", 1), ("mouseReleased", 0)] {
            let button = if kind == "mouseMoved" { "none" } else { "left" };
            if self.act("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1})).await?.is_none() {
                break;
            }
        }
        Ok(())
    }

    /// 点一项，返回点的是什么。
    pub async fn click(&self, number: usize) -> Result<String> {
        let (node, line) = self.target(number).await?;
        let (x, y) = self.center(node).await?;
        let covered = self.call(node, CENTER_COVERED, json!([x, y])).await?;
        if let Some(by) = covered.as_str().filter(|b| !b.is_empty()) {
            bail!("点不到“{line}”：上面盖着别的东西（{by}）");
        }
        self.mouse(x, y).await?;
        self.settle().await?;
        Ok(line)
    }

    /// 给上传文件的输入框选文件。
    pub async fn upload(&self, number: usize, files: &[String]) -> Result<()> {
        let (node, line) = self.target(number).await?;
        self.send("DOM.setFileInputFiles", json!({"files": files, "backendNodeId": node})).await.with_context(|| format!("“{line}”不是上传文件的输入框"))?;
        self.settle().await
    }

    /// 按截图上的位置点：画布里的东西没有编号。
    pub async fn click_at(&self, x: f64, y: f64) -> Result<()> {
        self.ensure_no_dialog()?;
        self.mouse(x, y).await?;
        self.settle().await
    }

    /// 把鼠标停在一项或一个位置上，不点。
    pub async fn hover(&self, at: At) -> Result<String> {
        let (what, x, y) = self.place(at).await?;
        self.act("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": 0})).await?;
        self.settle().await?;
        Ok(what)
    }

    /// 按住从一处拖到另一处。
    pub async fn drag(&self, from: At, to: At) -> Result<()> {
        let ((_, x1, y1), (_, x2, y2)) = (self.place(from).await?, self.place(to).await?);
        let send = async |kind: &str, x: f64, y: f64, buttons: u32| self.act("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": if kind == "mouseMoved" && buttons == 0 { "none" } else { "left" }, "buttons": buttons, "clickCount": 1})).await;
        send("mouseMoved", x1, y1, 0).await?;
        send("mousePressed", x1, y1, 1).await?;
        // 分几步走，页面才认得出是在拖
        for step in 1..=10 {
            let part = f64::from(step) / 10.0;
            send("mouseMoved", x1 + (x2 - x1) * part, y1 + (y2 - y1) * part, 1).await?;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        send("mouseReleased", x2, y2, 0).await?;
        self.settle().await
    }

    async fn place(&self, at: At) -> Result<(String, f64, f64)> {
        match at {
            At::Item(number) => {
                let (node, line) = self.target(number).await?;
                let (x, y) = self.center(node).await?;
                Ok((line, x, y))
            }
            At::Point(x, y) => {
                self.ensure_no_dialog()?;
                Ok((format!("({x}, {y})"), x, y))
            }
        }
    }

    /// 把输入框的内容换成 `text`；下拉框是选那一项。
    pub async fn fill(&self, number: usize, text: &str) -> Result<String> {
        let (node, line) = self.target(number).await?;
        // 填字不经过鼠标，也指给人看填的是哪里。拿不到位置就不指，不影响填
        if let Ok((x, y)) = self.center(node).await {
            self.point(x, y, true);
        }
        let ready = self.call(node, PREPARE_INPUT, json!([text])).await?;
        match ready.as_str() {
            Some("ok") if text.is_empty() => self.press("Backspace").await?,
            Some("ok") => {
                self.act("Input.insertText", json!({"text": text})).await?;
            }
            Some("done") => {}
            Some(why) => bail!("“{line}”：{why}"),
            // 弹了框，由后面的状态说明
            None => {}
        }
        self.settle().await?;
        Ok(line)
    }

    /// 按键，如 `Enter`、`Shift+Tab`、`Meta+a`。
    pub async fn press(&self, keys: &str) -> Result<()> {
        self.ensure_no_dialog()?;
        let mut parts: Vec<&str> = keys.split('+').collect();
        // “+”自己也是一个键
        let last = match parts.pop() {
            Some("") => "+",
            Some(key) => key,
            None => "",
        };
        let mut modifiers = 0;
        for part in parts.into_iter().filter(|p| !p.is_empty()) {
            modifiers |= match part {
                "Alt" | "Option" => 1,
                "Control" | "Ctrl" => 2,
                "Meta" | "Cmd" | "Command" => 4,
                "Shift" => 8,
                _ => bail!("不认识的按键：{keys}"),
            };
        }
        let (key, code, virtual_key, text) = key_of(last).with_context(|| format!("不认识的按键：{keys}。可以用 Enter、Tab、Escape、Backspace、Delete、Space、ArrowUp 等、Home、End、PageUp、PageDown 或单个字符，前面可以加 Shift+、Control+、Alt+、Meta+"))?;
        let mut down = json!({"type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": virtual_key, "modifiers": modifiers});
        // 带 Control、Alt、Meta 的是快捷键，不输出字符
        if modifiers & 7 == 0 && !text.is_empty() {
            down["text"] = json!(text);
        }
        // macOS 上编辑快捷键由系统处理，无界面时要自己说明做什么
        let command = match (modifiers, last) {
            (4, "a") => Some("selectAll"),
            (4, "c") => Some("copy"),
            (4, "x") => Some("cut"),
            (4, "v") => Some("paste"),
            (4, "z") => Some("undo"),
            _ => None,
        };
        if let Some(command) = command {
            down["commands"] = json!([command]);
        }
        if self.act("Input.dispatchKeyEvent", down).await?.is_some() {
            self.act("Input.dispatchKeyEvent", json!({"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": virtual_key, "modifiers": modifiers})).await?;
        }
        Ok(())
    }

    /// 滚动大半屏。给了编号就在那一项上滚（页面里自己带滚动条的区域）。
    pub async fn scroll(&self, down: bool, number: Option<usize>) -> Result<()> {
        self.ensure_no_dialog()?;
        let (x, y) = match number {
            Some(n) => self.center(self.target(n).await?.0).await?,
            None => (self.size().0 / 2.0, self.size().1 / 2.0),
        };
        let distance = self.size().1 * 0.8 * if down { 1.0 } else { -1.0 };
        self.act("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": distance})).await?;
        self.settle().await
    }

    /// 截图，JPEG 的 base64。
    pub async fn screenshot(&self) -> Result<String> {
        self.ensure_no_dialog()?;
        // 按一倍给模型：两倍的图花掉几倍的额度，看样式用不着。clip 按整个文档算，要带上滚动位置
        let view = self.send("Page.getLayoutMetrics", json!({})).await?["cssVisualViewport"].clone();
        let at = |name: &str| view[name].as_f64().unwrap_or(0.0);
        let ratio = self.send("Runtime.evaluate", json!({"expression": "devicePixelRatio", "returnByValue": true})).await?["result"]["value"].as_f64().unwrap_or(1.0);
        let (width, height) = self.size();
        let clip = json!({"x": at("pageX"), "y": at("pageY"), "width": width, "height": height, "scale": 1.0 / ratio});
        let got = self.send("Page.captureScreenshot", json!({"format": "jpeg", "quality": 85, "clip": clip})).await?;
        Ok(got["data"].as_str().context("没有截到图")?.to_string())
    }
}

pub(super) fn dialog_name(kind: &str) -> &'static str {
    match kind {
        "confirm" => "确认框",
        "prompt" => "输入框",
        "beforeunload" => "离开页面的确认",
        _ => "提示框",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outline_lists_text_once_and_everything_can_be_pointed_at() {
        let node = |id: &str, parent: Option<&str>, role: &str, name: &str, children: &[&str]| {
            let mut n = json!({"nodeId": id, "role": {"value": role}, "name": {"value": name}, "childIds": children, "backendDOMNodeId": id.parse::<i64>().unwrap()});
            if let Some(p) = parent {
                n["parentId"] = json!(p);
            }
            n
        };
        let mut nodes = vec![
            node("1", None, "RootWebArea", "订单", &["2", "4", "6", "8"]),
            node("2", Some("1"), "heading", "我的 订单", &["3", "9"]),
            node("3", Some("2"), "StaticText", "我的 订单", &[]),
            node("9", Some("2"), "link", "全部", &[]),
            node("4", Some("1"), "generic", "", &["5"]),
            node("5", Some("4"), "StaticText", "删除", &["7"]),
            node("7", Some("5"), "InlineTextBox", "删除", &[]),
            node("6", Some("1"), "checkbox", "记住", &[]),
            node("8", Some("1"), "textbox", "姓名", &[]),
        ];
        nodes[7]["properties"] = json!([{"name": "checked", "value": {"type": "tristate", "value": "false"}}]);
        nodes[8]["value"] = json!({"value": "张三"});
        nodes[8]["properties"] = json!([{"name": "invalid", "value": {"type": "token", "value": "true"}}]);
        nodes[4]["ignored"] = json!(true);
        let mut out = Vec::new();
        outline(&nodes, &mut out);
        let lines: Vec<&str> = out.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(lines, ["标题“我的 订单”", "链接“全部”", "删除", "复选框“记住” 未选", "输入框“姓名” 值“张三” 填写有误"]);
        assert_eq!(out[2].0, 5, "普通文字也有编号：很多页面用它当按钮");
    }

    #[test]
    fn keys_are_recognised() {
        assert_eq!(key_of("a").unwrap().1, "KeyA");
        assert_eq!(key_of("Enter").unwrap().3, "\r");
        assert!(key_of("回车").is_none() && key_of("").is_none());
    }
}
