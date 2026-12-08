// 公司与项目、需求列表、Spec 页（设计 → 复核 → 用例 → 批准 → 任务）、对话页（小改动）、地图页。
// 模型、用量、设置在侧栏底部。
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Field, Md, Modal, formatApprovalInput } from "../common";
import { ModelsView } from "../ModelsView";
import { SettingsView } from "../SettingsView";
import { useNavHistory } from "../useNav";
import { UsageView } from "../UsageView";
import { api } from "./api";
import type { Approval, AutoDetail, ChatDetail, Company, MapNode, Maps, Detail, Doc, Overview, PreparationDetail, Project, Summary } from "./types";

const STEPS = ["设计", "复核", "用例", "待批准", "拆任务", "待实施", "实施中", "完成"];
const STEP_LABEL: Record<string, string> = { 设计: "需求与设计", 复核: "开发复核", 用例: "写用例", 待批准: "你批准", 拆任务: "拆任务", 待实施: "任务就绪", 实施中: "实施", 待审: "等你看改动", 完成: "完成" };
type Tab = "需求" | "设计" | "复核意见" | "用例" | "任务" | "改动" | "动态";
const TABS: Tab[] = ["需求", "设计", "复核意见", "用例", "任务", "改动", "动态"];

/** 选中的是对话而不是某个需求。和后端的键一致。 */
const CHAT = "vibe";
/** 选中的是地图页。 */
const MAPS = "maps";

type Dialog =
  | { kind: "company" }
  | { kind: "project"; company: Company }
  | { kind: "standards"; company: Company }
  | { kind: "requirement"; project: Project };

type Page = "" | "models" | "usage" | "settings";
const PAGES: { page: Exclude<Page, "">; icon: string; label: string; title: string }[] = [
  { page: "models", icon: "◈", label: "模型", title: "模型：LLM 通道、端点和每个通道里的模型" },
  { page: "usage", icon: "▤", label: "用量", title: "用量：调用次数、耗时、费用和每个会话的上下文" },
  { page: "settings", icon: "⚙", label: "设置", title: "设置" },
];
const remembered = () => {
  try { return localStorage.getItem("studio.project") ?? ""; } catch { return ""; }
};

