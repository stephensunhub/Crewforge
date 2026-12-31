import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Spot, PhonePicture, PhoneTouch, PhoneView, FileChange, BrowserChoices, BrowserElement, BrowserGo, BrowserInput, BrowserView, AgentSession, ArchDetail, UpgradeView, ResumeTarget, Delta, Entry, FileContent, Found, Listing, Chat, ChatDetail, CostGroup, UsageFilter, UsageOverview, UsagePageData, Company, Docs, Standards, Detail, Domain, ModelsPage, Overview, Project, Settings, SettingsPage, Summary, Proposal, Cases, BugItem, TidyView, GatesView, Preflight, ImportView, ImportDetail, ImportConfirmation, UnitDetail, UnitPick, Progress, AiPreview } from "./types";

export const api = {
  overview: () => invoke<Overview>("studio_overview"),
  createCompany: (name: string, description: string) => invoke<Company>("studio_create_company", { name, description }),
  standards: (companyId: string) => invoke<string>("studio_standards", { companyId }),
  setStandards: (companyId: string, content: string) => invoke<void>("studio_set_standards", { companyId, content }),
  createProject: (companyId: string, name: string, description: string, scope: string, path: string) =>
    invoke<Project>("studio_create_project", { companyId, name, description, scope, path }),
  /** 已有的目录：先预检（只看不写），已经是 Crewforge 项目的直接登记 */
  preflightProject: (path: string) => invoke<Preflight>("studio_preflight_project", { path }),
  reconnectProject: (companyId: string, name: string, description: string, scope: string, path: string) =>
    invoke<Project>("studio_reconnect_project", { companyId, name, description, scope, path }),
  /** 导入普通仓库：登记后马上开始只读调查；确认后跑基线 */
  importStart: (companyId: string, name: string, description: string, scope: string, path: string) =>
    invoke<Project>("studio_import_start", { companyId, name, description, scope, path }),
  importView: (projectId: string) => invoke<ImportDetail>("studio_import", { projectId }),
  /** 导入完成后回看；不是导入进来的项目是 null */
  importHistory: (projectId: string) => invoke<ImportView | null>("studio_import_history", { projectId }),
  importSurvey: (projectId: string, comment: string) => invoke<void>("studio_import_survey", { projectId, comment }),
  importConfirm: (projectId: string, confirmation: ImportConfirmation) => invoke<void>("studio_import_confirm", { projectId, confirmation }),
  /** 接入仓库：起草文档并检查，停下等你看差异；comment 是你的意见 */
  importAdopt: (projectId: string, comment: string) => invoke<void>("studio_import_adopt", { projectId, comment }),
  importAccept: (projectId: string) => invoke<void>("studio_import_accept", { projectId }),
  importBaseline: (projectId: string) => invoke<void>("studio_import_baseline", { projectId }),
  /** 公司和项目的基础资料（存在 Crewforge 里，不动项目仓库） */
  updateCompany: (id: string, name: string, description: string) => invoke<Company>("studio_update_company", { id, name, description }),
  deleteCompany: (id: string) => invoke<void>("studio_delete_company", { id }),
  updateProject: (id: string, name: string, description: string, scope: string, companyId: string) => invoke<Project>("studio_update_project", { id, name, description, scope, companyId }),
  deleteProject: (id: string) => invoke<void>("studio_delete_project", { id }),
  requirements: (projectId: string) => invoke<Summary[]>("studio_requirements", { projectId }),
  requirement: (projectId: string, requirement: string) => invoke<Detail>("studio_requirement", { projectId, requirement }),
  createRequirement: (projectId: string, name: string, level: string, goal: string) =>
    invoke<Summary>("studio_create_requirement", { projectId, name, level, goal }),
  advance: (projectId: string, requirement: string) => invoke<void>("studio_advance", { projectId, requirement }),
  confirmSplit: (projectId: string, requirement: string, proposals?: Proposal[]) => invoke<Summary>("studio_confirm_split", { projectId, requirement, proposals: proposals ?? null }),
  cases: (projectId: string, env: string) => invoke<Cases>("studio_cases", { projectId, env }),
  /** 在主目录跑单元测试：给 case 只记这一条，给 requirement 记这个需求的，都不给是全部 */
  runAllCases: (projectId: string, scope: { requirement?: string; case?: string } = {}) => invoke<void>("studio_run_all_cases", { projectId, requirement: scope.requirement ?? null, case: scope.case ?? null }),
  confirmPrereq: (projectId: string, requirement: string, proposals?: Proposal[]) => invoke<Summary>("studio_confirm_prereq", { projectId, requirement, proposals: proposals ?? null }),
  declinePrereq: (projectId: string, requirement: string) => invoke<void>("studio_decline_prereq", { projectId, requirement }),
  declineSplit: (projectId: string, requirement: string) => invoke<void>("studio_decline_split", { projectId, requirement }),
  /** 整理需求：架构师判断每个没结束的需求该撤掉、保留还是要你定 */
  tidy: (projectId: string) => invoke<void>("studio_tidy", { projectId }),
  tidyView: (projectId: string) => invoke<TidyView>("studio_tidy_view", { projectId }),
  /** 撤掉整理建议里勾选的需求，返回撤掉了的 */
  tidyApply: (projectId: string, ids: string[]) => invoke<string[]>("studio_tidy_apply", { projectId, ids }),
  /** 门禁建议：架构师判断还没接入的门禁 */
  gatesReview: (projectId: string) => invoke<void>("studio_gates_review", { projectId }),
  gatesView: (projectId: string) => invoke<GatesView>("studio_gates_view", { projectId }),
  /** 把勾选的门禁建议交给开发在对话里改 */
  gatesApply: (projectId: string, gates: string[]) => invoke<string>("studio_gates_apply", { projectId, gates }),
  /** 把挡住检查的别的需求文档里、主分支上还没有的用例编号去掉“C-” */
  fixCaseRefs: (projectId: string, requirement: string, ids: string[]) => invoke<string[]>("studio_fix_case_refs", { projectId, requirement, ids }),
  /** 看了建议决定保留：这次整理里不再问 */
  tidyKeep: (projectId: string, requirement: string) => invoke<void>("studio_tidy_keep", { projectId, requirement }),
  /** 撤掉架构师建议撤掉（或要你定）的需求；没有建议的后端拒绝 */
  withdraw: (projectId: string, requirement: string) => invoke<string[]>("studio_withdraw", { projectId, requirement }),
  /** 丢弃需求工作区里没提交的改动、中止合并到一半的状态 */
  discardLeftover: (projectId: string, requirement: string) => invoke<string[]>("studio_discard_leftover", { projectId, requirement }),
  /** 逐条定完，带着决定接着做下一步 */
  decide: (projectId: string, requirement: string, answers: Record<string, { choice: string; text: string }>, defaults: string) => invoke<void>("studio_decide", { projectId, requirement, answers, defaults }),
  /** 只清掉工作区里成批的缓存目录，写好的内容留着；对话传它的编号（v1） */
  clearCaches: (projectId: string, requirement: string, dirs: string[]) => invoke<void>("studio_clear_caches", { projectId, requirement, dirs }),
  revise: (projectId: string, requirement: string, role: string, comment: string) =>
    invoke<void>("studio_revise", { projectId, requirement, role, comment }),
  implement: (projectId: string, requirement: string) => invoke<void>("studio_implement", { projectId, requirement }),
  implementTask: (projectId: string, requirement: string, task: string) => invoke<void>("studio_implement_task", { projectId, requirement, task }),
  accept: (projectId: string, requirement: string) => invoke<void>("studio_accept", { projectId, requirement }),
  /** 阻塞的任务其实做完了，只差测试：什么都不改，重跑 */
  retest: (projectId: string, requirement: string) => invoke<void>("studio_retest", { projectId, requirement }),
  unblock: (projectId: string, requirement: string, role: string, comment: string) =>
    invoke<void>("studio_unblock", { projectId, requirement, role, comment }),
  /** 停在实施中或测试时对正在做的角色说话，它接着做 */
  taskSay: (projectId: string, requirement: string, message: string) => invoke<void>("studio_task_say", { projectId, requirement, message }),
  files: (projectId: string, workspace: string) => invoke<Listing>("studio_files", { projectId, workspace }),
  file: (projectId: string, workspace: string, path: string) => invoke<FileContent>("studio_file", { projectId, workspace, path }),
  search: (projectId: string, workspace: string, query: string) => invoke<Found>("studio_search", { projectId, workspace, query }),
  /** 相对主分支改了什么，包括没提交的 */
  changes: (projectId: string, workspace: string) => invoke<FileChange[]>("studio_changes", { projectId, workspace }),
  reveal: (projectId: string, workspace: string, path: string) => invoke<void>("studio_reveal", { projectId, workspace, path }),
  docs: (projectId: string) => invoke<Docs>("studio_docs", { projectId }),
  /** 单元测试页 */
  unitView: (projectId: string, workspace: string) => invoke<UnitDetail>("studio_unit_view", { projectId, workspace }),
  unitDraft: (projectId: string, comment: string) => invoke<void>("studio_unit_draft", { projectId, comment }),
  unitEnable: (projectId: string) => invoke<void>("studio_unit_enable", { projectId }),
  progress: (projectId: string) => invoke<Record<string, Progress>>("studio_progress", { projectId }),
  unitRun: (projectId: string, pick: UnitPick) => invoke<void>("studio_unit_run", { projectId, pick }),
  sessions: (projectId: string) => invoke<AgentSession[]>("studio_sessions", { projectId }),
  upgrade: (projectId: string) => invoke<UpgradeView>("studio_upgrade", { projectId }),
  upgradePrepare: (projectId: string) => invoke<void>("studio_upgrade_prepare", { projectId }),
  upgradeAccept: (projectId: string) => invoke<void>("studio_upgrade_accept", { projectId }),
  upgradeDiscard: (projectId: string) => invoke<void>("studio_upgrade_discard", { projectId }),
  projectStandards: (projectId: string) => invoke<Standards>("studio_project_standards", { projectId }),
  arch: (projectId: string) => invoke<ArchDetail>("studio_arch", { projectId }),
  createScaffold: (projectId: string) => invoke<Summary>("studio_create_scaffold", { projectId }),
  archSend: (projectId: string, message: string) => invoke<void>("studio_arch_send", { projectId, message }),
  /** 没有路径的文件（截图等）存进应用数据目录，返回绝对路径 */
  saveAttachment: async (file: File) => invoke<string>("studio_save_attachment", new Uint8Array(await file.arrayBuffer()), { headers: { "x-name": encodeURIComponent(file.name || "附件") } }),
  /** 剪贴板里 Finder 复制的文件路径；没有就是空的 */
  clipboardFiles: () => invoke<string[]>("studio_clipboard_files"),
  /** 附件图片的字节，用来在对话里显示 */
  readImage: (path: string) => invoke<ArrayBuffer>("studio_read_image", { path }),
  archAccept: (projectId: string) => invoke<void>("studio_arch_accept", { projectId }),
  archCompact: (projectId: string) => invoke<void>("studio_arch_compact", { projectId }),
  archResume: (projectId: string, requirement: string) => invoke<void>("studio_arch_resume", { projectId, requirement }),
  archDecline: (projectId: string, requirement: string) => invoke<void>("studio_arch_decline", { projectId, requirement }),
  taskArchResume: (projectId: string, requirement: string) => invoke<void>("studio_task_arch_resume", { projectId, requirement }),
  taskArchDecline: (projectId: string, requirement: string) => invoke<void>("studio_task_arch_decline", { projectId, requirement }),
  changeRequirement: (projectId: string, requirement: string, change: string) => invoke<void>("studio_change_requirement", { projectId, requirement, change }),
  /** 左侧列表里的对话，最近活动的在前 */
  /** 归档了的需求 */
  archivedRequirements: (projectId: string) => invoke<string[]>("studio_archived_requirements", { projectId }),
  /** 归档或放回来：对话，或已经结束的需求 */
  chatArchive: (projectId: string, chat: string, archived: boolean) => invoke<void>("studio_chat_archive", { projectId, chat, archived }),
  /** 删除对话，找不回来 */
  chatDelete: (projectId: string, chat: string) => invoke<void>("studio_chat_delete", { projectId, chat }),
  chats: (projectId: string) => invoke<Chat[]>("studio_chats", { projectId }),
  reopenDesign: (projectId: string, requirement: string) => invoke<void>("studio_reopen_design", { projectId, requirement }),
  archReassess: (projectId: string, requirement: string) => invoke<void>("studio_arch_reassess", { projectId, requirement }),
  archDiscard: (projectId: string) => invoke<void>("studio_arch_discard", { projectId }),
  /** chat 为空是还没说第一句的新对话，requirement 是它要挂的需求 */
  chat: (projectId: string, chat: string, requirement: string) => invoke<ChatDetail>("studio_chat", { projectId, chat, requirement }),
  /** 返回对话编号：chat 为空时新开一条 */
  chatSend: (projectId: string, chat: string, requirement: string, role: string, message: string) => invoke<string>("studio_chat_send", { projectId, chat, requirement, role, message }),
  /** 对话里这个角色用的厂商和模型，按项目记住；engine 传空恢复跟随“模型”页 */
  chatPick: (projectId: string, role: string, engine: string, model: string) => invoke<void>("studio_chat_pick", { projectId, role, engine, model }),
  chatAccept: (projectId: string, chat: string) => invoke<void>("studio_chat_accept", { projectId, chat }),
  chatClose: (projectId: string, chat: string) => invoke<void>("studio_chat_close", { projectId, chat }),
  chatConvert: (projectId: string, chat: string, name: string) => invoke<Summary>("studio_chat_convert", { projectId, chat, name }),
  respondApproval: (id: string, allow: boolean, answers?: Record<string, string>) => invoke<void>("studio_respond_approval", { id, allow, answers: answers ?? null }),
  /** 跑集成测试：把选中的集成用例交给测试角色，由 AI 逐条操作产品；和用例不一致就提 bug */
  aiTest: (projectId: string, scope: { requirement?: string; case?: string }, left: boolean, first: boolean, env: string) => invoke<void>("studio_ai_test", { projectId, requirement: scope.requirement ?? null, case: scope.case ?? null, left, first, env }),
  aiPreview: (projectId: string, scope: { requirement?: string; case?: string }, left: boolean, env: string) => invoke<AiPreview>("studio_ai_preview", { projectId, requirement: scope.requirement ?? null, case: scope.case ?? null, left, env }),
  caseAccept: (projectId: string, id: string, env: string) => invoke<void>("studio_case_accept", { projectId, case: id, env }),
  integrationDraft: (projectId: string, env: string, comment: string) => invoke<void>("studio_integration_draft", { projectId, env, comment }),
  integrationConfirm: (projectId: string, env: string) => invoke<void>("studio_integration_confirm", { projectId, env }),
  integrationRemove: (projectId: string, env: string) => invoke<void>("studio_integration_remove", { projectId, env }),
  integrationEnable: (projectId: string) => invoke<void>("studio_integration_enable", { projectId }),
  bugs: (projectId: string) => invoke<BugItem[]>("studio_bugs", { projectId }),
  /** 修复：把 bug 交给开发（对话模式），状态改成修复中 */
  bugFix: (projectId: string, bug: string) => invoke<string>("studio_bug_fix", { projectId, bug }),
  bugReopen: (projectId: string, bug: string) => invoke<void>("studio_bug_reopen", { projectId, bug }),
  bugClose: (projectId: string, bug: string) => invoke<void>("studio_bug_close", { projectId, bug }),
  models: () => invoke<ModelsPage>("studio_models"),
  setRole: (role: string, engine: string, model: string) => invoke<void>("studio_set_role", { role, engine, model }),
  setEngineEnabled: (provider: string, enabled: boolean) => invoke<void>("studio_set_engine_enabled", { provider, enabled }),
  addModel: (provider: string, modelId: string, label: string) => invoke<void>("studio_add_model", { provider, modelId, label }),
  setModelEnabled: (provider: string, modelId: string, enabled: boolean) => invoke<void>("studio_set_model_enabled", { provider, modelId, enabled }),
  removeModel: (provider: string, modelId: string) => invoke<void>("studio_remove_model", { provider, modelId }),
  setCopilotProgram: (path: string) => invoke<void>("studio_set_copilot_program", { path }),
  /** 返回给人看的结果（新增几个、有没有要先升级才能用的） */
  discoverClaudeModels: () => invoke<string>("studio_discover_claude_models"),
  discoverCopilotModels: () => invoke<number>("studio_discover_copilot_models"),
  discoverCodexModels: () => invoke<number>("studio_discover_codex_models"),
  discoverAntigravityModels: () => invoke<number>("studio_discover_antigravity_models"),
  installCopilot: () => invoke<string>("studio_install_copilot"),
  settings: () => invoke<SettingsPage>("studio_settings"),
  rules: (key: string) => invoke<string>("studio_rules", { key }),
  saveRules: (key: string, content: string) => invoke<void>("studio_save_rules", { key, content }),
  saveLimits: (s: Settings) =>
    invoke<void>("studio_save_limits", { concurrency: s.concurrency, silenceMinutes: s.silence_minutes, pauseAtPercent: s.pause_at_percent, paused: s.paused, keepAwake: s.keep_awake }),
  checkDomain: (domain: string) => invoke<Domain>("studio_check_domain", { domain }),
  addDomain: (domain: string) => invoke<void>("studio_add_domain", { domain }),
  removeDomain: (domain: string) => invoke<void>("studio_remove_domain", { domain }),
  usageOverview: (filter: UsageFilter) => invoke<UsageOverview>("usage_overview", { filter, tzOffsetMinutes: -new Date().getTimezoneOffset() }),
  usageStats: (filter: UsageFilter, dim: string) => invoke<CostGroup[]>("usage_stats", { filter, dim }),
  usageCalls: (filter: UsageFilter, page: number, pageSize: number) => invoke<UsagePageData>("usage_calls", { filter, page, pageSize }),
  /** 一个会话自己的对话内容 */
  sessionTranscript: (projectId: string, session: string) => invoke<Entry[]>("studio_session_transcript", { projectId, session }),
  transcript: (projectId: string, thread: string) => invoke<Entry[]>("studio_transcript", { projectId, thread }),
  stop: (projectId: string, thread: string) => invoke<boolean>("studio_stop", { projectId, thread }),
  onDelta: (handler: (delta: Delta) => void) => listen<Delta>("studio://delta", (e) => handler(e.payload)),
  /** 项目共用的浏览器和各工作区自己的产品服务。workspace 写 MINE 是我自己的标签页，写需求号、对话号或 aitest 是那个 AI 的 */
  browser: (projectId: string, workspace: string) => invoke<BrowserView>("studio_browser", { projectId, workspace }),
  browserConfirm: (projectId: string, workspace: string, command: string) => invoke<void>("studio_browser_confirm", { projectId, workspace, command }),
  browserService: (projectId: string, workspace: string, action: "start" | "restart" | "stop") => invoke<void>("studio_browser_service", { projectId, workspace, action }),
  browserShow: (projectId: string, workspace: string) => invoke<void>("studio_browser_show", { projectId, workspace }),
  /** 比 after 新的一帧：编号和 JPEG 的 base64；几秒没变化是 null */
  browserResize: (projectId: string, workspace: string, width: number, height: number) => invoke<void>("studio_browser_resize", { projectId, workspace, width, height }),
  browserFrame: (projectId: string, workspace: string, after: number) => invoke<[number, string, [number, number]] | null>("studio_browser_frame", { projectId, workspace, after }),
  browserView: (projectId: string, workspace: string, device: string | null, scheme: string | null) => invoke<void>("studio_browser_view", { projectId, workspace, device, scheme }),
  browserChoices: (projectId: string, workspace: string) => invoke<BrowserChoices | null>("studio_browser_choices", { projectId, workspace }),
  browserChoose: (projectId: string, workspace: string, index: number) => invoke<void>("studio_browser_choose", { projectId, workspace, index }),
  browserFiles: (projectId: string, workspace: string, files: string[]) => invoke<void>("studio_browser_files", { projectId, workspace, files }),
  browserElement: (projectId: string, workspace: string, x: number, y: number) => invoke<BrowserElement | null>("studio_browser_element", { projectId, workspace, x, y }),
  browserReveal: (path: string) => invoke<void>("studio_browser_reveal", { path }),
  browserPointer: (projectId: string, workspace: string) => invoke<Spot | null>("studio_browser_pointer", { projectId, workspace }),
  phonePointer: (projectId: string, workspace: string) => invoke<Spot | null>("studio_phone_pointer", { projectId, workspace }),
  browserInput: (projectId: string, workspace: string, events: BrowserInput[]) => invoke<void>("studio_browser_input", { projectId, workspace, events }),
  browserCopy: (projectId: string, workspace: string, cut: boolean) => invoke<string>("studio_browser_copy", { projectId, workspace, cut }),
  browserGo: (projectId: string, workspace: string, go: BrowserGo) => invoke<void>("studio_browser_go", { projectId, workspace, go }),
  /** 虚拟 iPhone，每个主人一台。workspace 写 MINE 是我自己的，装项目主目录里的代码；其余是那个需求、对话或 AI 测试的 */
  phone: (projectId: string, workspace: string) => invoke<PhoneView>("studio_phone", { projectId, workspace }),
  phoneConfirm: (projectId: string, workspace: string, command: string) => invoke<void>("studio_phone_confirm", { projectId, workspace, command }),
  phoneRun: (projectId: string, workspace: string) => invoke<void>("studio_phone_run", { projectId, workspace }),
  phoneStop: (projectId: string, workspace: string) => invoke<void>("studio_phone_stop", { projectId, workspace }),
  phoneLog: (projectId: string, workspace: string) => invoke<string>("studio_phone_log", { projectId, workspace }),
  /** 现在的画面；和 seen 一样是 null */
  phonePicture: (projectId: string, workspace: string, seen: string) => invoke<PhonePicture | null>("studio_phone_picture", { projectId, workspace, seen }),
  phoneTouch: (projectId: string, workspace: string, touch: PhoneTouch) => invoke<void>("studio_phone_touch", { projectId, workspace, touch }),
  termOpen: (projectId: string, workspace: string, cols: number, rows: number, takeover = false) => invoke<string>("studio_term_open", { projectId, workspace, cols, rows, takeover }),
  termWrite: (id: string, data: string) => invoke<void>("studio_term_write", { id, data }),
  termResize: (id: string, cols: number, rows: number) => invoke<void>("studio_term_resize", { id, cols, rows }),
  termClose: (id: string) => invoke<void>("studio_term_close", { id }),
  resumable: (projectId: string, thread: string) => invoke<ResumeTarget[]>("studio_resumable", { projectId, thread }),
  onTermData: (handler: (out: { id: string; bytes: number[] }) => void) => listen<{ id: string; bytes: number[] }>("term://data", (e) => handler(e.payload)),
  onTermExit: (handler: (id: string) => void) => listen<string>("term://exit", (e) => handler(e.payload)),
  onChanged: (handler: () => void) => listen("studio://changed", handler),
};
