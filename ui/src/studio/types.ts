// crates/store、crates/studio 和 src-tauri/src/studio.rs 里结构的镜像
export interface Company { id: string; name: string; description: string }
export interface Project { id: string; company_id: string; name: string; description: string; path: string }
/** remember：让 AI 测试时可以“以后都允许”的命令前缀；不能记住是空 */
export interface Approval { id: string; project_id: string; requirement: string; role: string; tool: string; input: Record<string, unknown>; reason: string; remember: string }
export interface Attention { project_id: string; requirement: string; name: string; kind: "next" | "approval" | "review" | "split" | "prereq" | "arch" | "stopped" | "chat" | "check" }
export interface Quota { status: string; five_hour: number | null; seven_day: number | null; at: number }
export interface Overview { companies: Company[]; projects: Project[]; approvals: Approval[]; running: [string, string][]; attention: Attention[]; quota: Quota | null }
export interface Summary { id: string; name: string; level: string; status: string; tasks_done: number; tasks_total: number }
export interface Doc { path: string; content: string }
export interface TaskItem { id: string; title: string; state: string; cases: string[]; depends: string[]; phase: string; blocked: string }
/** 一层（单元 / 集成）最近一次的结果；没跑过 result 是空、at 是 0 */
export interface LayerResult { result: string; at: number }
/** result：声明的那一层（kind）最近一次的结果 */
export interface CaseItem { id: string; title: string; kind: string; verify: string; path: string; body: string; result: string; unit: LayerResult; integration: LayerResult }
/** 建议拆出或补的需求。existing：前置是已有的需求时它的编号（不新建，只登记依赖） */
export interface Proposal { name: string; goal: string; existing?: string }
/** 架构师对提案的评估。verdict：要改架构时是 改架构 | 改设计 | 换做法，测试有误时是 改测试 | 改用例 | 改实现 | 改设计；认不出来是空。error 非空表示评估没做成 */
export interface Assessment { verdict: string; text: string; error: string }
/** 用例页：整个项目的用例，按业务功能分组（读主分支） */
export interface CaseBug { id: string; name: string; status: string }
/** result、run_at：声明的那一层（kind）最近一次的结果和时间；unit、integration 是两层各自的 */
/** AI 测试的判断（只作参考）：result 是 通过 | 失败 | 判断不了，没测过是空 */
export interface AiVerdict { result: string; note: string; at: number }
export interface ProjectCase { id: string; title: string; kind: string; verify: string; requirements: string[]; body: string; result: string; run_at: number; unit: LayerResult; integration: LayerResult; ai: AiVerdict; bugs: CaseBug[] }
export interface CaseGroup { name: string; path: string; items: ProjectCase[] }
/** 一层最近一次运行的概况：summary 是“通过 30，失败 4”或“没跑起来…”；ok 是跑成了且没有失败 */
export interface LastRun { layer: "unit" | "integration"; at: number; ok: boolean; summary: string }
export interface Cases { groups: CaseGroup[]; requirements: { id: string; name: string }[]; run_at: number; error: string; run_errors: string[]; last_runs: LastRun[]; headed_supported: boolean; ai_last: { at: number; summary: string; ok: boolean; cost_usd: number | null } | null }
export interface View {
  summary: Summary;
  requirement: Doc;
  designs: Doc[];
  cases: Doc[];
  case_items: CaseItem[];
  case_run_at: number;
  /** 每一层最近一次没跑成或没跑起来的原因（“单元：…”“集成：…”） */
  case_run_errors: string[];
  /** 需求分支上的集成测试支不支持“显示界面”（CREWFORGE_HEADED） */
  headed_supported: boolean;
  tasks: TaskItem[];
  proposals: Proposal[];
  waiting_on: string[];
  arch_reason: string;
  /** 谁提出要改架构：架构师、测试或开发 */
  arch_by: string;
  arch_updated: boolean;
  /** 架构师对提案的评估：要改架构（测试或开发提的）或测试有误；架构师自己提的、还没评估过是 null */
  assessment: Assessment | null;
  /** 最后合并时并主分支有冲突、开发已解决：有冲突的文件，和其中要人看的测试、用例和文档；再次点“继续：合并”后为 null */
  merge_resolved: { files: string[]; reviewed: string[] } | null;
  /** 任务清单里“待提出人决定”一节（Markdown）；没有是空 */
  decisions: string;
  review: string;
  /** 最近一轮三方核对的意见 */
  checks: { role: string; ok: boolean; text: string }[];
  error: string;
  branch: string;
  diff: string;
  waivers: string[];
}
export interface Detail { view: View; maps: Record<string, MapNode>; running: boolean; activity: string[] }
export interface ChatView {
  id: string;
  status: string;
  reason: string;
  error: string;
  messages: { from: string; text: string }[];
  cases: string[];
  waivers: string[];
  ready: boolean;
  protected: string[];
  diff: string;
}
export interface ChatDetail { view: ChatView; running: boolean; activity: string[] }
export interface MapNode { label: string; detail: string; note: string; children: MapNode[] }
export interface DocFile { path: string; group: string; content: string; map: MapNode }
export interface Docs { project: MapNode; files: DocFile[] }
export interface Standards {
  version: string;
  docs: { path: string; group: string; content: string }[];
  gates: { name: string; label: string; status: string; note: string }[];
  skips: { path: string; reason: string; owner: string; until: string }[];
  problem: string;
  structure: { version: string; builtin: string; outdated: boolean; ran: boolean; ok: boolean; problems: string[]; note: string };
}
export interface Listing { root: string; files: string[]; changed: string[] }
export interface FileContent { text: string; note: string }
export interface Hit { path: string; line: number; text: string }
export interface Found { hits: Hit[]; truncated: boolean }
export interface Entry { at: number; kind: string; role: string; data: Record<string, unknown> }
/** 正在生成、还没成条的文字 */
export interface Live { text: string; thinking: string }
export interface Delta { project_id: string; requirement: string; kind: "text" | "thinking"; text: string }
export interface ResumeTarget { role: string; name: string; workspace: string; command: string }
export interface Model { provider: string; model_id: string; label: string; note: string; enabled: boolean; builtin: boolean }
export interface Engine { provider: string; label: string; enabled: boolean; installed: boolean; version: string; program: string }
export interface RoleSetting { key: string; name: string; engine: string; model: string }
export interface ModelsPage { engines: Engine[]; models: Model[]; roles: RoleSetting[] }
export interface Settings { concurrency: number; silence_minutes: number; keep_awake: boolean; paused: boolean; pause_at_percent: number }
export interface Domain { domain: string; warning: string | null }
// 模型页、设置页读写的都是应用数据目录里的文件
export interface SettingsPage { settings: Settings; builtin_domains: string[]; domains: Domain[]; claude_version: string; data_dir: string }
// 用量页
export interface Totals {
  turns: number; errors: number; cost_usd: number; turns_with_cost: number; input_tokens: number; output_tokens: number;
  cache_read_tokens: number; cache_creation_tokens: number; turns_with_tokens: number; duration_ms: number; turns_with_duration: number;
  premium_requests: number;
}
export interface CostGroup { key: string; label: string; totals: Totals }
export interface Latency { p50_ms: number | null; p95_ms: number | null; avg_ttft_ms: number | null; ttft_samples: number }
export interface ModelUse { model: string; input: number; output: number; cache_read: number; cache_creation: number; cost_usd: number | null }
export interface UsageFilter {
  since?: number | null; until?: number | null; provider?: string | null; employeeId?: string | null; projectId?: string | null;
  model?: string | null; purpose?: string | null; status?: "ok" | "error" | null;
}
export interface SeriesPoint { label: string; ts: number; totals: Totals }
export interface UsageOverview {
  summary: Totals; granularity: "hour" | "day"; series: SeriesPoint[]; heatmap: SeriesPoint[]; latency: Latency;
  providers: CostGroup[]; models: CostGroup[]; employees: CostGroup[]; projects: CostGroup[]; median_speed: number | null;
}
export interface CallRec {
  event_id: number; ts: number; session_id: string | null; employee_id: string; employee: string; project_id: string; project: string;
  purpose: string; purpose_label: string; task_id: string | null; meeting_id: string | null; subject: string; provider: string;
  models: ModelUse[]; model: string | null; cost_usd: number | null; input_tokens: number | null; output_tokens: number | null;
  cache_read_tokens: number | null; cache_creation_tokens: number | null; premium_requests: number | null;
  duration_ms: number | null; ttft_ms: number | null; is_error: boolean; subtype: string;
}
export interface UsagePageData { total: number; rows: CallRec[] }
export interface ArchView { messages: { from: string; text: string }[]; files: string[]; diff: string; error: string; has_session: boolean; draft: DocFile | null }
export interface ArchDetail { view: ArchView; running: boolean; activity: string[] }
export interface UpgradeView { version: string; builtin: string; outdated: boolean; files: string[]; diff: string; problems: string[]; notes: string[] }
export interface SessionRun { at: number; purpose: string; instruction: string; resumed: boolean; finished: boolean; failed: boolean; error: string; changed: string[]; cost_usd: number; duration_ms: number }
export interface AgentSession {
  id: string; role: string; role_name: string; engine: string; model: string;
  /** 需求 | 任务 | 对话 | 架构 */
  kind: string; target: string; requirement: string; requirement_name: string; requirement_status: string;
  read_only: boolean; active: boolean; last_at: number; cost_usd: number; changed: string[]; runs: SessionRun[];
}
