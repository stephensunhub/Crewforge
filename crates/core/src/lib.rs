//! Crewforge 核心业务库。不依赖任何 UI 框架，可由命令行或 Tauri 外壳调用。

pub mod actions;
pub mod autopilot;
pub mod keep_awake;
pub mod board;
pub mod bugs;
pub mod closeout;
pub mod cost;
pub mod curate;
pub mod db;
pub mod docs;
pub mod endpoint;
pub mod duties;
pub mod guest;
pub mod interventions;
pub mod lead_actions;
pub mod review_gate;
pub mod rename;
pub mod levels;
pub mod design;
pub mod handover;
pub mod lead_triage;
pub mod maintenance;
pub mod mcp;
pub mod meeting;
pub mod models;
pub mod onboarding;
pub mod memory;
pub mod orchestrator;
pub mod plan;
pub mod planning;
pub mod protocol;
pub mod ruling;
pub mod runner;
pub mod sandbox_net;
pub mod scheduler;
pub mod scheduling;
pub mod standup;
pub mod stuck;
pub mod align;
pub mod shell_env;
pub mod usage;

// 执行部件在 crewforge-engine 里，这里按原来的路径转出，调用方不用改
pub use crewforge_engine::{policy, proc_registry, provider, workspace};
