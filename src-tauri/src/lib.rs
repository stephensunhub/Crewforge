//! Tauri 外壳：只做桥接。业务逻辑在 crewforge-studio、crewforge-store 和 crewforge-engine。

mod studio;
mod terminal;

use crewforge_store::app::AppData;

/// 应用数据目录，退出时要用。
struct DataRoot(std::path::PathBuf);

pub fn run() {
    // 从 Finder 启动时 PATH 极简，先还原成用户登录 shell 的 PATH，子进程才找得到 claude、git、python3 等
    crewforge_engine::shell_env::fix_path();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            // 进程登记放在应用数据的上一级（和以前同一个位置），上次崩溃或强退遗留的 CLI 进程先清掉
            let root = AppData::default_root()?;
            let data_dir = root.parent().unwrap_or(&root);
            std::fs::create_dir_all(data_dir)?;
            let _reaped = crewforge_engine::proc_registry::init(data_dir);
            // 各工作区闲置的产品服务和浏览器定时关掉
            let data_root = root.clone();
            tauri::async_runtime::spawn(async move {
                // 上次没关掉的虚拟手机先关掉；没成不影响别的，用到时会报出来
                if let Ok(debug) = crewforge_engine::debug::host(&root) {
                    let _ = debug.tidy_phones().await;
                }
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    // 记录文件坏了时这里打不开，也就没有东西在运行；启动服务时会报出来
                    if let Ok(debug) = crewforge_engine::debug::host(&root) {
                        debug.sweep().await;
                    }
                }
            });
            tauri::Manager::manage(app, DataRoot(data_root));
            let shared = studio::Studio::default();
            tauri::Manager::manage(app, shared.clone());
            tauri::Manager::manage(app, terminal::Terminals::default());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            studio::studio_overview,
            studio::studio_implement,
            studio::studio_implement_task,
            studio::studio_accept,
            studio::studio_unblock,
            studio::studio_task_say,
            studio::studio_retest,
            studio::studio_task_arch_resume,
            studio::studio_task_arch_decline,
            studio::studio_docs,
            studio::studio_project_standards,
            studio::studio_sessions,
            studio::studio_session_transcript,
            studio::studio_upgrade,
            studio::studio_upgrade_prepare,
            studio::studio_upgrade_accept,
            studio::studio_upgrade_discard,
            studio::studio_files,
            studio::studio_transcript,
            studio::studio_stop,
            studio::studio_browser,
            studio::studio_browser_confirm,
            studio::studio_browser_service,
            studio::studio_browser_show,
            studio::studio_browser_resize,
            studio::studio_browser_frame,
            studio::studio_browser_input,
            studio::studio_browser_pointer,
            studio::studio_browser_view,
            studio::studio_browser_choices,
            studio::studio_browser_choose,
            studio::studio_browser_files,
            studio::studio_browser_element,
            studio::studio_browser_reveal,
            studio::studio_phone_pointer,
            studio::studio_browser_copy,
            studio::studio_browser_go,
            studio::studio_phone,
            studio::studio_phone_confirm,
            studio::studio_phone_run,
            studio::studio_phone_stop,
            studio::studio_phone_log,
            studio::studio_phone_picture,
            studio::studio_phone_touch,
            studio::studio_term_open,
            studio::studio_term_write,
            studio::studio_term_resize,
            studio::studio_term_close,
            studio::studio_resumable,
            studio::studio_file,
            studio::studio_search,
            studio::studio_changes,
            studio::studio_reveal,
            studio::studio_arch,
            studio::studio_create_scaffold,
            studio::studio_arch_send,
            studio::studio_save_attachment,
            studio::studio_clipboard_files,
            studio::studio_read_image,
            studio::studio_arch_accept,
            studio::studio_arch_compact,
            studio::studio_arch_discard,
            studio::studio_arch_resume,
            studio::studio_arch_decline,
            studio::studio_reopen_design,
            studio::studio_change_requirement,
            studio::studio_chats,
            studio::studio_archived_requirements,
            studio::studio_chat_archive,
            studio::studio_chat_delete,
            studio::studio_chat,
            studio::studio_chat_send,
            studio::studio_chat_accept,
            studio::studio_chat_pick,
            studio::studio_chat_close,
            studio::studio_chat_convert,
            studio::studio_models,
            studio::studio_set_role,
            studio::studio_set_engine_enabled,
            studio::studio_add_model,
            studio::studio_set_model_enabled,
            studio::studio_remove_model,
            studio::studio_set_copilot_program,
            studio::studio_discover_claude_models,
            studio::studio_discover_copilot_models,
            studio::studio_discover_codex_models,
            studio::studio_discover_antigravity_models,
            studio::studio_install_copilot,
            studio::studio_settings,
            studio::studio_save_limits,
            studio::studio_rules,
            studio::studio_save_rules,
            studio::studio_check_domain,
            studio::studio_add_domain,
            studio::studio_remove_domain,
            studio::studio_create_company,
            studio::studio_standards,
            studio::studio_set_standards,
            studio::studio_create_project,
            studio::studio_preflight_project,
            studio::studio_reconnect_project,
            studio::studio_import_start,
            studio::studio_import,
            studio::studio_import_history,
            studio::studio_import_survey,
            studio::studio_import_confirm,
            studio::studio_import_baseline,
            studio::studio_import_adopt,
            studio::studio_import_accept,
            studio::studio_requirements,
            studio::studio_requirement,
            studio::studio_create_requirement,
            studio::studio_advance,
            studio::studio_confirm_split,
            studio::studio_decline_split,
            studio::studio_confirm_prereq,
            studio::studio_decide,
            studio::studio_cases,
            studio::studio_run_all_cases,
            studio::studio_ai_test,
            studio::studio_ai_preview,
            studio::studio_case_accept,
            studio::studio_integration_draft,
            studio::studio_integration_enable,
            studio::studio_integration_confirm,
            studio::studio_integration_remove,
            studio::studio_bugs,
            studio::studio_bug_fix,
            studio::studio_bug_close,
            studio::studio_bug_reopen,
            studio::studio_arch_reassess,
            studio::studio_decline_prereq,
            studio::studio_withdraw,
            studio::studio_discard_leftover,
            studio::studio_clear_caches,
            studio::studio_tidy,
            studio::studio_tidy_view,
            studio::studio_tidy_apply,
            studio::studio_tidy_keep,
            studio::studio_fix_case_refs,
            studio::studio_gates_review,
            studio::studio_unit_view,
            studio::studio_unit_draft,
            studio::studio_unit_enable,
            studio::studio_unit_run,
            studio::studio_progress,
            studio::studio_gates_view,
            studio::studio_gates_apply,
            studio::studio_update_company,
            studio::studio_delete_company,
            studio::studio_update_project,
            studio::studio_delete_project,
            studio::studio_revise,
            studio::studio_respond_approval,
            studio::usage_overview,
            studio::usage_stats,
            studio::usage_calls,
        ])
        .build(tauri::generate_context!())
        .expect("启动 Crewforge 失败")
        .run(|app, event| {
            // 应用退出：把 CLI 进程、各工作区的产品服务和浏览器、终端一起终止，不留下还在改文件的孤儿
            if let tauri::RunEvent::Exit = event {
                crewforge_engine::proc_registry::terminate_all();
                if let Some(root) = tauri::Manager::try_state::<DataRoot>(app)
                    && let Ok(debug) = crewforge_engine::debug::host(&root.0)
                {
                    debug.shut_phones_on_exit();
                }
                if let Some(terminals) = tauri::Manager::try_state::<terminal::Terminals>(app) {
                    terminals.close_all();
                }
            }
        });
}
