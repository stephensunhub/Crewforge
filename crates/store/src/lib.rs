//! 不用数据库的存储层。
//!
//! - [`app`]：应用自己的数据（公司、项目清单、事件），TOML / JSONL。
//! - [`scaffold`]：新项目的目录模板、agent-playbook 副本和检查脚本。
//! - [`repo`]：读写项目仓库里的需求、任务、用例、bug。
//! - [`maps`]：业务地图、技术地图的解析和 SVG 生成。
//!
//! 每次读取都直接读文件，手改后下一次读取就能看到。

pub mod app;
mod files;
pub mod maps;
mod markdown;
pub mod repo;
pub mod scaffold;
pub mod settings;