export default function Studio() {
  const [overview, setOverview] = useState<Overview>({ companies: [], projects: [], approvals: [], running: [], attention: [], quota: null });
  const [projectId, setProjectId] = useState(remembered);
  const [requirements, setRequirements] = useState<Summary[]>([]);
  const [requirementId, setRequirementId] = useState("");
  const [detail, setDetail] = useState<Detail | null>(null);
  const [preparation, setPreparation] = useState<PreparationDetail | null>(null);
  const [chat, setChat] = useState<ChatDetail | null>(null);
  const [maps, setMaps] = useState<Maps | null>(null);
  const [autoState, setAutoState] = useState<AutoDetail | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [error, setError] = useState("");
  const [page, setPage] = useState<Page>("");
  const [sideOpen, setSideOpen] = useState(() => { try { return localStorage.getItem("crewforge.side") !== "0"; } catch { return true; } });
  const selection = useRef({ projectId, requirementId });
  selection.current = { projectId, requirementId };

  const fail = useCallback((e: unknown) => setError(String(e)), []);

  const reload = useCallback(async () => {
    const { projectId, requirementId } = selection.current;
    try {
      const next = await api.overview();
      setOverview(next);
      if (!next.projects.some((p) => p.id === projectId)) {
        setRequirements([]); setDetail(null);
        return;
      }
      const list = await api.requirements(projectId);
      const prepared = await api.preparation(projectId);
      const pushing = await api.auto(projectId);
      const id = requirementId === CHAT || requirementId === MAPS || list.some((r) => r.id === requirementId) ? requirementId : list[list.length - 1]?.id ?? "";
      const found = id && id !== CHAT && id !== MAPS ? await api.requirement(projectId, id) : null;
      const drawn = id === MAPS ? await api.maps(projectId) : null;
      const talk = id === CHAT ? await api.chat(projectId) : null;
      // 读取期间换了项目或需求就丢掉这次结果
      if (selection.current.projectId !== projectId || selection.current.requirementId !== requirementId) return;
      setRequirements(list);
      setPreparation(prepared);
      setRequirementId(id);
      setDetail(found);
      setChat(talk);
      setMaps(drawn);
      setAutoState(pushing);
    } catch (e) {
      fail(e);
    }
  }, []);

  useEffect(() => { void reload(); }, [projectId, requirementId, reload]);

  useEffect(() => {
    // 执行时事件很密，合并成最多每 300ms 读一次
    let timer: number | undefined;
    const off = api.onChanged(() => {
      timer ??= window.setTimeout(() => { timer = undefined; void reload(); }, 300);
    });
    return () => { window.clearTimeout(timer); void off.then((f) => f()); };
  }, [reload]);

  useEffect(() => { try { localStorage.setItem("crewforge.side", sideOpen ? "1" : "0"); } catch { /* 记不住就算了 */ } }, [sideOpen]);

  const [inbox, setInbox] = useState(false);
  // 全局前进 / 后退（顶栏按钮、鼠标侧键、Cmd+[ / Cmd+]）
  const nav = useNavHistory(
    { page, projectId, requirementId },
    (l) => l.page || `${l.projectId}/${l.requirementId}`,
    (l) => {
      setPage(l.page); setInbox(false); setError("");
      if (l.projectId !== selection.current.projectId) { setRequirements([]); setChat(null); setMaps(null); setAutoState(null); }
      setDetail(null); setProjectId(l.projectId); setRequirementId(l.requirementId);
      void reload();
    },
    (l) => !!l.page || overview.projects.some((p) => p.id === l.projectId),
  );

  const openRequirement = (project: string, requirement: string) => {
    setInbox(false); setPage("");
    if (project !== projectId) { openProject(project); }
    setDetail(null); setRequirementId(requirement);
  };
  const waiting = overview.approvals.length + overview.attention.length;

  const openProject = (id: string) => {
    setPage("");
    try { localStorage.setItem("studio.project", id); } catch { /* 记不住就算了 */ }
    setDetail(null); setChat(null); setMaps(null); setAutoState(null); setPreparation(null); setRequirements([]); setRequirementId(""); setProjectId(id); setError("");
  };

  const act = async (run: () => Promise<unknown>) => {
    setError("");
    try { await run(); await reload(); } catch (e) { fail(e); }
  };

  const project = overview.projects.find((p) => p.id === projectId);
  const nameOf = (id: string) => overview.projects.find((p) => p.id === id)?.name ?? id;

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand"><img src="/logo.png" alt="" /><div><b>Crewforge</b><span>spec 与角色</span></div></div>
        <div className="navbtns">
          <button className="icon-btn" disabled={!nav.canBack} onClick={nav.back} title="后退（鼠标后退键 / Cmd+[）">‹</button>
          <button className="icon-btn" disabled={!nav.canForward} onClick={nav.forward} title="前进（鼠标前进键 / Cmd+]）">›</button>
          <button className={`icon-btn ${sideOpen ? "on" : ""}`} onClick={() => setSideOpen((v) => !v)} title={sideOpen ? "收起项目栏" : "展开项目栏"}>☰</button>
        </div>
        <div className="top-right">
          {overview.quota && (
            <div className="quota" title={`额度状态：${overview.quota.status}（最近一次执行时 CLI 报告的）`}>
              {([["5h", overview.quota.five_hour], ["7d", overview.quota.seven_day]] as const).map(([label, v]) => (
                <div key={label}>{label} {v != null ? `${Math.round(v * 100)}%` : "?"}
                  <div className="meter"><i className={(v ?? 0) > 0.85 ? "hot" : ""} style={{ width: `${Math.min(100, (v ?? 0) * 100)}%` }} /></div></div>
              ))}
            </div>
          )}
          <button className={`icon-btn ${inbox ? "on" : ""}`} onClick={() => setInbox((v) => !v)} title="待你处理">
            🔔{waiting > 0 && <span className="count">{waiting}</span>}
          </button>
        </div>
        {inbox && (
          <div className="inbox">
            <b>待你处理</b>
            {waiting === 0 && <div className="hint" style={{ padding: "10px 0" }}>现在没有需要你处理的事项。</div>}
            {overview.approvals.map((a) => (
              <div className="inbox-item" key={a.id}>
                <div><span className="badge">审批</span> {a.role}请求执行 {a.tool}<span className="hint"> · {nameOf(a.project_id)}</span></div>
                <div className="btns"><button className="btn primary" onClick={() => openRequirement(a.project_id, a.requirement)}>去处理</button></div>
              </div>
            ))}
            {overview.attention.map((x) => (
              <div className="inbox-item" key={`${x.project_id}/${x.requirement}`}>
                <div><span className="badge">{x.kind === "approval" ? "等你批准" : x.kind === "review" ? "等你看改动" : x.kind === "chat" ? "等你处理" : "停下了"}</span> {x.kind === "chat" ? "" : x.requirement} {x.name}<span className="hint"> · {nameOf(x.project_id)}</span></div>
                <div className="btns"><button className="btn primary" onClick={() => openRequirement(x.project_id, x.requirement)}>去看看</button></div>
              </div>
            ))}
          </div>
        )}
      </header>
      {error && <div className="banner"><span style={{ whiteSpace: "pre-wrap" }}>{error}</span><button onClick={() => setError("")}>关闭</button></div>}
      <div className="shell">
        <aside className={`projbar ${sideOpen ? "" : "slim"}`}>
          <div className="projbar-head"><span>公司 · {overview.companies.length}</span></div>
          <div className="projbar-list">
            {overview.companies.map((c) => (
              <div className="company-group" key={c.id}>
                <div className="studio-company">
                  <b className="scope-name" title={c.name}>{c.name}</b>
                  <button className="link" onClick={() => setDialog({ kind: "standards", company: c })}>规范</button>
                  <button className="link" onClick={() => setDialog({ kind: "project", company: c })}>＋项目</button>
                </div>
                {overview.projects.filter((p) => p.company_id === c.id).map((p) => (
                  <button key={p.id} className={`scope company-project ${!page && p.id === projectId ? "on" : ""}`} onClick={() => openProject(p.id)} title={p.path}>
                    <span className="scope-name">{p.name}</span>
                    {overview.running.some(([id]) => id === p.id) && <i className="pip" title="执行中" />}
                  </button>
                ))}
              </div>
            ))}
          </div>
          <div className="projbar-foot">
            <button className="scope" onClick={() => setDialog({ kind: "company" })} title="创建公司"><span className="foot-ico">＋</span><span className="scope-name foot-label">创建公司</span></button>
            {PAGES.map((x) => (
              <button key={x.page} className={`scope ${page === x.page ? "on" : ""}`} onClick={() => setPage(x.page)} title={x.title}><span className="foot-ico">{x.icon}</span><span className="scope-name foot-label">{x.label}</span></button>
            ))}
          </div>
        </aside>
        <main className="shell-main">
          {overview.approvals.length > 0 && (
            <div className="approvals">
              {overview.approvals.map((a) => (
                <ApprovalCard key={a.id} approval={a} project={nameOf(a.project_id)} onDecide={(allow) => act(() => api.respondApproval(a.id, allow))} />
              ))}
            </div>
          )}
          {page === "models" ? <ModelsView onError={setError} />
            : page === "usage" ? <UsageView onError={setError} />
            : page === "settings" ? <SettingsView onError={setError} />
            : !project ? (
            <div className="placeholder">
              <img src="/logo.png" alt="" />
              <h2>{overview.companies.length === 0 ? "先创建一家公司" : "选一个项目"}</h2>
              <div className="hint">新版从空白开始：项目内容放在仓库的 Markdown 里。旧版的数据原样保留，这里看不到。</div>
            </div>
          ) : (
            <div className="page">
              <div className="page-head">
                <div><h2>{project.name}</h2><div className="hint path-line">{project.path}</div></div>
                <button className="btn primary" onClick={() => setDialog({ kind: "requirement", project })}>新需求</button>
              </div>
              {autoState && (
                <AutoBar key={project.id} detail={autoState} onChange={(enabled, maxCalls) => act(() => api.setAuto(project.id, enabled, maxCalls))} />
              )}
              {preparation && (!preparation.state.documented || preparation.running) && (
                <Prepare
                  key={project.id}
                  detail={preparation}
                  onSend={(message) => act(() => api.discuss(project.id, message))}
                  onConfirm={() => act(() => api.confirm(project.id))}
                />
              )}
              <div className="studio-spec">
                <div className="studio-list">
                  <button className={`studio-item ${requirementId === CHAT ? "on" : ""}`} onClick={() => { setDetail(null); setRequirementId(CHAT); }}>
                    <b>对话</b>
                    <span className="hint">小改动直接说{overview.running.some(([p, q]) => p === project.id && q === CHAT) ? " · 执行中" : ""}</span>
                  </button>
                  <button className={`studio-item ${requirementId === MAPS ? "on" : ""}`} onClick={() => { setDetail(null); setRequirementId(MAPS); }}>
                    <b>地图</b>
                    <span className="hint">业务功能和代码模块</span>
                  </button>
                  {requirements.length === 0 && <div className="hint">还没有需求。用一句话提一个。</div>}
                  {requirements.map((r) => (
                    <button key={r.id} className={`studio-item ${r.id === requirementId ? "on" : ""}`} onClick={() => { setDetail(null); setRequirementId(r.id); }}>
                      <b>{r.id} {r.name}</b>
                      <span className="hint">{r.level} · {STEP_LABEL[r.status] ?? r.status}{overview.running.some(([p, q]) => p === project.id && q === r.id) ? " · 执行中" : ""}</span>
                    </button>
                  ))}
                </div>
                {requirementId === CHAT && chat && (
                  <Chat
                    key={`${project.id}/${chat.view.id}`}
                    detail={chat}
                    onSend={(message) => act(() => api.chatSend(project.id, message))}
                    onAccept={() => act(() => api.chatAccept(project.id))}
                    onClose={() => act(() => api.chatClose(project.id))}
                    onConvert={(name) => act(async () => { const made = await api.chatConvert(project.id, name); setChat(null); setRequirementId(made.id); selection.current = { projectId: project.id, requirementId: made.id }; })}
                  />
                )}
                {requirementId === MAPS && maps && <MapsPage key={project.id} maps={maps} />}
                {detail && requirementId !== CHAT && requirementId !== MAPS && (
                  <Spec
                    key={`${project.id}/${detail.view.summary.id}`}
                    detail={detail}
                    onAdvance={() => act(() => api.advance(project.id, detail.view.summary.id))}
                    onApprove={() => act(() => api.approve(project.id, detail.view.summary.id))}
                    onRevise={(role, comment) => act(() => api.revise(project.id, detail.view.summary.id, role, comment))}
                    onImplement={() => act(() => api.implement(project.id, detail.view.summary.id))}
                    onAccept={() => act(() => api.accept(project.id, detail.view.summary.id))}
                    onUnblock={(role, comment) => act(() => api.unblock(project.id, detail.view.summary.id, role, comment))}
                  />
                )}
              </div>
            </div>
          )}
        </main>
      </div>
      {dialog && (
        <Dialogs
          dialog={dialog}
          onClose={() => setDialog(null)}
          onProject={(id) => { setDialog(null); openProject(id); void reload(); }}
          onRequirement={(id) => { setDialog(null); setDetail(null); setRequirementId(id); }}
          onDone={() => { setDialog(null); void reload(); }}
        />
      )}
    </div>
  );
}

