//! Crewforge 命令行：不开界面建公司、项目、需求，按角色执行（见 v2.rs）。
//!
//! 数据目录：环境变量 CREWFORGE_HOME 下的 v2/，默认在系统数据目录的 Crewforge 里。

mod v2;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((first, rest)) if first == "v2" => v2::main(rest).await,
        _ => v2::main(&[]).await,
    }
}
