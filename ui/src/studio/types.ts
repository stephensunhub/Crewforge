// crates/store、crates/studio 和 src-tauri/src/studio.rs 里结构的镜像
export interface Company { id: string; name: string; description: string }
export interface Project { id: string; company_id: string; name: string; description: string; path: string }
export interface Approval { id: string; project_id: string; requirement: string; role: string; tool: string; input: Record<string, unknown>; reason: string }
export interface Attention { project_id: string; requirement: string; name: string; kind: "approval" | "review" | "stopped" | "chat" }
export interface Quota { status: string; five_hour: number | null; seven_day: number | null; at: number }
export interface Overview { companies: Company[]; projects: Project[]; approvals: Approval[]; running: [string, string][]; attention: Attention[]; quota: Quota | null }
export interface Summary { id: string; name: string; level: string; status: string }
export interface Doc { path: string; content: string }
export interface TaskItem { id: string; title: string; state: string; cases: string[]; depends: string[]; phase: string; blocked: string }
export interface View {
  summary: Summary;
  requirement: Doc;
  designs: Doc[];
  cases: Doc[];
  tasks: TaskItem[];
  review: string;
  error: string;
  branch: string;
  diff: string;
  waivers: string[];
}
export interface Detail { view: View; running: boolean; activity: string[] }
export interface PreparationDetail { state: { documented: boolean; messages: { from: string; text: string }[] }; running: boolean }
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
export interface MapModule { path: string; duty: string; excludes: string; depends: string[] }
export interface MapNode { name: string; cases: string; children: MapNode[] }
export interface Maps {
  tech: { raw: string; parsed: { modules: MapModule[] }; problem: string };
  business: { raw: string; parsed: { nodes: MapNode[]; links: string[] }; problem: string };
  cases: Record<string, string>;
  missing: MapModule[];
  unlisted: string[];
}
export interface Model { provider: string; model_id: string; label: string; note: string; enabled: boolean; builtin: boolean }
export interface Engine { provider: string; label: string; enabled: boolean; installed: boolean; version: string; program: string }
export interface RoleSetting { key: string; name: string; engine: string; model: string }
export interface ModelsPage { engines: Engine[]; models: Model[]; roles: RoleSetting[] }
export interface Settings { concurrency: number; silence_minutes: number; keep_awake: boolean; paused: boolean; pause_at_percent: number }
export interface Domain { domain: string; warning: string | null }
// 模型页、设置页读写的都是应用数据目录里的文件
export interface SettingsPage { settings: Settings; builtin_domains: string[]; domains: Domain[]; claude_version: string; data_dir: string }