function ApprovalCard({ approval, project, onDecide }: { approval: Approval; project: string; onDecide: (allow: boolean) => void }) {
  return (
    <div className="apv">
      <b>{approval.role}请求执行 {approval.tool}</b>
      <div className="hint">{project} · {approval.requirement === CHAT ? "对话" : `需求 ${approval.requirement}`} · {approval.reason}</div>
      <pre>{formatApprovalInput(approval.tool, approval.input)}</pre>
      <div className="btns">
        <button className="btn primary" onClick={() => onDecide(true)}>允许</button>
        <button className="btn danger" onClick={() => onDecide(false)}>拒绝</button>
      </div>
    </div>
  );
}

function Prepare({ detail, onSend, onConfirm }: { detail: PreparationDetail; onSend: (message: string) => Promise<void> | void; onConfirm: () => void }) {
  const [message, setMessage] = useState("");
  const [open, setOpen] = useState(detail.state.messages.length > 0);
  const answered = detail.state.messages.some((m) => m.from === "架构师");
  return (
    <div className="studio-prepare">
      <div className="studio-actions">
        <b>项目准备</b>
        <span className="hint">还没有技术地图。可以先和架构师定下技术栈和架构；仓库 docs/ 里已经有设计文档、或想直接提需求时可以跳过。</span>
        <button className="btn" style={{ marginLeft: "auto" }} onClick={() => setOpen((v) => !v)}>{open ? "收起" : "和架构师讨论"}</button>
      </div>
      {open && <>
        {detail.state.messages.map((m, i) => (
          <div key={i} className={`studio-message ${m.from === "人" ? "me" : ""}`}>
            <div className="hint">{m.from === "人" ? "你" : m.from}</div>
            <div className="md"><Md text={m.text} compact /></div>
          </div>
        ))}
        {detail.running && <span className="status run">架构师正在回复…</span>}
        <div className="row">
          <textarea value={message} onChange={(e) => setMessage(e.target.value)} placeholder={answered ? "回答它的问题，或提出修改" : "说说想做什么、有什么技术偏好"} />
          <button className="btn primary" disabled={detail.running || !message.trim()} onClick={async () => { await onSend(message); setMessage(""); }}>发给架构师</button>
          <button className="btn" disabled={detail.running || !answered} onClick={onConfirm}>确认，写进文档</button>
        </div>
      </>}
    </div>
  );
}

