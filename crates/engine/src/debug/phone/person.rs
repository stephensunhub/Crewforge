//! 人这一边：看手机画面、直接操作、接手。和模型用的是同一台，不排在模型的操作后面。

use super::super::Spot;
use super::driver::Driver;
use super::{Phone, PhoneState};
use crate::debug::{Host, Other, Space, is_person, key, owner_of, project_of};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// 人停手多久后模型接着操作。一个动作本身要半秒到一秒，比浏览器长一些
const HANDS_OFF: Duration = Duration::from_secs(5);
const LOG_LINES: usize = 200;

/// 模拟器页上要显示的。
#[derive(Debug, Clone, Serialize)]
pub struct PhoneOverview {
    pub state: PhoneState,
    /// 编译输出
    pub log: String,
    /// 人正在操作，模型在等
    pub person: bool,
    /// 这个项目里 AI 正在用、或用完还开着的
    pub others: Vec<Other>,
}

/// 一帧画面。
#[derive(Debug, Clone, Serialize)]
pub struct Picture {
    /// 内容的指纹：没变就不用再传
    pub mark: String,
    /// JPEG 的 base64
    pub data: String,
    /// 操作用的坐标范围，和图片像素不同
    pub width: f64,
    pub height: f64,
}

/// 人在画面上做的一个动作。
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Touch {
    /// `hold` 是按住的秒数
    Tap { x: f64, y: f64, hold: f64 },
    Swipe { x: f64, y: f64, x2: f64, y2: f64 },
    /// 先往回删 `clear` 个字，再输入
    Type { clear: u32, text: String },
    Home,
}

impl Phone {
    pub(super) fn person_is_busy(&self) -> bool {
        self.person.lock().unwrap().is_some_and(|at| at.elapsed() < HANDS_OFF)
    }

    /// 人动过手：模型等着，之前读到的编号作废。
    fn took_over(&self) {
        *self.person.lock().unwrap() = Some(Instant::now());
        self.seen.lock().unwrap().touch();
    }
}

impl Host {
    fn hands_on(&self, worktree: &Path) -> Result<(Arc<Space>, Arc<Driver>)> {
        let space = self.spaces.lock().unwrap().get(&key(worktree)?).cloned();
        let space = space.filter(|s| s.phone.running.load(Ordering::SeqCst)).context("应用没有在运行")?;
        let driver = space.phone.driver.lock().unwrap().clone().filter(|d| d.is_alive()).context("模拟器断开了，重新编译运行一次")?;
        Ok((space, driver))
    }

    /// 页面正显示时隔一会取一次。
    pub fn phone_overview(&self, worktree: &Path) -> Result<PhoneOverview> {
        let state = self.phone_state(worktree)?;
        let space = self.spaces.lock().unwrap().get(&key(worktree)?).cloned();
        let others = self.other_phones(project_of(&key(worktree)?));
        let Some(space) = space else { return Ok(PhoneOverview { state, log: String::new(), person: false, others }) };
        space.watch();
        Ok(PhoneOverview { state, log: space.phone.tail(LOG_LINES), person: space.phone.person_is_busy(), others })
    }

    fn other_phones(&self, project: &str) -> Vec<Other> {
        let on = |p: &Phone| p.working.load(Ordering::SeqCst) || p.running.load(Ordering::SeqCst);
        let mut found: Vec<Other> = self
            .members(project)
            .into_iter()
            .filter(|(k, s)| !is_person(k) && on(&s.phone))
            .map(|(k, s)| {
                let making = s.phone.working.load(Ordering::SeqCst);
                let title = if making { format!("正在{}", s.phone.step.lock().unwrap()) } else { String::new() };
                Other { workspace: owner_of(&k).into(), title, working: making || s.holds.load(Ordering::SeqCst) > 0 }
            })
            .collect();
        found.sort_by(|a, b| a.workspace.cmp(&b.workspace));
        found
    }

    /// 现在的画面；和 `seen` 一样就返回 None。
    pub async fn phone_picture(&self, worktree: &Path, seen: &str) -> Result<Option<Picture>> {
        let (space, driver) = self.hands_on(worktree)?;
        space.watch();
        let shot = driver.ask(json!({"do": "shot"})).await?;
        let data = shot["data"].as_str().context("没有取到画面")?;
        let mut hasher = DefaultHasher::new();
        data.hash(&mut hasher);
        let mark = format!("{:016x}", hasher.finish());
        Ok((mark != seen).then(|| Picture { mark, data: data.into(), width: shot["width"].as_f64().unwrap_or(0.0), height: shot["height"].as_f64().unwrap_or(0.0) }))
    }

    /// 这台手机上手指最近在哪。
    pub fn phone_pointer(&self, worktree: &Path) -> Result<Option<Spot>> {
        Ok(self.hands_on(worktree)?.1.spot())
    }

    pub async fn touch_phone(&self, worktree: &Path, touch: &Touch) -> Result<()> {
        let (space, driver) = self.hands_on(worktree)?;
        space.phone.took_over();
        space.touch();
        let ask = match touch {
            Touch::Tap { x, y, hold } if *hold > 0.5 => json!({"do": "press", "x": x, "y": y, "seconds": hold.min(5.0)}),
            Touch::Tap { x, y, .. } => json!({"do": "tap", "x": x, "y": y}),
            Touch::Swipe { x, y, x2, y2 } => json!({"do": "swipe", "x": x, "y": y, "x2": x2, "y2": y2}),
            Touch::Type { clear, text } => json!({"do": "type", "clear": clear, "text": text}),
            Touch::Home => json!({"do": "home"}),
        };
        let done = driver.ask(ask).await;
        // 做完才算停手
        space.phone.took_over();
        done.map(|_| ())
    }

    /// 人正在操作手机时模型先等着；等太久就告诉它。
    pub(in crate::debug) async fn wait_for_hands(&self, worktree: &Path, patience: Duration) -> Result<()> {
        let Some(space) = self.spaces.lock().unwrap().get(&key(worktree)?).cloned() else { return Ok(()) };
        let began = Instant::now();
        while space.phone.person_is_busy() {
            anyhow::ensure!(began.elapsed() < patience, "提出人正在操作手机。先做别的，过一会再试；接着用之前要重新读界面");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(())
    }
}
