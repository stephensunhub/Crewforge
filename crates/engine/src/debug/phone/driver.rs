//! 代劳程序：装进模拟器的一个很小的界面测试（源码在 driver/），替我们读界面、点击、输入、截图。
//! 用本机的 Xcode 编译，换了 Xcode 或改了源码会重新编译。

use super::super::Spot;
use std::sync::Mutex;
use super::simctl::Simctl;
use crate::proc_registry;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

const SOURCE: &str = include_str!("driver/Driver.swift");
const PROJECT: &str = include_str!("driver/project.pbxproj");
const SCHEME: &str = include_str!("driver/Driver.xcscheme");
const BUILD: Duration = Duration::from_secs(300);
const READY: Duration = Duration::from_secs(120);
/// 一个动作最多等多久：应用卡死时 XCTest 会一直等
const ANSWER: Duration = Duration::from_secs(45);
const GRACE: Duration = Duration::from_secs(3);

/// 编译好的代劳程序，返回 `.xctestrun`。
pub(super) async fn build(ctl: &Simctl, root: &Path) -> Result<PathBuf> {
    let xcode = ctl.run(&["xcodebuild", "-version"], BUILD).await?;
    let mark = [SOURCE, PROJECT, SCHEME, &xcode].concat().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let all = root.join("tools/simulator-driver");
    let dir = all.join(format!("{mark:016x}"));
    let done = dir.join("built");
    if !done.exists() {
        // 旧版本的和没编译完的都用不上了
        if all.exists() {
            std::fs::remove_dir_all(&all).with_context(|| format!("无法清掉旧的 {}", all.display()))?;
        }
        let schemes = dir.join("Driver.xcodeproj/xcshareddata/xcschemes");
        std::fs::create_dir_all(&schemes)?;
        std::fs::write(dir.join("Driver.swift"), SOURCE)?;
        std::fs::write(dir.join("Driver.xcodeproj/project.pbxproj"), PROJECT)?;
        std::fs::write(schemes.join("Driver.xcscheme"), SCHEME)?;
        let (project, products) = (dir.join("Driver.xcodeproj"), dir.join("dd"));
        ctl.run(
            &["xcodebuild", "-quiet", "-project", &project.to_string_lossy(), "-scheme", "Driver", "-destination", "generic/platform=iOS Simulator", "-derivedDataPath", &products.to_string_lossy(), "build-for-testing"],
            BUILD,
        )
        .await
        .context("编译模拟器的代劳程序失败")?;
        std::fs::write(&done, "")?;
    }
    std::fs::read_dir(dir.join("dd/Build/Products"))?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "xctestrun")).context("没有找到编译好的代劳程序")
}

pub(super) struct Driver {
    group: i32,
    port: u16,
    token: String,
    exited: watch::Receiver<bool>,
    /// 手指最近在哪
    spot: Mutex<Option<Spot>>,
}

impl Driver {
    pub async fn start(ctl: &Simctl, run: &Path, udid: &str) -> Result<Self> {
        // 上次的可能还占着：先结束，端口也每次换新的。没有在运行时会报错，不用管
        let _ = ctl.run(&["simctl", "terminate", udid, "com.crewforge.driver.xctrunner"], GRACE * 5).await;
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).context("没有空闲的端口")?.port();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut cmd = tokio::process::Command::new(&ctl.xcrun);
        cmd.args(["xcodebuild", "test-without-building", "-xctestrun"])
            .arg(run)
            .args(["-destination", &format!("id={udid}"), "-only-testing:Driver/Driver/testServe", "-collect-test-diagnostics", "never"])
            // 前缀会被 xcodebuild 去掉，剩下的传进模拟器
            .envs([("TEST_RUNNER_PORT", port.to_string().as_str()), ("TEST_RUNNER_TOKEN", token.as_str())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        let mut child = cmd.spawn().context("无法启动模拟器的代劳程序")?;
        let group = child.id().context("代劳程序一启动就结束了")? as i32;
        let Some(registered) = proc_registry::register_started(group as u32) else { bail!("应用正在退出") };
        let (tell, exited) = watch::channel(false);
        tokio::spawn(async move {
            // 只关心它结束了
            let _ = child.wait().await;
            proc_registry::stop_group(group, GRACE).await;
            drop(registered);
            tell.send_replace(true);
        });
        let driver = Self { group, port, token, exited, spot: Mutex::default() };
        let deadline = Instant::now() + READY;
        while driver.talk(&json!({"do": "ping"}), Duration::from_secs(5)).await.is_err() {
            if !driver.is_alive() {
                bail!("模拟器的代劳程序启动后就退出了");
            }
            if Instant::now() > deadline {
                bail!("模拟器的代劳程序 {} 秒还没准备好", READY.as_secs());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Ok(driver)
    }

    pub fn is_alive(&self) -> bool {
        !*self.exited.borrow()
    }

    async fn talk(&self, ask: &Value, limit: Duration) -> Result<Value> {
        let mut ask = ask.clone();
        ask["token"] = json!(self.token);
        let exchange = async {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await?;
            stream.write_all(format!("{ask}\n").as_bytes()).await?;
            let mut bytes = Vec::new();
            stream.read_to_end(&mut bytes).await?;
            anyhow::Ok(serde_json::from_slice::<Value>(&bytes)?)
        };
        tokio::time::timeout(limit, exchange).await.context("没有回应")?
    }

    /// 做一个动作。没有回应的就结束它，下次用时重新启动。
    pub async fn ask(&self, ask: Value) -> Result<Value> {
        if matches!(ask["do"].as_str(), Some("tap" | "press" | "swipe")) {
            let at = |name: &str| ask[name].as_f64();
            Spot::record(&self.spot, at("x").unwrap_or(0.0), at("y").unwrap_or(0.0), true, at("x2").zip(at("y2")));
        }
        match self.talk(&ask, ANSWER).await {
            Ok(reply) => match reply["error"].as_str() {
                Some(e) if e.contains("keyboard focus") => bail!("现在没有正在输入的地方"),
                Some(e) => bail!("模拟器没有照做：{}", e.lines().next().unwrap_or_default()),
                None => Ok(reply),
            },
            Err(e) => {
                self.stop();
                Err(e.context("模拟器没有回应，应用可能卡住了。重新运行应用再试"))
            }
        }
    }

    pub fn spot(&self) -> Option<Spot> {
        *self.spot.lock().unwrap()
    }

    pub fn stop(&self) {
        if self.is_alive() {
            proc_registry::kill_now(self.group);
        }
    }
}

impl Drop for Driver {
    fn drop(&mut self) {
        self.stop();
    }
}