function AutoBar({ detail, onChange }: { detail: AutoDetail; onChange: (enabled: boolean, maxCalls: number) => void }) {
  const { config, running, last } = detail;
  const [limit, setLimit] = useState(String(config.max_calls));
  const parsed = Math.max(0, Math.floor(Number(limit) || 0));
  return (
    <div className="studio-auto">
      <label title="需求按编号一个接一个往下走：批准后自动实施。待批准、待看改动、阻塞或出错时停下等你。">
        <input type="checkbox" checked={config.enabled} onChange={(e) => onChange(e.target.checked, parsed)} /> 自动推进
      </label>
      <label className="hint">每次最多调用
        <input type="number" min={0} value={limit} onChange={(e) => setLimit(e.target.value)} onBlur={() => { if (parsed !== config.max_calls) onChange(config.enabled, parsed); }} aria-label="每次最多调用次数" />
        次（0 不限）
      </label>
      <span className="hint">
        {!config.enabled ? "关着：每一步由你点。"
          : running ? "正在推进…"
          : last ? `停下了${last.requirement ? `（需求 ${last.requirement}）` : ""}：${last.reason}${last.calls > 0 ? `，这次调用了 ${last.calls} 次` : ""}`
          : "开着。"}
      </span>
    </div>
  );
}

