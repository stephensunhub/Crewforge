//! 人这一边：用自己的标签页，也能看 AI 的、直接点。不排在模型的操作后面，模型也不停下来等：AI 主导。

use super::Spot;
use super::chrome::{Chrome, Dialog};
use super::{Host, ServiceState, Space, is_person, key, owner_of, project_of};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;

/// 提出人的无痕标签页共用一份数据，和普通浏览器一样
const PRIVATE: &str = "无痕";
/// 人停手多久后模型接着操作
const LOG_LINES: usize = 200;

/// 找到真正聚焦着的下拉框（同源的内嵌页面和影子树里的也算）
const FOCUSED_SELECT: &str = "let e = document.activeElement; for (;;) { const inner = e?.shadowRoot?.activeElement ?? e?.contentDocument?.activeElement; if (!inner) break; e = inner; } if (!e || e.tagName !== 'SELECT' || e.multiple || e.disabled) return null;";

/// 无界面浏览器弹不出下拉框的选项，由界面自己列出来。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Choices {
    pub options: Vec<String>,
    pub selected: i64,
}

/// 评论时指着的那个元素，位置是 CSS 像素。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Element {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub tag: String,
    pub text: String,
    pub selector: String,
}

const ELEMENT_AT: &str = r#"((x, y) => {
  let e = document.elementFromPoint(x, y);
  while (e?.shadowRoot) { const inner = e.shadowRoot.elementFromPoint(x, y); if (!inner || inner === e) break; e = inner; }
  if (!e) return null;
  const parts = [];
  for (let at = e; at && at.nodeType === 1 && parts.length < 5; at = at.parentElement) {
    if (at.id) { parts.unshift('#' + CSS.escape(at.id)); break; }
    const same = at.parentElement ? [...at.parentElement.children].filter((c) => c.tagName === at.tagName) : [];
    parts.unshift(at.tagName.toLowerCase() + (same.length > 1 ? `:nth-of-type(${same.indexOf(at) + 1})` : ''));
  }
  const r = e.getBoundingClientRect();
  const said = e.getAttribute('aria-label') || e.innerText || e.getAttribute('placeholder') || e.getAttribute('alt') || '';
  return { x: r.x, y: r.y, width: r.width, height: r.height, tag: e.tagName.toLowerCase(), text: said.trim().replace(/\s+/g, ' ').slice(0, 80), selector: parts.join(' > ') };
})"#;

/// 浏览器页上要显示的。
#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    pub service: ServiceState,
    pub log: String,
    pub page: Option<PageState>,
    /// 人正在操作，模型在等
    /// 集成测试：打开的是部署好的产品，没有自己的服务
    pub testing: bool,
    /// 同一个浏览器里 AI 开着的标签页
    pub others: Vec<Other>,
}

