// crates/store、crates/studio 和 src-tauri/src/studio.rs 里结构的镜像
export interface Company { id: string; name: string; description: string }
export interface Project { id: string; company_id: string; name: string; description: string; /** 边界：做什么、不做什么（Crewforge 的基础资料） */ scope: string; path: string; /** 正在导入：只能走导入流程；不在导入时没有这个字段 */ importing?: boolean }
/** 已有目录的预检结果。problems：不能用的原因；name、description、scope：登记时预填的资料 */
export interface Preflight { kind: "blocked" | "crewforge" | "importable"; problems: string[]; notes: string[]; branch: string; name: string; description: string; scope: string }
export interface Approval { id: string; project_id: string; requirement: string; role: string; tool: string; input: Record<string, unknown>; reason: string }
export interface Attention { project_id: string; requirement: string; name: string; kind: "next" | "approval" | "review" | "decide" | "split" | "prereq" | "arch" | "stopped" | "chat" | "check" | "import" }
export interface Quota { status: string; five_hour: number | null; seven_day: number | null; at: number }
export interface Overview { companies: Company[]; projects: Project[]; approvals: Approval[]; running: [string, string][]; attention: Attention[]; quota: Quota | null }
export interface Summary { id: string; name: string; level: string; status: string; tasks_done: number; tasks_total: number }
export interface Doc { path: string; content: string }
export interface TaskItem { id: string; title: string; state: string; cases: string[]; depends: string[]; phase: string; blocked: string }
/** 单元测试最近一次的结果；没跑过 result 是空、at 是 0 */
export interface LayerResult { result: string; at: number }
/** result：最近一次单元测试的结果（集成用例由 AI 测，这里是空） */
export interface CaseItem { id: string; title: string; kind: string; verify: string; path: string; body: string; result: string }
/** 建议拆出或补的需求。existing：前置是已有的需求时它的编号（不新建，只登记依赖） */
export interface Proposal { name: string; goal: string; existing?: string }
/** 架构师对提案的评估。verdict：要改架构时是 改架构 | 改设计 | 换做法，测试有误时是 重跑测试 | 改测试 | 改用例 | 改实现 | 改设计；认不出来是空。error 非空表示评估没做成 */
export interface Assessment { verdict: string; text: string; error: string }
/** 业务用例：整个项目的用例，按业务功能分组（读主分支） */
export interface CaseBug { id: string; name: string; status: string }
/** AI 集成测试的判断：result 是 通过 | 失败 | 判断不了，没测过是空 */
export interface AiVerdict { result: string; note: string; at: number; /** 你看过认可的，不是 AI 测的 */ human: boolean; /** 逐项核对的；以前的记录没有 */ checks: AiCheck[] }
export interface AiCheck { expect: string; saw: string; result: "符合" | "不符合" | "没看到" }
/** result：单元用例是单元测试的结果，集成用例是 AI 的判断；unit 是单元测试，ai 是 AI 集成测试 */
export interface ProjectCase { id: string; title: string; kind: string; verify: string; requirements: string[]; body: string; /** 在哪些端测 */ surfaces: string[]; result: string; unit: LayerResult; ai: AiVerdict; bugs: CaseBug[] }
export interface CaseGroup { name: string; path: string; items: ProjectCase[] }
/** 最近一次运行的概况：summary 是“通过 30，失败 4”或“没跑起来…”；ok 是跑成了且没有失败 */
export interface LastRun { at: number; ok: boolean; summary: string; cost_usd: number | null; /** 单元测试没通过时哪里失败 */ detail: string }
/** unit_last：单元测试（程序跑）；ai_last：集成测试（AI 跑） */
/** 集成测试清单 integration-tests.json */
export interface IntegrationManifest {
  environments: { name: string; ready: { name: string; http?: string; command?: string }[]; version?: string; start?: string[]; start_note?: string }[];
  surfaces: { name: string; kind: string; environment: string; url?: string; accounts?: string[]; guide?: string }[];
  accounts?: { name: string; how: string; note?: string }[];
  /** 业务功能，或个别用例的编号 → 在哪些端测 */
  cases?: Record<string, string[]>;
  order?: string[];
  guides?: string[];
  rules?: string[];
  /** 地址不在本机 */
  remote?: boolean;
  /** 这个环境不测的 → 原因 */
  skip?: Record<string, string>;
  /** 要你回答的问题 */
  missing?: string[];
}
/** 本机以外的一个测试环境 */
export interface TestTarget { name: string; urls: string[]; unconfirmed: string[] }
export interface IntegrationView { /** 项目里已经有本机的清单 */ ready: boolean; targets: TestTarget[]; /** 草稿是哪个环境的，本机是空 */ draft_env: string; error: string; draft: IntegrationManifest | null; compared: { left: string[]; explained: string; missing: string } | null }
/** 开测前给你确认的。blocked：测不了的和原因；logins：要先在浏览器里登录好的 */
export interface AiPreview { batches: { feature: string; surfaces: string[]; count: number }[]; blocked: { count: number; reason: string; start: string[]; note: string }[]; logins: { surface: string; url: string; account: string }[]; unconfirmed: string[] }
export interface Cases { /** 正在测第几批 */ ai_batch: string; integration: IntegrationView;  groups: CaseGroup[]; requirements: { id: string; name: string }[]; error: string; unit_last: LastRun | null; ai_last: LastRun | null; /** 单元门禁运行的命令；没接入是空 */ unit_command: string; /** 导入的项目里还没迁过来的用例文档；新项目总是空的 */ legacy: LegacyCases[] }
/** first、last：第一条和最后一条的原编号；requirement：已经有没做完的迁移需求时它的编号 */
export interface LegacyCases { path: string; name: string; count: number; first: string; last: string; requirement: string }
/** bug：AI 集成测试发现和用例不一致时提的。status：未修复 | 修复中 | 待验证 | 已关闭 */
/** 修到哪了：working 正在改 | changed 改了还没合并 | unchanged 看过没改代码 | stopped 停下了 | requirement 由需求在修 */
export interface BugFix { chat: string; requirement: string; state: string; answer: string }
export interface BugItem { id: string; name: string; case: string; /** 在哪个环境发现的，本机是空 */ env: string; status: string; path: string; body: string; /** 修复中的才有 */ fix: BugFix | null }
export interface View {
  summary: Summary;
  requirement: Doc;
  designs: Doc[];
  cases: Doc[];
  case_items: CaseItem[];
  case_run_at: number;
  /** 最近一次单元测试没跑成或没跑起来的原因；跑成了是空 */
  case_run_error: string;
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
  /** 阻塞的任务做完过，可以什么都不改、直接重跑测试 */
  retest: boolean;
  merge_resolved: { files: string[]; reviewed: string[] } | null;
  /** 停在“待你决定”时：要定的事，含已经定过的 */
  asking: Asking | null;
  /** 旧需求任务清单里“待提出人决定”一节（Markdown）；没有是空 */
  decisions: string;
  review: string;
  /** 最近一轮三方核对的意见 */
  checks: { role: string; ok: boolean; text: string }[];
  /** 核对有问题时架构师的汇总推荐：交给谁、带什么意见 */
  check_route: { verdict: string; comment: string; reason: string; error: string } | null;
  error: string;
  /** 停下是因为别的需求文档引用了主分支上还没有的用例：是哪些需求、哪些编号 */
  blocked_by: { id: string; name: string; cases: string[] }[];
  branch: string;
  diff: string;
  waivers: string[];
  /** 需求工作区里没提交的改动（git status 的行）：执行中断或被停下时留下的 */
  leftover: string[];
  /** 没提交的只是系统没存上的进度，没有角色写的内容 */
  leftover_progress: boolean;
  /** 其中成批的缓存文件，按目录汇总，不再逐个列在 leftover 里 */
  caches: Bulk[];
  /** 工作区停在合并到一半 */
  merging: boolean;
}
export interface Detail {
  view: View; maps: Record<string, MapNode>; running: boolean; activity: string[];
  /** 最近一次整理需求时架构师对这个需求的建议；没整理过或没给结论是 null */
  tidy: TidyItem | null;
  /** 架构师正在整理需求 */
  tidying: boolean;
}
/** 要提出人定的事。decided 是空表示还没定；defaults 是不逐条问的小事 */
export interface Asking {
  items: { id: string; title: string; question: string; choices: { key: string; text: string; recommended: boolean }[]; affects: string; decided: string }[];
  defaults: string[]; defaults_decided: string;
}
/** 一个目录里成批多出来的文件；known：目录名是认得的缓存或构建产物 */
export interface Bulk { dir: string; count: number; known: boolean }
/** 左侧列表里的一条对话；需求完成后接着说的，id 就是需求号 */
export interface Chat { id: string; requirement: string; title: string; status: string; closed: boolean; archived: boolean; error: string; last_at: number }
/** pick：对话里单独选的，engine 为空是跟随“模型”页给这个角色的配置；using：下一次实际会用的；last_engine：它在这条对话里上次用的厂商 */
export interface RoleUse { key: string; name: string; pick: { engine: string; model: string }; using: { engine: string; model: string }; last_engine: string }
export interface ChatView {
  id: string;
  /** 挂在哪个需求下；普通对话是空 */
  requirement: string;
  /** 需求还没完成：只能问，不能改 */
  read_only: boolean;
  status: string;
  reason: string;
  error: string;
  messages: { from: string; text: string }[];
  cases: string[];
  waivers: string[];
  ready: boolean;
  protected: string[];
  diff: string;
  /** 上一句说给谁（角色键） */
  role: string;
  /** 能说给的角色，各自用哪家、哪个模型 */
  roles: RoleUse[];
  /** 工作区里成批的缓存文件 */
  caches: Bulk[];
  /** 刚清掉缓存，还没接着做：写好的改动没提交 */
  cleared: boolean;
}
export interface ChatDetail { view: ChatView; running: boolean; activity: string[] }
export interface MapNode { label: string; detail: string; note: string; children: MapNode[] }
export interface DocFile { path: string; group: string; content: string; map: MapNode }
export interface Docs { project: MapNode; files: DocFile[] }
export interface Standards {
  docs: { path: string; group: string; content: string }[];
  gates: { name: string; label: string; status: string; note: string }[];
  skips: { path: string; reason: string; owner: string; until: string }[];
  problem: string;
  structure: { outdated: boolean; ran: boolean; ok: boolean; problems: string[]; note: string };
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
export interface ArchView { messages: { from: string; text: string }[]; files: string[]; diff: string; error: string; has_session: boolean; draft: DocFile | null; /** 要不要搭项目骨架：工程本来就有的（导入的、单元门禁已接入的）不用 */ needs_scaffold: boolean }
export interface ArchDetail { view: ArchView; running: boolean; activity: string[] }
export interface UpgradeView { old_layout: boolean; outdated: boolean; files: string[]; diff: string; problems: string[]; notes: string[] }
export interface SessionRun { at: number; purpose: string; instruction: string; resumed: boolean; finished: boolean; failed: boolean; error: string; changed: string[]; cost_usd: number; duration_ms: number }
export interface AgentSession {
  id: string; role: string; role_name: string; engine: string; model: string;
  /** 需求 | 任务 | 对话 | 架构 */
  kind: string; target: string; requirement: string; requirement_name: string; requirement_status: string;
  /** 对话最近一次在修哪个 bug；不是在修 bug 是空 */
  bug: string;
  read_only: boolean; active: boolean; last_at: number; cost_usd: number; changed: string[]; runs: SessionRun[];
}

/** 整理需求：架构师对一个需求的建议 */
export interface TidyItem { id: string; name: string; status: string; verdict: "撤掉" | "保留" | "要你定"; reason: string }
export interface TidyView { review: { items: TidyItem[]; text: string; error: string; at: number }; running: boolean; activity: string[] }

/** 门禁建议 */
export interface GatesView { review: { items: { gate: string; label: string; verdict: string; reason: string }[]; text: string; error: string; at: number; stale: boolean }; running: boolean }
/** 导入：架构师的调查报告。questions 每题第一个选项是推荐的 */
export interface ImportCommand { kind: string; command: string; basis: string }
export interface ImportReport {
  summary: string; verified: string[]; inferred: string[]; unknown: string[]; covered: string; skipped: string;
  commands: ImportCommand[]; start: string;
  docs: { path: string; category: string; trust: string; basis: string; action: string }[];
  tooling: string[]; risks: string[];
  checklist: { no: number; status: string; note: string }[];
  questions: { question: string; basis: string; options: { label: string; description: string }[] }[];
}
export interface ImportOutcome { kind: string; command: string; status: "passed" | "failed" | "flaky" | "timeout" | "skipped"; exit_code: number | null; duration_ms: number; failing: string[]; flaky: string[]; parsed: boolean; /** 输出里看得出没装的工具 */ missing: string[]; output: string }
/** own：没看草稿时自己得出的结论；recheck：架构师改完后再看一次的结果；settled：都解决了；error：没核对成的原因 */
export interface ImportReview { role: string; by: string; own: string; ok: boolean; text: string; answered: boolean; recheck: string; settled: boolean; error: string }
export interface ImportState {
  step: "survey" | "confirm" | "baseline" | "done" | "draft" | "review"; base: string; report: ImportReport;
  commands: ImportCommand[]; answers: Record<string, string>; corrections: string; timeout_minutes: number;
  outcomes: ImportOutcome[]; touched: string[]; /** 架构师起草完的说明 */ summary: string; error: string;
  /** 开发和测试的独立核对；response 是架构师对意见的逐条答复；revised：核对之后又按你的意见改过 */
  drafted: boolean; reviews: ImportReview[]; response: string; revised: boolean;
}
/** verdict：基线跑完后单元测试门禁能怎么设；moved：调查之后主分支又有新提交 */
export interface ImportView { state: ImportState; verdict: "ready" | "excludable" | "no_tests" | "unusable" | null; moved: boolean; checklist: [number, string][]; /** 接入分支上的改动；framework 是框架副本的文件数，diff 不含它 */ changes: { files: { status: string; path: string }[]; framework: number; diff: string }; /** 哪些角色用的是同一个模型 */ same_model: string[] }
export interface ImportDetail { view: ImportView; running: boolean; entries: Entry[] }
export interface ImportConfirmation { commands: ImportCommand[]; answers: Record<string, string>; corrections: string; timeout_minutes: number }

/** 跑什么：name 空是整个文件，group 也空是整个模块 */
/** only：不指哪一处，由系统挑没通过的，或改动影响到的和没跑过的 */
export interface UnitPick { suite: string; module: string; group: string; name: string; only?: "failed" | "changed"; /** 在哪个需求或对话的工作区里跑；空是主目录 */ workspace?: string }
export interface UnitTest { name: string; /** 通过 | 失败 | 跳过 | 重跑后通过；没跑过是空 */ result: string; at: number; ms: number; message: string; /** 跑过之后代码又改了 */ stale: boolean; /** 登记过，跑整个文件时跳过 */ excluded: boolean; /** 改动影响到、还没重跑，或还没跑过 */ affected: boolean; /** 在需求的工作区里，沿用主目录的结果 */ inherited: boolean }
export interface UnitGroup { group: string; tests: UnitTest[] }
export interface UnitModule { module: string; groups: UnitGroup[] }
export interface UnitSuite { name: string; framework: string; supported: boolean; modules: UnitModule[]; /** 正在后台更新列表，现在显示的是上次的 */ listing: boolean; error: string }
export interface UnitManifest {
  from?: { script: string };
  env?: { name: string; command: string; secret: boolean }[];
  suites: { name: string; framework?: string; dir: string; args?: string[]; prepare?: string[]; exclude?: string[]; retry?: Record<string, number>; only_when_changed?: string[]; one?: string[] }[];
  checks?: { name: string; command: string }[];
}
/** 正在跑的测试跑到哪了；只有认得出的才有值 */
export interface Progress {
  phase: string; module: string; current: string;
  done: number; failed: number; lines: number;
  started: number; heard: number;
  /** 上次完整跑完的条数和用时 */
  last: { done: number; ms: number } | null;
  /** 这次一共要跑多少条；事先不知道是 0 */
  expected: number;
}
export interface UnitDetail {
  view: { ready: boolean; suites: UnitSuite[]; draft: UnitManifest | null; /** 和测试独立写的那份比对的结果；旧草稿是 null */ compared: { left: string[]; explained: string; missing: string } | null; error: string; /** 项目接了单元测试 */ wired: boolean; script_changed: string; last: { at: number; ok: boolean; summary: string; detail: string } | null };
  running: boolean; drafting: boolean;
  /** 还能在哪些需求或对话的工作区里跑 */
  places: { workspace: string; label: string }[];
}

/** 工作区自己的产品服务和浏览器（crates/engine/src/debug/person.rs） */
export type ServiceState =
  | { kind: "not_set" | "stopped" | "starting" }
  | { kind: "unconfirmed"; command: string }
  | { kind: "running"; url: string }
  | { kind: "failed"; why: string }
  | { kind: "exited"; how: string };
export interface BrowserView {
  service: ServiceState;
  log: string;
  page: { url: string; title: string; /** 编号、标题、无痕的名字（普通的是 null），最后一个是当前的 */ tabs: [number, string, string | null][]; /** 种类和文字 */ dialog: [string, string] | null; blocked: string | null; /** 页面在等文件：能不能多选 */ chooser: boolean | null; downloads: string[]; device: string; scheme: string } | null;
  /** 集成测试：打开的是部署好的产品，没有自己的服务 */
  testing: boolean;
  /** 同一个浏览器里 AI 开着的页面。workspace 是需求号、对话号或 aitest */
  others: { workspace: string; title: string; /** 正在执行 */ working: boolean }[];
}
export type BrowserInput =
  | { kind: "mouse"; phase: "move" | "down" | "up"; x: number; y: number; button: string; buttons: number; clicks: number; modifiers: number }
  | { kind: "wheel"; x: number; y: number; dx: number; dy: number; modifiers: number }
  | { kind: "key"; down: boolean; key: string; code: string; virtual_key: number; modifiers: number; text: string }
  | { kind: "compose" | "insert"; text: string };
export type BrowserChoices = { options: string[]; selected: number };
export type BrowserElement = { x: number; y: number; width: number; height: number; tag: string; text: string; selector: string };
export type BrowserGo = { kind: "back" | "forward" | "reload" } | { kind: "close_tab"; /** 不写是当前的 */ number?: number } | { kind: "new_tab"; /** 只能在自己的标签页里新开；空是空白页 */ url: string; /** 无痕的 */ private?: boolean } | { kind: "open"; url: string } | { kind: "switch_tab"; number: number } | { kind: "dialog"; accept: boolean; text: string };

/** 一个改过的文件（crates/studio/src/files.rs 的 Change） */
export interface FileChange { path: string; status: string; added: number; removed: number; text: string; note: string }

/** 工作区自己的虚拟 iPhone（crates/engine/src/debug/phone/） */
export interface PhoneView {
  state: { kind: "not_set" | "off" | "running" } | { kind: "unconfirmed"; command: string } | { kind: "working"; step: string } | { kind: "failed"; why: string };
  /** 编译输出 */
  log: string;
  /** AI 正在用、或用完还开着的。workspace 是需求号、对话号或 aitest */
  others: { workspace: string; title: string; working: boolean }[];
}
/** width、height 是操作用的坐标范围，和图片像素不同 */
export interface PhonePicture { mark: string; data: string; width: number; height: number }
export type PhoneTouch =
  | { kind: "tap"; x: number; y: number; /** 按住的秒数 */ hold: number }
  | { kind: "swipe"; x: number; y: number; x2: number; y2: number }
  | { kind: "type"; /** 先往回删几个字 */ clear: number; text: string }
  | { kind: "home" };

/** 最近一次鼠标或手指在哪（画面坐标）；n 是按下过几次，to 是滑动的终点 */
export interface Spot { n: number; x: number; y: number; to: [number, number] | null }
