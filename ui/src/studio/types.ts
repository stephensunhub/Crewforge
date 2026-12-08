// crates/store、crates/studio 和 src-tauri/src/studio.rs 里结构的镜像
export interface Company { id: string; name: string; description: string }
export interface Project { id: string; company_id: string; name: string; description: string; path: string }
export interface Approval { id: string; project_id: string; requirement: string; role: string; tool: string; input: Record<string, unknown>; reason: string }
export interface Attention { project_id: string; requirement: string; name: string; kind: "approval" | "stopped" }
export interface Quota { status: string; five_hour: number | null; seven_day: number | null; at: number }
export interface Overview { companies: Company[]; projects: Project[]; approvals: Approval[]; running: [string, string][]; attention: Attention[]; quota: Quota | null }
export interface Summary { id: string; name: string; level: string; status: string }
export interface Doc { path: string; content: string }
export interface TaskItem { id: string; title: string; state: string; cases: string[]; depends: string[] }
export interface View {
  summary: Summary;
  requirement: Doc;
  designs: Doc[];
  cases: Doc[];
  tasks: TaskItem[];
  review: string;
  error: string;
  branch: string;
}
export interface Detail { view: View; running: boolean; activity: string[] }