/// 一个 AI 正开着的页面或模拟器。
#[derive(Debug, Clone, Serialize)]
pub struct Other {
    /// 工作区：需求号、对话号，或 aitest
    pub workspace: String,
    pub title: String,
    /// 正在执行，不是留着给人看的
    pub working: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PageState {
    pub url: String,
    pub title: String,
    /// (编号, 标题, 无痕的名字)，最后一个是当前的
    pub tabs: Vec<(u64, String, Option<String>)>,
    /// (种类, 文字)
    pub dialog: Option<(String, String)>,
    /// 刚拦下的跳转
    pub blocked: Option<String>,
    /// 页面在等文件：能不能多选
    pub chooser: Option<bool>,
    /// 下载好的文件
    pub downloads: Vec<String>,
    /// 视口和深浅色
    pub device: &'static str,
    pub scheme: &'static str,
}

/// 人在画面上做的一个动作。坐标是页面里的像素。
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    Mouse { phase: Phase, x: f64, y: f64, button: String, buttons: u32, clicks: u32, modifiers: u32 },
    Wheel { x: f64, y: f64, dx: f64, dy: f64, modifiers: u32 },
    Key { down: bool, key: String, code: String, virtual_key: u32, modifiers: u32, text: String },
    /// 输入法正在拼写
    Compose { text: String },
    /// 上屏的文字，也用来粘贴
    Insert { text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Move,
    Down,
    Up,
}

/// 顶上一行的按钮。
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Go {
    Open { url: String },
    Back,
    Forward,
    Reload,
    /// 不写编号是当前的
    CloseTab { #[serde(default)] number: Option<u64> },
    SwitchTab { number: u64 },
    /// 提出人新开一个；不写网址是空白页
    NewTab { #[serde(default)] url: String, #[serde(default)] private: bool },
    Dialog { accept: bool, text: String },
}

impl Input {
    async fn send(&self, c: &Chrome) -> Result<()> {
        let (method, params) = match self {
            Input::Mouse { phase, x, y, button, buttons, clicks, modifiers } => {
                let kind = match phase {
                    Phase::Move => "mouseMoved",
                    Phase::Down => "mousePressed",
                    Phase::Up => "mouseReleased",
                };
                ("Input.dispatchMouseEvent", json!({"type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks, "modifiers": modifiers}))
            }
            Input::Wheel { x, y, dx, dy, modifiers } => ("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "modifiers": modifiers})),
            Input::Key { down, key, code, virtual_key, modifiers, text } => {
                let mut event = json!({"type": if *down { "keyDown" } else { "keyUp" }, "key": key, "code": code, "windowsVirtualKeyCode": virtual_key, "modifiers": modifiers});
                if *down && !text.is_empty() {
                    event["text"] = json!(text);
                }
                // macOS 上编辑快捷键由系统处理，无界面时要自己说明做什么。复制粘贴由界面那边处理
                let command = match (modifiers, key.to_lowercase().as_str()) {
                    (4, "a") => Some("selectAll"),
                    (4, "z") => Some("undo"),
                    (12, "z") => Some("redo"),
                    (4, "backspace") => Some("deleteToBeginningOfLine"),
                    (1, "backspace") => Some("deleteWordBackward"),
                    (4, "arrowleft") => Some("moveToBeginningOfLine"),
                    (4, "arrowright") => Some("moveToEndOfLine"),
                    (1, "arrowleft") => Some("moveWordLeft"),
                    (1, "arrowright") => Some("moveWordRight"),
                    _ => None,
                };
                if let Some(command) = command.filter(|_| *down) {
                    event["commands"] = json!([command]);
                }
                ("Input.dispatchKeyEvent", event)
            }
            Input::Compose { text } => {
                let end = text.encode_utf16().count();
                ("Input.imeSetComposition", json!({"text": text, "selectionStart": end, "selectionEnd": end}))
            }
            Input::Insert { text } => ("Input.insertText", json!({"text": text})),
        };
        c.act(method, params).await.map(|_| ())
    }
}

impl Host {
    /// 开着的浏览器；没开是 None。不等模型正在做的操作。
    fn open_browser(&self, worktree: &Path) -> Result<Option<(Arc<Space>, Arc<Chrome>)>> {
        let space = self.spaces.lock().unwrap().get(&key(worktree)?).cloned();
        let Some(space) = space else { return Ok(None) };
        let chrome = space.chrome.lock().unwrap().clone().filter(|c| c.is_open());
        Ok(chrome.map(|c| (space, c)))
    }

    pub(super) fn browser(&self, worktree: &Path) -> Result<(Arc<Space>, Arc<Chrome>)> {
        self.open_browser(worktree)?.context("浏览器没有开着")
    }

    /// 页面正显示时隔一会取一次。
    pub async fn overview(&self, worktree: &Path) -> Result<Overview> {
        let service = self.service_state(worktree).await?;
        let log = self.service_log(worktree, LOG_LINES)?;
        let space = self.spaces.lock().unwrap().get(&key(worktree)?).cloned();
        if let Some(space) = space {
            space.watch();
        }
        let page = match self.open_browser(worktree)? {
            Some((_, c)) => {
                // 正在关的时候会读不到，当作没开
                let tabs = c.tabs().await;
                match tabs.last().cloned() {
                    Some(now) => Some(PageState { url: now.url, title: now.title, tabs: tabs.into_iter().map(|t| (t.number, t.title, t.private)).collect(), dialog: c.dialog().map(|Dialog { kind, message, .. }| (kind, message)), blocked: c.last_blocked(), chooser: c.chooser(), downloads: c.downloads(), device: c.view().0, scheme: c.view().1 }),
                    _ => None,
                }
            }
            None => None,
        };
        let mut others = Vec::new();
        for (key, space) in self.members(project_of(&key(worktree)?)).into_iter().filter(|(k, _)| !is_person(k)) {
            let chrome = space.chrome.lock().unwrap().clone().filter(|c| c.is_open());
            // 正好在关的跳过
            if let Some(chrome) = chrome
                && let Ok((url, title)) = chrome.address_and_title().await
            {
                others.push(Other { workspace: owner_of(&key).into(), title: if title.is_empty() { url } else { title }, working: space.holds.load(std::sync::atomic::Ordering::SeqCst) > 0 });
            }
        }
        others.sort_by(|a, b| a.workspace.cmp(&b.workspace));
        Ok(Overview { service, log, page, testing: self.is_testing(worktree)?, others })
    }

    /// 人要看画面：浏览器没开就开。AI 的标签页还是空白的就打开它的首页。
    pub async fn show_browser(&self, worktree: &Path) -> Result<()> {
        self.with_chrome(worktree, async |c| {
            let home = c.home();
            if !home.is_empty() && c.address_and_title().await?.0 == "about:blank" { c.open(&home).await } else { Ok(()) }
        })
        .await
    }

    /// 画面跟着面板的大小。AI 的标签页宽度不变，只跟比例。
    pub async fn resize_browser(&self, worktree: &Path, width: u32, height: u32) -> Result<()> {
        let (_, chrome) = self.browser(worktree)?;
        chrome.resize(width, height).await
    }

    /// 比 `after` 新的一帧画面；暂时没有变化返回 None。
    pub async fn frame(&self, worktree: &Path, after: u64) -> Result<Option<(u64, Arc<str>, (u32, u32))>> {
        let (space, chrome) = self.browser(worktree)?;
        space.watch();
        chrome.frame(after).await
    }

    /// 这个主人的鼠标最近在哪。
    pub fn pointer(&self, worktree: &Path) -> Result<Option<Spot>> {
        Ok(self.browser(worktree)?.1.spot())
    }

    /// 人的操作，按顺序送进页面。
    pub async fn input(&self, worktree: &Path, events: &[Input]) -> Result<()> {
        let (space, chrome) = self.browser(worktree)?;
        space.touch();
        // 弹着框时页面收不到，画面上会提示先处理
        if chrome.dialog().is_some() {
            return Ok(());
        }
        for event in events {
            event.send(&chrome).await?;
        }
        Ok(())
    }

    /// 换视口和深浅色，空着的不变。
    pub async fn set_view(&self, worktree: &Path, device: Option<&str>, scheme: Option<&str>) -> Result<()> {
        self.browser(worktree)?.1.set_view(device, scheme).await
    }

    /// 刚点的是下拉框就给出它的选项。
    pub async fn choices(&self, worktree: &Path) -> Result<Option<Choices>> {
        let (_, chrome) = self.browser(worktree)?;
        if chrome.dialog().is_some() {
            return Ok(None);
        }
        let got = chrome.eval(&format!("(() => {{ {FOCUSED_SELECT} return {{ options: [...e.options].map((o) => o.label), selected: e.selectedIndex }}; }})()")).await?;
        Ok(serde_json::from_value(got).ok())
    }

    pub async fn choose(&self, worktree: &Path, index: u32) -> Result<()> {
        let (_, chrome) = self.browser(worktree)?;
        chrome.eval(&format!("(() => {{ {FOCUSED_SELECT} if (e.selectedIndex !== {index}) {{ e.selectedIndex = {index}; e.dispatchEvent(new Event('input', {{ bubbles: true }})); e.dispatchEvent(new Event('change', {{ bubbles: true }})); }} return true; }})()")).await?;
        Ok(())
    }

    pub async fn give_files(&self, worktree: &Path, files: &[String]) -> Result<()> {
        self.browser(worktree)?.1.give_files(files).await
    }

    pub async fn element_at(&self, worktree: &Path, x: f64, y: f64) -> Result<Option<Element>> {
        let (_, chrome) = self.browser(worktree)?;
        chrome.ensure_no_dialog()?;
        let got = chrome.eval(&format!("{ELEMENT_AT}({x}, {y})")).await?;
        Ok(serde_json::from_value(got).ok())
    }

    /// 页面里选中的文字；`cut` 是剪切。密码框里的不给。
    pub async fn copy(&self, worktree: &Path, cut: bool) -> Result<String> {
        let (_, chrome) = self.browser(worktree)?;
        let text = chrome.eval("(() => { const e = document.activeElement; if (e && (e.tagName === 'INPUT' || e.tagName === 'TEXTAREA')) return e.type === 'password' || e.selectionStart === null ? '' : e.value.slice(e.selectionStart, e.selectionEnd); return String(getSelection()); })()").await?;
        let text = text.as_str().unwrap_or_default().to_string();
        if cut && !text.is_empty() {
            chrome.press("Backspace").await?;
        }
        Ok(text)
    }

    pub async fn go(&self, worktree: &Path, go: &Go) -> Result<()> {
        if let Go::NewTab { url, private } = go {
            if !is_person(&key(worktree)?) {
                bail!("AI 的标签页由它自己开，想看别的就开在你自己的标签页里");
            }
            return self.with_chrome(worktree, async |c| {
                // 刚开起来只有一个空白的，直接用它
                let fresh = c.tabs().await.iter().map(|t| t.url.as_str()).eq(["about:blank"]);
                if *private {
                    c.new_private_tab(PRIVATE).await?;
                } else if !fresh || url.is_empty() {
                    c.new_tab().await?;
                }
                if url.is_empty() { Ok(()) } else { c.open(&c.address(url)).await }
            }).await;
        }
        let (space, chrome) = self.browser(worktree)?;
        space.touch();
        if let Go::Dialog { accept, text } = go {
            return chrome.answer_dialog(*accept, Some(text)).await.map(|_| ());
        }
        chrome.ensure_no_dialog()?;
        match go {
            Go::Open { url } => chrome.open(&chrome.address(url)).await,
            Go::Reload => chrome.act("Page.reload", json!({})).await.map(|_| ()),
            Go::CloseTab { number } => {
                let current = chrome.tabs().await.last().map_or(0, |t| t.number);
                chrome.close_tab(number.unwrap_or(current)).await
            }
            Go::SwitchTab { number } => chrome.switch_tab(*number),
            Go::Back | Go::Forward => {
                let history = chrome.send("Page.getNavigationHistory", json!({})).await?;
                let at = history["currentIndex"].as_i64().unwrap_or(0) + if matches!(go, Go::Back) { -1 } else { 1 };
                let entry = usize::try_from(at).ok().and_then(|i| history["entries"].get(i)).filter(|e| e["url"] != "about:blank");
                match entry {
                    Some(entry) => chrome.act("Page.navigateToHistoryEntry", json!({"entryId": entry["id"]})).await.map(|_| ()),
                    // 到头了，和普通浏览器一样没反应
                    None => Ok(()),
                }
            }
            Go::Dialog { .. } | Go::NewTab { .. } => Ok(()),
        }
    }
}
