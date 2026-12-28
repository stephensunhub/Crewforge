//! 角色与会话：一个会话只服务一个角色的一件事。
//! 角色只是配置（职责、能写哪些文件、用哪个引擎和模型），项目知识都在仓库文件里。

pub mod ai_test;
pub mod arch;
pub mod bugs;
pub mod assess;
pub mod cases;
pub mod docs;
pub mod files;
pub mod flow;
pub mod gates;
pub mod implement;
pub mod integration;
pub mod import;
pub mod manage;
pub mod legacy_cases;
pub mod maps;
pub mod progress;
pub mod prompt;
pub mod results;
pub mod role;
pub mod session;
pub mod sessions;
pub mod spent;
pub mod standards;
pub mod tidy;
pub mod decisions;
pub mod transcript;
mod turn;
mod twin;
pub mod unit;
pub mod upgrade;
pub mod usage;
pub mod vibe;
