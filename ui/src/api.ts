import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { ask, open } from "@tauri-apps/plugin-dialog";
import type { DocVersion, Bug, BugInput, SpecView, Schedule, ProjectOverview, TimelineView } from "./types";
import type {
  RenameReport, HandoverPrep, HandoverReport,
  ApprovalReq, Company, Employee, EmployeeCard, EventRow, Member, MergeOutcome, Project,
  ProjectRole, ProjectSummary, RepoStatus, TaskView, IssueView, PendingDecision, Memory, OnboardingState, CostReport, ScanReport, BaselineCommand, CheckReport, StoredCheck, ActionItem, PlanViewData, PlanItemInput, SchedStatus, SchedulerConfig, Meeting, MeetingDetail, MeetingKind, CallPage, Duties, DocFile, DocsPublish, Curated, AutopilotRun, AutopilotStatus, ModelsOverview, UsageFilter, UsageOverview, UsagePageData, CostGroup, SessionsView, EndedProject, DiscardReport, GoalProposal, AlignConfig, AlignOverviewRow, Activity, SandboxDomains, DomainCheck, StuckItem, BlockedMerge, AutopilotConfig, InterventionReport, LogRun, Endpoint, EndpointInput, EndpointTest,
} from "./types";

export const api = {
  // 公司
  companies: () => invoke<Company[]>("list_companies"),
  createCompany: (name: string) => invoke<Company>("create_company", { name }),
  updateCompany: (id: number, name: string, description: string, conventions: string) =>
    invoke<void>("update_company", { id, name, description, conventions }),
  // 员工（公司级）
  employees: () => invoke<Employee[]>("list_employees"),
  employeeCards: () => invoke<EmployeeCard[]>("employee_cards"),
  addEmployee: (companyId: number, name: string, role: string, persona: string, provider?: string, model?: string) => invoke<Employee>("add_employee", { companyId, name, role, persona, provider: provider ?? null, model: model ?? null }),
  updateEmployee: (id: string, role: string, persona: string, provider: string, model: string) => invoke<void>("update_employee", { id, role, persona, provider, model }),
  archiveEmployee: (id: string) => invoke<void>("archive_employee", { id }),
  // 项目
  projects: () => invoke<ProjectSummary[]>("list_projects"),
  createProject: (companyId: number, name: string, description: string, path: string, initGit: boolean, importExisting: boolean) =>
    invoke<Project>("create_project", { companyId, name, description, path, initGit, importExisting }),
  updateProject: (id: string, name: string, description: string) => invoke<void>("update_project", { id, name, description }),
  leadTriageActions: (projectId: string) => invoke<string | null>("lead_triage_actions", { projectId }),
  leadHandleActions: (projectId: string) => invoke<string[]>("lead_handle_actions", { projectId }),
  endProject: (id: string, kind: "completed" | "archived", reason: string) => invoke<void>("end_project", { id, kind, reason }),
  discardProject: (id: string, confirmName: string, deleteFolder: boolean, confirmDir: string) => invoke<DiscardReport>("discard_project", { id, confirmName, deleteFolder, confirmDir }),
  endedProjects: () => invoke<EndedProject[]>("list_ended_projects"),
  restoreProject: (id: string) => invoke<void>("restore_project", { id }),
  archiveProject: (id: string) => invoke<void>("archive_project", { id }),
  // 项目成员
  members: (projectId: string) => invoke<Member[]>("list_members", { projectId }),
  addMember: (projectId: string, employeeId: string, role: ProjectRole) => invoke<void>("add_member", { projectId, employeeId, role }),
  setMemberRole: (projectId: string, employeeId: string, role: ProjectRole) => invoke<void>("set_member_role", { projectId, employeeId, role }),
  removeMember: (projectId: string, employeeId: string) => invoke<[number, number]>("remove_member", { projectId, employeeId }),
  renameEmployee: (id: string, newName: string) => invoke<RenameReport>("rename_employee", { id, newName }),
  setEmployeeLevelCap: (id: string, cap: number) => invoke<void>("set_employee_level_cap", { id, cap }),
  employeeLevels: () => invoke<[string, number][]>("employee_levels"),
  handoverCandidates: (fromId: string) => invoke<Employee[]>("handover_candidates", { fromId }),
  handoverPrepare: (projectId: string, fromId: string, toId: string, role: string, askSummary: boolean) => invoke<HandoverPrep>("handover_prepare", { projectId, fromId, toId, role, askSummary }),
  handoverExecute: (projectId: string, fromId: string, toId: string, role: string, summary: string, after: string, work: string) => invoke<HandoverReport>("handover_execute", { projectId, fromId, toId, role, summary, after, work }),
  memberPendingWork: (projectId: string, employeeId: string) => invoke<[number, number]>("member_pending_work", { projectId, employeeId }),
  // 成本与额度
  modelsOverview: () => invoke<ModelsOverview>("models_overview"),
  setProviderEnabled: (provider: string, enabled: boolean) => invoke<void>("set_provider_enabled", { provider, enabled }),
  addModel: (provider: string, modelId: string, label: string) => invoke<void>("add_model", { provider, modelId, label }),
  setModelEnabled: (provider: string, modelId: string, enabled: boolean) => invoke<void>("set_model_enabled", { provider, modelId, enabled }),
  removeModel: (provider: string, modelId: string) => invoke<void>("remove_model", { provider, modelId }),
  applyRecommendedModels: () => invoke<number>("apply_recommended_models"),
  setPurposeModel: (provider: string, purpose: string, model: string) => invoke<void>("set_purpose_model", { provider, purpose, model }),
  discoverCopilotModels: () => invoke<number>("discover_copilot_models"),
  dirHasContent: (path: string) => invoke<boolean>("dir_has_content", { path }),
  getAutopilotResume: (projectId: string) => invoke<boolean>("get_autopilot_resume", { projectId }),
  setAutopilotResume: (projectId: string, enabled: boolean) => invoke<void>("set_autopilot_resume", { projectId, enabled }),
  employeeActivities: () => invoke<Activity[]>("employee_activities"),
  employeeLog: (id: string, limit: number) => invoke<LogRun[]>("employee_log", { id, limit }),
  planWaiting: (projectId: string) => invoke<Record<string, string[]>>("plan_waiting", { projectId }),
  getSandboxDomains: () => invoke<SandboxDomains>("get_sandbox_domains"),
  checkSandboxDomain: (domain: string) => invoke<DomainCheck>("check_sandbox_domain", { domain }),
  addSandboxDomain: (domain: string) => invoke<string>("add_sandbox_domain", { domain }),
  removeSandboxDomain: (domain: string) => invoke<void>("remove_sandbox_domain", { domain }),
  interventions: (companyId: number, days: number, category: string | null) => invoke<InterventionReport>("interventions", { companyId, days, category }),
  recordUiError: (text: string) => invoke<void>("record_ui_error", { text }),
  addInterventionNote: (projectId: string | null, text: string) => invoke<void>("add_intervention_note", { projectId, text }),
  blockedMerges: () => invoke<BlockedMerge[]>("blocked_merges"),
  stuckItems: () => invoke<StuckItem[]>("stuck_items"),
  /** 加入沙箱白名单：先检查，共享托管域名要用户确认风险；返回是否已加入 */
  addSandboxDomainChecked: async (domain: string): Promise<boolean> => {
    const c = await invoke<DomainCheck>("check_sandbox_domain", { domain });
    if (c.already) return true;
    const ok = await ask(`把 ${c.domain} 加入沙箱网络白名单？\n\n加入后，所有员工的命令都可以连接它。${c.warning ? `\n\n⚠ ${c.warning}` : ""}`, { title: "加入白名单", kind: "warning", okLabel: "加入", cancelLabel: "取消" });
    if (!ok) return false;
    await invoke<string>("add_sandbox_domain", { domain: c.domain });
    return true;
  },
  listEndpoints: () => invoke<Endpoint[]>("list_endpoints"),
  addEndpoint: (input: EndpointInput) => invoke<Endpoint>("add_endpoint", { input }),
  updateEndpoint: (id: string, input: EndpointInput) => invoke<void>("update_endpoint", { id, input }),
  setEndpointEnabled: (id: string, enabled: boolean) => invoke<void>("set_endpoint_enabled", { id, enabled }),
  removeEndpoint: (id: string) => invoke<void>("remove_endpoint", { id }),
  setEmployeeEndpoint: (id: string, endpointId: string | null, model: string) => invoke<void>("set_employee_endpoint", { id, endpointId, model }),
  testEndpoint: (baseUrl: string, model: string, token: string | null, id: string | null) => invoke<EndpointTest>("test_endpoint", { baseUrl, model, token, id }),
  discoverEndpointModels: (baseUrl: string, token: string | null = null, id: string | null = null) => invoke<string[]>("discover_endpoint_models", { baseUrl, token, id }),
  installCopilot: () => invoke<string>("install_copilot"),
  setCopilotProgram: (path: string) => invoke<void>("set_copilot_program", { path }),
  usageOverview: (filter: UsageFilter) => invoke<UsageOverview>("usage_overview", { filter, tzOffsetMinutes: -new Date().getTimezoneOffset() }),
  usageStats: (filter: UsageFilter, dim: string) => invoke<CostGroup[]>("usage_stats", { filter, dim }),
  usageSessions: () => invoke<SessionsView>("usage_sessions"),
  usageCalls: (filter: UsageFilter, page: number, pageSize: number) => invoke<UsagePageData>("usage_calls", { filter, page, pageSize }),
  listDocs: (projectId: string) => invoke<DocFile[]>("list_docs", { projectId }),
  docHistory: (projectId: string, path: string) => invoke<DocVersion[]>("doc_history", { projectId, path }),
  docVersionDiff: (projectId: string, path: string, commit: string) => invoke<string>("doc_version_diff", { projectId, path, commit }),
  readDoc: (projectId: string, path: string) => invoke<string>("read_doc", { projectId, path }),
  leadUpdateDocs: (projectId: string) => invoke<DocsPublish>("lead_update_docs", { projectId }),
  leadCurateMemory: (projectId: string) => invoke<Curated>("lead_curate_memory", { projectId }),
  leadDraftPlan: (projectId: string) => invoke<number>("lead_draft_plan", { projectId }),
  startAutopilot: (projectId: string, maxCalls: number, maxMinutes: number) => invoke<AutopilotRun>("start_autopilot", { projectId, maxCalls, maxMinutes }),
  pauseAutopilot: (projectId: string) => invoke<void>("pause_autopilot", { projectId }),
  stopAutopilot: (projectId: string) => invoke<void>("stop_autopilot", { projectId }),
  getAutopilotConfig: (projectId: string) => invoke<AutopilotConfig>("get_autopilot_config", { projectId }),
  setAutopilotConfig: (projectId: string, c: AutopilotConfig) => invoke<void>("set_autopilot_config", { projectId, maxCalls: c.max_calls, maxMinutes: c.max_minutes, autoContinue: c.auto_continue, maxBatches: c.max_batches, standupBlocks: c.standup_blocks }),
  autopilotStatus: (projectId: string) => invoke<AutopilotStatus>("autopilot_status", { projectId }),
  myDuties: (projectId: string) => invoke<Duties>("my_duties", { projectId }),
  costCalls: (a: { days: number | null; employeeId: string | null; projectId: string | null; purpose: string | null; provider: string | null; onlyErrors: boolean; limit: number; offset: number }) => invoke<CallPage>("cost_calls", a),
  costReport: (days: number | null) => invoke<CostReport>("cost_report", { days, tzOffsetMinutes: -new Date().getTimezoneOffset() }),
  // 旧项目导入
  onboardingState: (projectId: string) => invoke<OnboardingState>("onboarding_state", { projectId }),
  runScan: (projectId: string) => invoke<ScanReport>("run_scan", { projectId }),
  runBaseline: (projectId: string, commands: BaselineCommand[]) => invoke<void>("run_baseline", { projectId, commands }),
  evaluateProject: (projectId: string, kind: "architect" | "qa", employeeId: string) => invoke<void>("evaluate_project", { projectId, kind, employeeId }),
  confirmOnboarding: (projectId: string, skipBaseline: boolean) => invoke<void>("confirm_onboarding", { projectId, skipBaseline }),
  checkTask: (taskId: string) => invoke<CheckReport>("check_task", { taskId }),
  latestTaskCheck: (taskId: string) => invoke<StoredCheck | null>("latest_task_check", { taskId }),
  // 议题
  issues: (projectId: string) => invoke<IssueView[]>("list_issues", { projectId }),
  pendingDecisions: () => invoke<PendingDecision[]>("pending_decisions"),
  pendingProposals: () => invoke<PendingDecision[]>("pending_proposals"),
  createIssue: (a: { projectId: string; title: string; summary: string; kind: string; highRisk: boolean; ownerId: string | null; supersedes: string | null }) =>
    invoke<void>("create_issue", a),
  addOption: (issueId: string, title: string, description: string) => invoke<void>("add_issue_option", { issueId, title, description }),
  setIssueStatus: (id: string, status: string) => invoke<void>("set_issue_status", { id, status }),
  decideIssue: (id: string, chosenOption: string | null, decision: string, reason: string, rejectedReasons: Record<string, string>) =>
    invoke<void>("decide_issue", { id, chosenOption, decision, reason, rejectedReasons }),
  // 会议
  meetings: (projectId: string) => invoke<Meeting[]>("list_meetings", { projectId }),
  meetingDetail: (id: string) => invoke<MeetingDetail>("meeting_detail", { id }),
  createMeeting: (a: { projectId: string; kind: MeetingKind; title: string; hostId: string | null; taskId: string | null; issueIds: string[]; maxAgentReplies: number }) =>
    invoke<Meeting>("create_meeting", a),
  linkMeetingIssue: (meetingId: string, issueId: string) => invoke<void>("link_meeting_issue", { meetingId, issueId }),
  postMeetingMessage: (meetingId: string, content: string) => invoke<string[]>("post_meeting_message", { meetingId, content }),
  draftMinutes: (meetingId: string) => invoke<void>("draft_minutes", { meetingId }),
  saveMinutes: (id: string, minutes: string) => invoke<void>("save_minutes", { id, minutes }),
  closeMeeting: (id: string) => invoke<void>("close_meeting", { id }),
  getAlignConfig: (projectId: string) => invoke<AlignConfig>("get_align_config", { projectId }),
  setAlignConfig: (projectId: string, enabled: boolean, intervalHours: number, hostId: string | null) => invoke<void>("set_align_config", { projectId, enabled, intervalHours, hostId }),
  alignOverview: () => invoke<AlignOverviewRow[]>("align_overview"),
  startStandup: (projectId: string) => invoke<Meeting>("start_standup", { projectId }),
  inviteGuest: (meetingId: string, name: string, brief: string, hours?: number) => invoke<void>("invite_guest", { meetingId, name, brief, hours: hours ?? null }),
  endGuest: (meetingId: string, employeeId: string) => invoke<void>("end_guest", { meetingId, employeeId }),
  // 记忆
  memories: (f: { layer?: string; companyId?: number; projectId?: string; employeeId?: string; status?: string; query?: string }) =>
    invoke<Memory[]>("list_memories", { layer: f.layer ?? null, companyId: f.companyId ?? null, projectId: f.projectId ?? null, employeeId: f.employeeId ?? null, status: f.status ?? null, query: f.query ?? null }),
  addMemory: (a: { layer: string; companyId: number | null; projectId: string | null; employeeId: string | null; kind: string; title: string; content: string; scope: string }) =>
    invoke<Memory>("add_memory", a),
  updateMemory: (id: string, title: string, content: string, scope: string) => invoke<void>("update_memory", { id, title, content, scope }),
  verifyMemory: (id: string) => invoke<void>("verify_memory", { id }),
  expireMemory: (id: string, reason: string) => invoke<void>("expire_memory", { id, reason }),
  deleteMemory: (id: string) => invoke<void>("delete_memory", { id }),
  promoteMemory: (id: string, employeeId: string) => invoke<void>("promote_memory", { id, employeeId }),
  saveLessons: (meetingId: string) => invoke<number>("save_meeting_lessons", { meetingId }),
  unverifiedCounts: () => invoke<[string, string, number][]>("unverified_counts"),
  previewRetrieval: (projectId: string | null, employeeId: string, text: string) =>
    invoke<Memory[]>("preview_retrieval", { projectId, employeeId, text }),
  // 长期维护：bug、功能规格、定时任务、公司总览
  reportBug: (projectId: string, bug: BugInput) => invoke<string>("report_bug", { projectId, bug }),
  listSpecs: (projectId: string) => invoke<SpecView[]>("list_specs", { projectId }),
  listBugs: (projectId: string) => invoke<Bug[]>("list_bugs", { projectId }),
  setBugPriority: (id: string, priority: number) => invoke<void>("set_bug_priority", { id, priority }),
  setBugOwner: (id: string, ownerId: string) => invoke<void>("set_bug_owner", { id, ownerId }),
  resolveBug: (id: string, status: string, reason: string) => invoke<void>("resolve_bug", { id, status, reason }),
  reopenBug: (id: string, reason: string) => invoke<void>("reopen_bug", { id, reason }),
  submitRequirement: (projectId: string, title: string, brief: string, humanTech: string, rtype: string, adoptNow: boolean) =>
    invoke<string>("submit_requirement", { projectId, title, brief, humanTech, rtype, adoptNow }),
  adoptRequirement: (id: string) => invoke<void>("adopt_requirement", { id }),
  decideRequirement: (id: string, decision: string, reason: string) => invoke<void>("decide_requirement", { id, decision, reason }),
  timelineView: (projectId: string) => invoke<TimelineView>("timeline_view", { projectId }),
  swapPlanPositions: (a: string, b: string) => invoke<void>("swap_plan_positions", { a, b }),
  unscheduleItem: (id: string) => invoke<void>("unschedule_item", { id }),
  scheduleItemByHuman: (id: string) => invoke<void>("schedule_item_by_human", { id }),
  leadScheduleNow: (projectId: string) => invoke<string>("lead_schedule_now", { projectId }),
  reviseSpec: (specId: string, change: string) => invoke<void>("revise_spec", { specId, change }),
  listSchedules: (projectId: string | null) => invoke<Schedule[]>("list_schedules", { projectId }),
  schedulePresets: () => invoke<[string, string, string, string][]>("schedule_presets"),
  addSchedule: (projectId: string, title: string, description: string, kind: string, cadence: string, weekday: number, hour: number) =>
    invoke<string>("add_schedule", { projectId, title, description, kind, cadence, weekday, hour }),
  setScheduleEnabled: (id: string, enabled: boolean) => invoke<void>("set_schedule_enabled", { id, enabled }),
  deleteSchedule: (id: string) => invoke<void>("delete_schedule", { id }),
  companyOverview: () => invoke<ProjectOverview[]>("company_overview"),
  // 计划
  planView: (projectId: string) => invoke<PlanViewData>("plan_view", { projectId }),
  createPlanItem: (projectId: string, item: PlanItemInput) => invoke<string>("create_plan_item", { projectId, item }),
  updatePlanItem: (id: string, item: PlanItemInput) => invoke<void>("update_plan_item", { id, item }),
  movePlanItem: (id: string, delta: number) => invoke<void>("move_plan_item", { id, delta }),
  setPlanStatus: (id: string, status: string, note = "") => invoke<void>("set_plan_status", { id, status, note }),
  approvePlan: (projectId: string) => invoke<number>("approve_plan", { projectId }),
  planProposedCounts: () => invoke<[string, string, number][]>("plan_proposed_counts"),
  goalProposalCounts: () => invoke<[string, string, number][]>("goal_proposal_counts"),
  pendingGoalProposal: (projectId: string) => invoke<GoalProposal | null>("pending_goal_proposal", { projectId }),
  decideGoalProposal: (id: string, approve: boolean, editedGoal: string | null, note: string) => invoke<void>("decide_goal_proposal", { id, approve, editedGoal, note }),
  setProjectGoal: (id: string, goal: string) => invoke<void>("set_project_goal", { id, goal }),
  dispatchPlanItem: (id: string, employeeId: string | null) => invoke<void>("dispatch_plan_item", { id, employeeId }),
  startPlanning: (projectId: string, employeeId: string, brief: string) => invoke<string>("start_planning", { projectId, employeeId, brief }),
  // 评审行动项
  projectActions: (projectId: string) => invoke<ActionItem[]>("list_project_actions", { projectId }),
  actionItems: (meetingId: string) => invoke<ActionItem[]>("list_action_items", { meetingId }),
  setActionStatus: (id: string, status: "done" | "dismissed" | "open", note = "") => invoke<void>("set_action_status", { id, status, note }),
  dispatchAction: (id: string, employeeId: string | null) => invoke<void>("dispatch_action_item", { id, employeeId }),
  actionCounts: () => invoke<[string, string, number][]>("action_counts"),
  // 事件与执行
  recentEvents: (projectId: string | null, limit: number) => invoke<EventRow[]>("recent_events", { projectId, limit }),
  running: () => invoke<string[]>("running_employees"),
  runTask: (employee: string, prompt: string, projectId: string) => invoke<void>("run_task", { employee, prompt, projectId }),
  respondApproval: (id: string, allow: boolean) => invoke<boolean>("respond_approval", { id, allow }),
  // 工作区与任务
  initRepo: (projectPath: string) => invoke<void>("init_repo", { projectPath }),
  repoStatus: (projectPath: string) => invoke<RepoStatus>("repo_status", { projectPath }),
  taskViews: (projectPath: string) => invoke<TaskView[]>("list_task_views", { projectPath }),
  taskDiff: (taskId: string) => invoke<string>("task_diff", { taskId }),
  mergeTask: (taskId: string, acknowledgeOpenItems = false) => invoke<MergeOutcome>("merge_task", { taskId, acknowledgeOpenItems }),
  abandonTask: (taskId: string) => invoke<void>("abandon_task", { taskId }),
  reveal: (taskId: string) => invoke<void>("reveal_in_finder", { taskId }),
  // 设置
  dataDir: () => invoke<string>("data_dir"),
  claudeVersion: () => invoke<string>("claude_version"),
  getConcurrency: () => invoke<number>("get_concurrency"),
  schedulerStatus: () => invoke<SchedStatus>("scheduler_status"),
  getKeepAwake: () => invoke<boolean>("get_keep_awake"),
  setKeepAwake: (on: boolean) => invoke<void>("set_keep_awake", { on }),
  getContextLimit: () => invoke<number>("get_context_limit"),
  setContextLimit: (tokens: number) => invoke<void>("set_context_limit", { tokens }),
  setSchedulerConfig: (config: SchedulerConfig) => invoke<void>("scheduler_set_config", { config }),
  pauseScheduler: (paused: boolean) => invoke<void>("scheduler_pause", { paused }),
  overrideScheduler: (minutes: number) => invoke<void>("scheduler_override", { minutes }),
  setConcurrency: (n: number) => invoke<number>("set_concurrency", { n }),
  // 对话框
  confirm: (message: string, title: string) => ask(message, { title, kind: "warning", okLabel: "确认", cancelLabel: "取消" }),
  pickDirectory: async (): Promise<string | null> => {
    const r = await open({ directory: true, multiple: false });
    return typeof r === "string" ? r : null;
  },
};

export function subscribe(handlers: {
  onEvent: (e: EventRow) => void;
  onApproval: (a: ApprovalReq) => void;
  onRunning: (names: string[]) => void;
}): Promise<UnlistenFn[]> {
  return Promise.all([
    listen<EventRow>("crewforge://event", (e) => handlers.onEvent(e.payload)),
    listen<ApprovalReq>("crewforge://approval", (e) => handlers.onApproval(e.payload)),
    listen<string[]>("crewforge://running", (e) => handlers.onRunning(e.payload)),
  ]);
}