function Diff({ text }: { text: string }) {
  return <pre className="diff">{text.split("\n").map((line, i) => <div key={i} className={line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : line.startsWith("@@") ? "hunk" : ""}>{line || " "}</div>)}</pre>;
}

function Chat({ detail, onSend, onAccept, onClose, onConvert }: {
  detail: ChatDetail;
  onSend: (message: string) => Promise<void> | void;
  onAccept: () => void;
  onClose: () => void;
  onConvert: (name: string) => void;
}) {
  const { view, running, activity } = detail;
  const [message, setMessage] = useState("");
  const [name, setName] = useState("");
  const escalated = view.status === "需升级";

  if (!view.ready) {
    return <div className="studio-detail"><div className="hint">这个项目还没接单元测试命令，不能用对话改。先提一个需求，实施时系统会让开发搭好。</div></div>;
  }
  return (
    <div className="studio-detail">
      <div className="hint">
        一个开发会话直接改代码、测试和文档，检查通过就合进主分支；改了用例或检查配置时停下给你看。会消耗模型额度。
        {view.protected.length === 0
          ? " 还没有登记高风险路径（quality-gates.json 的 protected），现在不会按路径拦截。"
          : ` 高风险路径：${view.protected.join("、")}。`}
      </div>
      {view.messages.map((m, i) => (
        <div key={i} className={`studio-message ${m.from === "人" ? "me" : ""}`}>
          <div className="hint">{m.from === "人" ? "你" : m.from}</div>
          <div className="md"><Md text={m.text} compact /></div>
        </div>
      ))}
      {running && <span className="status run">执行中…{activity.length > 0 && ` ${activity[activity.length - 1].slice(0, 80)}`}</span>}
      {!running && view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
      {!running && view.status === "待审" && <>
        <div className="note warn">{view.reason}</div>
        <div className="studio-actions">
          <button className="btn primary" onClick={onAccept}>看过了，合并</button>
          <span className="hint">也可以继续提修改意见。</span>
        </div>
      </>}
      {!running && escalated && <>
        <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>不能直接合并。{view.reason}</div>
        <div className="row">
          <input value={name} onChange={(e) => setName(e.target.value)} placeholder="需求名称" aria-label="需求名称" />
          <button className="btn primary" disabled={!name.trim()} onClick={() => onConvert(name)}>转成需求</button>
          <button className="btn danger" onClick={onClose}>丢弃</button>
        </div>
        <div className="hint">转成需求后会开始执行设计、复核、用例，然后等你批准；这里改过的代码不带过去。</div>
      </>}
      {!running && view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
      {!running && view.diff && <Diff text={view.diff} />}
      {!escalated && (
        <div className="row">
          <textarea value={message} onChange={(e) => setMessage(e.target.value)} placeholder="说说要改什么" />
          <button className="btn primary" disabled={running || !message.trim()} onClick={async () => { await onSend(message); setMessage(""); }}>发给开发</button>
          {view.id && <button className="btn" disabled={running} onClick={onClose}>{view.status === "待审" ? "丢弃并结束" : "结束对话"}</button>}
        </div>
      )}
    </div>
  );
}

function Tree({ nodes, picked, onPick }: { nodes: MapNode[]; picked: MapNode | null; onPick: (node: MapNode) => void }) {
  return (
    <ul className="studio-tree">
      {nodes.map((n, i) => {
        const name = n.cases
          ? <button className={`link ${picked === n ? "on" : ""}`} onClick={(e) => { e.preventDefault(); onPick(n); }}>{n.name}</button>
          : <span>{n.name}</span>;
        return (
          <li key={i}>
            {n.children.length === 0 ? name : <details open><summary>{name}</summary><Tree nodes={n.children} picked={picked} onPick={onPick} /></details>}
          </li>
        );
      })}
    </ul>
  );
}

function MapsPage({ maps }: { maps: Maps }) {
  const [tab, setTab] = useState<"业务地图" | "技术地图">("业务地图");
  const [picked, setPicked] = useState<MapNode | null>(null);
  const { business, tech, cases, missing, unlisted } = maps;
  const current = tab === "业务地图" ? business : tech;

  return (
    <div className="studio-detail">
      <div className="tabbar">
        {(["业务地图", "技术地图"] as const).map((t) => <button key={t} className={`tab ${t === tab ? "on" : ""}`} onClick={() => setTab(t)}>{t}</button>)}
      </div>
      <div className="studio-body">
        {!current.raw ? <div className="hint">还没有{tab}。需求的任务做完后由架构师写。</div>
          : current.problem ? <>
            <div className="note warn">格式认不出，下面是原文：{current.problem}。下一个需求完成时架构师会按固定格式重写。</div>
            <div className="md"><Md text={current.raw} /></div>
          </>
          : tab === "业务地图" ? <>
            <Tree nodes={business.parsed.nodes} picked={picked} onPick={setPicked} />
            {business.parsed.links.map((l) => <div key={l} className="hint">协作：{l}</div>)}
            {picked && (
              <section className="studio-doc">
                <div className="hint">{picked.name} · docs/{picked.cases}</div>
                <div className="md"><Md text={cases[picked.cases] ?? "（读不到这个文件）"} /></div>
              </section>
            )}
          </>
          : <>
            {tech.parsed.modules.map((m) => (
              <details key={m.path} className="studio-task">
                <summary><b>{m.path}</b> {m.duty}{missing.some((x) => x.path === m.path) && <span className="badge">仓库里没有</span>}</summary>
                <div className="hint">不负责：{m.excludes || "—"}</div>
                <div className="hint">允许依赖：{m.depends.join("、") || "—"}</div>
              </details>
            ))}
            {unlisted.length > 0 && <div className="note warn">这些代码没有任何模块覆盖：{unlisted.join("、")}</div>}
          </>}
      </div>
      <div className="hint">文字是正本（docs/{tab}.md），图在 docs/图/，合并时按文字生成。</div>
    </div>
  );
}

function Spec({ detail, onAdvance, onApprove, onRevise, onImplement, onAccept, onUnblock }: {
  onImplement: () => void;
  onAccept: () => void;
  onUnblock: (role: string, comment: string) => Promise<void> | void;
  detail: Detail;
  onAdvance: () => void;
  onApprove: () => void;
  onRevise: (role: string, comment: string) => Promise<void> | void;
}) {
  const { view, running, activity } = detail;
  const status = view.summary.status;
  const step = STEPS.indexOf(status === "待审" ? "实施中" : status);
  const blocked = view.tasks.find((t) => t.state === "阻塞");
  const [tab, setTab] = useState<Tab>("需求");
  const [role, setRole] = useState("架构师");
  const [handler, setHandler] = useState("开发");
  const [comment, setComment] = useState("");
  const beforeApproval = step >= 0 && step <= STEPS.indexOf("待批准");

  const docs = (list: Doc[], empty: string): ReactNode =>
    list.length === 0 ? <div className="hint">{empty}</div> : list.map((d) => (
      <section key={d.path} className="studio-doc">
        <div className="hint">{d.path}</div>
        <div className="md"><Md text={d.content} /></div>
      </section>
    ));

  return (
    <div className="studio-detail">
      <div className="studio-steps">
        {STEPS.map((s, i) => (
          <span key={s} className={`studio-step ${i < step || status === "完成" ? "done" : i === step ? "now" : ""}`}>{STEP_LABEL[status === "待审" && s === "实施中" ? "待审" : s]}</span>
        ))}
      </div>
      {view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
      <div className="studio-actions">
        {running ? <span className="status run">执行中…{activity.length > 0 && ` ${activity[activity.length - 1].slice(0, 80)}`}</span>
          : status === "待批准" ? <>
            <button className="btn primary" onClick={onApprove}>批准设计和用例</button>
            <span className="hint">批准后设计和用例合进主分支，然后拆任务。先看一下“复核意见”。</span>
          </>
          : status === "待实施" ? <><button className="btn primary" onClick={onImplement}>开始实施</button><span className="hint">按依赖顺序逐个任务：写测试 → 实现 → 检查通过后合并。会消耗模型额度。</span></>
          : status === "待审" ? <><button className="btn primary" onClick={onAccept}>看过了，合并并继续</button><span className="hint">改动在“改动”页。检查配置有变化或需求是高风险，所以要你看一眼。</span></>
          : status === "实施中" ? (blocked
            ? <span className="hint">任务 {blocked.id} 阻塞了，在下面决定让谁处理。</span>
            : <><button className="btn primary" onClick={onImplement}>继续实施</button><span className="hint">从当前任务接着做</span></>)
          : status === "完成" ? <span className="hint">全部任务已实现并合进主分支。</span>
          : <><button className="btn primary" onClick={onAdvance}>继续</button><span className="hint">从当前这一步接着执行</span></>}
        <span className="hint" style={{ marginLeft: "auto" }}>分支 {view.branch}</span>
      </div>
      <div className="tabbar">
        {TABS.map((t) => <button key={t} className={`tab ${t === tab ? "on" : ""}`} onClick={() => setTab(t)}>{t}</button>)}
      </div>
      <div className="studio-body">
        {tab === "需求" && docs([view.requirement], "")}
        {tab === "设计" && docs(view.designs, "还没有技术设计。")}
        {tab === "复核意见" && (view.review ? <div className="md"><Md text={view.review} /></div> : <div className="hint">开发还没复核。</div>)}
        {tab === "用例" && docs(view.cases, "还没有用例。")}
        {tab === "任务" && (view.tasks.length === 0 ? <div className="hint">批准之后由架构师拆任务。</div> : view.tasks.map((t) => (
          <div key={t.id} className="studio-task">
            <span className="badge">{t.phase || t.state}</span> <b>{t.id}</b> {t.title}
            {t.blocked && <div className="note bad">{t.blocked}</div>}
            <div className="hint">{t.cases.length > 0 && `用例 ${t.cases.join("、")}`}{t.depends.length > 0 && ` · 依赖 ${t.depends.join("、")}`}</div>
          </div>
        )))}
        {tab === "改动" && (view.diff ? <>
          {view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
          <Diff text={view.diff} />
        </> : <div className="hint">只有需要你看过才能合并时，这里才有内容。</div>)}
        {tab === "动态" && (activity.length === 0 ? <div className="hint">本次打开应用后还没有执行记录。</div> : activity.map((line, i) => <div key={i} className="mono studio-line">{line}</div>))}
      </div>
      {status === "实施中" && blocked && !running && (
        <div className="studio-revise">
          <select value={handler} onChange={(e) => setHandler(e.target.value)} aria-label="让谁处理阻塞">
            <option>开发</option>
            <option>测试</option>
          </select>
          <textarea value={comment} onChange={(e) => setComment(e.target.value)} placeholder="你的决定和意见" />
          <button className="btn primary" disabled={!comment.trim()} onClick={async () => { await onUnblock(handler, comment); setComment(""); }}>交给它处理</button>
        </div>
      )}
      {beforeApproval && !running && (
        <div className="studio-revise">
          <select value={role} onChange={(e) => setRole(e.target.value)} aria-label="让谁修改">
            <option>架构师</option>
            <option>测试</option>
          </select>
          <textarea value={comment} onChange={(e) => setComment(e.target.value)} placeholder="写下要改什么：设计找架构师，用例找测试" />
          <button className="btn" disabled={!comment.trim()} onClick={async () => { await onRevise(role, comment); setComment(""); }}>让它修改</button>
        </div>
      )}
    </div>
  );
}

function Dialogs({ dialog, onClose, onProject, onRequirement, onDone }: {
  dialog: Dialog;
  onClose: () => void;
  onProject: (id: string) => void;
  onRequirement: (id: string) => void;
  onDone: () => void;
}) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const [parent, setParent] = useState("");
  const [folder, setFolder] = useState("");
  const [level, setLevel] = useState("M");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (dialog.kind === "standards") api.standards(dialog.company.id).then(setText, (e) => setError(String(e)));
  }, [dialog]);

  const submit = async () => {
    setBusy(true); setError("");
    try {
      if (dialog.kind === "company") { await api.createCompany(name, text); onDone(); }
      else if (dialog.kind === "standards") { await api.setStandards(dialog.company.id, text); onDone(); }
      else if (dialog.kind === "project") {
        const path = `${parent.replace(/\/$/, "")}/${folder.trim()}`;
        onProject((await api.createProject(dialog.company.id, name, text, path)).id);
      } else onRequirement((await api.createRequirement(dialog.project.id, name, level, text)).id);
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const title = { company: "创建公司", project: "新项目", standards: "公司工程规范", requirement: "新需求" }[dialog.kind];
  const ready = dialog.kind === "standards" || (name.trim() !== "" && (dialog.kind !== "project" || (parent !== "" && folder.trim() !== "")) && (dialog.kind !== "requirement" || text.trim() !== ""));

  return (
    <Modal title={title} onClose={onClose} width={520}>
      <div className="form">
        {dialog.kind !== "standards" && <Field label="名称"><input autoFocus value={name} onChange={(e) => setName(e.target.value)} /></Field>}
        {dialog.kind === "company" && <Field label="说明"><input value={text} onChange={(e) => setText(e.target.value)} /></Field>}
        {dialog.kind === "standards" && <Field label="工程规范" hint="最多 100 行、5000 字。只影响之后新建的项目。"><textarea rows={14} style={{ maxHeight: 360 }} value={text} onChange={(e) => setText(e.target.value)} /></Field>}
        {dialog.kind === "project" && <>
          <Field label="目标"><textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="这个项目给谁用、解决什么问题" /></Field>
          <Field label="放在哪个文件夹下">
            <div className="row">
              <input value={parent} onChange={(e) => setParent(e.target.value)} placeholder="/Users/…/workspace" />
              <button type="button" className="btn" onClick={async () => { const dir = await open({ directory: true }); if (typeof dir === "string") setParent(dir); }}>选择</button>
            </div>
          </Field>
          <Field label="项目文件夹名" hint="新建一个空文件夹；已有代码的项目暂时不支持导入。"><input value={folder} onChange={(e) => setFolder(e.target.value)} /></Field>
        </>}
        {dialog.kind === "requirement" && <>
          <Field label="一句话需求"><textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="例如：支付后 7 天内可以全额退款" /></Field>
          <Field label="级别" hint="小改动直接用项目页的“对话”，不用建需求。"><select value={level} onChange={(e) => setLevel(e.target.value)}><option>M</option><option>L</option><option>高风险</option></select></Field>
          <div className="hint">提交后会自动执行：架构师写设计 → 开发复核 → 测试写用例，然后停下等你批准。会消耗模型额度。</div>
        </>}
        {error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{error}</div>}
        <div className="form-btns">
          <button className="btn" onClick={onClose}>取消</button>
          <button className="btn primary" disabled={!ready || busy} onClick={submit}>{dialog.kind === "requirement" ? "提交并开始" : "确定"}</button>
        </div>
      </div>
    </Modal>
  );
}
