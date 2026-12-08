// 三栏：左边找东西（项目 → 需求、对话、文档），中间干活，右边看状态。模型、用量、设置在左栏底部。
import { useCallback, useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Field, Md, Modal, formatApprovalInput } from "../common";
import { ModelsView } from "../ModelsView";
import { SettingsView } from "../SettingsView";
import { useNavHistory } from "../useNav";
import { UsageView } from "../UsageView";
import { api } from "./api";
import { DocsPage } from "./Docs";
import { ChatView, RequirementView, STEPS, STEP_LABEL } from "./Work";
import type { Approval, AutoDetail, ChatDetail, Company, Detail, Docs, Overview, PreparationDetail, Project, Summary } from "./types";

/** 选中的是对话。和后端的键一致。 */
const CHAT = "vibe";
/** 选中的是文档：后面跟路径，空表示整个项目的导图。 */
const DOC = "doc:";
const isRequirement = (selected: string) => selected !== "" && selected !== CHAT && !selected.startsWith(DOC);

type Dialog =
  | { kind: "company" }
  | { kind: "project"; company: Company }
  | { kind: "standards"; company: Company }
  | { kind: "requirement"; project: Project };

type Page = "" | "models" | "usage" | "settings";
const PAGES: { page: Exclude<Page, "">; label: string; title: string }[] = [
  { page: "models", label: "模型", title: "三个角色的引擎和模型" },
  { page: "usage", label: "用量", title: "调用次数、耗时和费用估算" },
  { page: "settings", label: "设置", title: "并发、暂停线、沙箱域名" },
];
/** 线性图标，跟随文字颜色。 */
const ICONS = {
  back: "M10 3 5 8l5 5",
  forward: "M6 3l5 5-5 5",
  left: "M2.5 3h11v10h-11zM6 3v10",
  right: "M2.5 3h11v10h-11zM10 3v10",
  bell: "M4 11V7a4 4 0 0 1 8 0v4l1 1.5H3zM6.5 14a1.6 1.6 0 0 0 3 0",
  plus: "M8 3.5v9M3.5 8h9",
};
const Icon = ({ name }: { name: keyof typeof ICONS }) => (
  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={ICONS[name]} /></svg>
);
const remember = (key: string, value: string) => { try { localStorage.setItem(key, value); } catch { /* 记不住就算了 */ } };
const remembered = (key: string, fallback: string) => { try { return localStorage.getItem(key) ?? fallback; } catch { return fallback; } };

export default function Studio() {
  const [overview, setOverview] = useState<Overview>({ companies: [], projects: [], approvals: [], running: [], attention: [], quota: null });
  const [projectId, setProjectId] = useState(() => remembered("studio.project", ""));
  const [selected, setSelected] = useState("");
  const [requirements, setRequirements] = useState<Summary[]>([]);
  const [detail, setDetail] = useState<Detail | null>(null);
  const [chat, setChat] = useState<ChatDetail | null>(null);
  const [docs, setDocs] = useState<Docs | null>(null);
  const [preparation, setPreparation] = useState<PreparationDetail | null>(null);
  const [autoState, setAutoState] = useState<AutoDetail | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [error, setError] = useState("");
  const [page, setPage] = useState<Page>("");
  const [inbox, setInbox] = useState(false);
  const [leftOpen, setLeftOpen] = useState(() => remembered("crewforge.side", "1") !== "0");
  const [rightOpen, setRightOpen] = useState(() => remembered("crewforge.panel", "1") !== "0");
  /** 手上这份文档清单属于哪个项目 */
  const docsOf = useRef("");
  const selection = useRef({ projectId, selected });
  selection.current = { projectId, selected };

  const fail = useCallback((e: unknown) => setError(String(e)), []);

  const reload = useCallback(async () => {
    const { projectId, selected } = selection.current;
    try {
      const next = await api.overview();
      setOverview(next);
      if (!next.projects.some((p) => p.id === projectId)) {
        setRequirements([]); setDetail(null); setDocs(null); setAutoState(null); docsOf.current = "";
        return;
      }
      const list = await api.requirements(projectId);
      const prepared = await api.preparation(projectId);
      const pushing = await api.auto(projectId);
      // 整套文档读起来比其他内容重：执行中又没在看文档时沿用上次的
      const busy = next.running.some(([p]) => p === projectId);
      const tree = docsOf.current !== projectId || !busy || selected.startsWith(DOC) ? await api.docs(projectId) : null;
      const valid = selected === CHAT || selected.startsWith(DOC) || list.some((r) => r.id === selected);
      const now = valid ? selected : list[list.length - 1]?.id ?? "";
      const found = isRequirement(now) ? await api.requirement(projectId, now) : null;
      const talk = now === CHAT ? await api.chat(projectId) : null;
      // 读取期间换了项目或选择就丢掉这次结果
      if (selection.current.projectId !== projectId || selection.current.selected !== selected) return;
      setRequirements(list); setPreparation(prepared); setAutoState(pushing);
      if (tree) { docsOf.current = projectId; setDocs(tree); }
      setSelected(now); setDetail(found); setChat(talk);
    } catch (e) {
      fail(e);
    }
  }, []);

  useEffect(() => { void reload(); }, [projectId, selected, reload]);

  useEffect(() => {
    // 执行时事件很密，合并成最多每 300ms 读一次
    let timer: number | undefined;
    const off = api.onChanged(() => {
      timer ??= window.setTimeout(() => { timer = undefined; void reload(); }, 300);
    });
    return () => { window.clearTimeout(timer); void off.then((f) => f()); };
  }, [reload]);

  useEffect(() => { remember("crewforge.side", leftOpen ? "1" : "0"); }, [leftOpen]);
  useEffect(() => { remember("crewforge.panel", rightOpen ? "1" : "0"); }, [rightOpen]);

  const forget = () => { setRequirements([]); setDetail(null); setChat(null); setDocs(null); docsOf.current = ""; setAutoState(null); setPreparation(null); };

  // 全局前进 / 后退（顶栏按钮、鼠标侧键、Cmd+[ / Cmd+]）
  const nav = useNavHistory(
    { page, projectId, selected },
    (l) => l.page || `${l.projectId}/${l.selected}`,
    (l) => {
      setPage(l.page); setInbox(false); setError("");
      if (l.projectId !== selection.current.projectId) forget();
      setDetail(null); setProjectId(l.projectId); setSelected(l.selected);
      void reload();
    },
    (l) => !!l.page || overview.projects.some((p) => p.id === l.projectId),
  );

  const openProject = (id: string) => {
    setPage(""); setError("");
    remember("studio.project", id);
    forget(); setSelected(""); setProjectId(id);
  };
  const pick = (next: string) => {
    setPage(""); setError("");
    if (next !== selected) { setDetail(null); setChat(null); setSelected(next); }
  };
  const openItem = (project: string, item: string) => {
    setInbox(false);
    if (project !== projectId) openProject(project);
    pick(item);
  };

  const act = async (run: () => Promise<unknown>) => {
    setError("");
    try { await run(); await reload(); } catch (e) { fail(e); }
  };

  const project = overview.projects.find((p) => p.id === projectId);
  const company = overview.companies.find((c) => c.id === project?.company_id);
  const nameOf = (id: string) => overview.projects.find((p) => p.id === id)?.name ?? id;
  const waiting = overview.approvals.length + overview.attention.length;
  const running = (item: string) => overview.running.some(([p, q]) => p === projectId && q === item);
  const attentionLabel = { approval: "等你批准", review: "等你看改动", chat: "等你处理", stopped: "停下了" } as const;
  const groups = [...new Set(docs?.files.map((f) => f.group) ?? [])];

  return (
    <div className="app">
      <header className="topbar">
        <button className={`icon-btn ${leftOpen ? "on" : ""}`} onClick={() => setLeftOpen((v) => !v)} title={leftOpen ? "收起左栏" : "展开左栏"} aria-label="左栏"><Icon name="left" /></button>
        <div className="brand"><img src="/logo.png" alt="" /><b>Crewforge</b></div>
        <div className="navbtns">
          <button className="icon-btn" disabled={!nav.canBack} onClick={nav.back} title="后退（鼠标后退键 / Cmd+[）" aria-label="后退"><Icon name="back" /></button>
          <button className="icon-btn" disabled={!nav.canForward} onClick={nav.forward} title="前进（鼠标前进键 / Cmd+]）" aria-label="前进"><Icon name="forward" /></button>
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
          <button className={`icon-btn ${inbox ? "on" : ""}`} onClick={() => setInbox((v) => !v)} title="待你处理" aria-label="待你处理">
            <Icon name="bell" />{waiting > 0 && <span className="count">{waiting}</span>}
          </button>
          <button className={`icon-btn ${rightOpen ? "on" : ""}`} onClick={() => setRightOpen((v) => !v)} title={rightOpen ? "收起右栏" : "展开右栏"} aria-label="右栏"><Icon name="right" /></button>
        </div>
        {inbox && (
          <div className="inbox">
            <b>待你处理</b>
            {waiting === 0 && <div className="hint" style={{ padding: "10px 0" }}>现在没有需要你处理的事项。</div>}
            {overview.approvals.map((a) => (
              <div className="inbox-item" key={a.id}>
                <div><span className="badge">审批</span> {a.role}请求执行 {a.tool}<span className="hint"> · {nameOf(a.project_id)}</span></div>
                <div className="btns"><button className="btn primary" onClick={() => openItem(a.project_id, a.requirement)}>去处理</button></div>
              </div>
            ))}
            {overview.attention.map((x) => (
              <div className="inbox-item" key={`${x.project_id}/${x.requirement}`}>
                <div><span className="badge">{attentionLabel[x.kind]}</span> {x.kind === "chat" ? "" : x.requirement} {x.name}<span className="hint"> · {nameOf(x.project_id)}</span></div>
                <div className="btns"><button className="btn primary" onClick={() => openItem(x.project_id, x.requirement)}>去看看</button></div>
              </div>
            ))}
          </div>
        )}
      </header>
      {error && <div className="banner"><span style={{ whiteSpace: "pre-wrap" }}>{error}</span><button onClick={() => setError("")}>关闭</button></div>}
      <div className="shell">
        {leftOpen && (
          <aside className="nav">
            <div className="nav-project">
              <select value={project ? projectId : ""} onChange={(e) => openProject(e.target.value)} aria-label="当前项目">
                {!project && <option value="">选一个项目</option>}
                {overview.companies.map((c) => (
                  <optgroup key={c.id} label={c.name}>
                    {overview.projects.filter((p) => p.company_id === c.id).map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
                  </optgroup>
                ))}
              </select>
              {overview.companies.map((c) => (
                (!company || company.id === c.id) && (
                  <div className="nav-company" key={c.id}>
                    <span className="scope-name" title={c.name}>{c.name}</span>
                    <button className="link" onClick={() => setDialog({ kind: "standards", company: c })}>规范</button>
                    <button className="link" onClick={() => setDialog({ kind: "project", company: c })}>＋项目</button>
                  </div>
                )
              ))}
            </div>
            <nav className="nav-list">
              {project && <>
                <div className="nav-head"><span>需求</span><button className="icon-btn" title="新需求" aria-label="新需求" onClick={() => setDialog({ kind: "requirement", project })}><Icon name="plus" /></button></div>
                {requirements.length === 0 && <div className="hint nav-empty">还没有需求</div>}
                {requirements.map((r) => (
                  <button key={r.id} className={`nav-item ${!page && r.id === selected ? "on" : ""}`} onClick={() => pick(r.id)} title={`${r.level} · ${STEP_LABEL[r.status] ?? r.status}`}>
                    <span className="scope-name">{r.id} {r.name}</span>
                    <span className={`nav-state ${r.status === "完成" ? "done" : r.status === "待批准" || r.status === "待审" ? "attention" : ""}`}>{running(r.id) ? "执行中" : r.status === "完成" ? "✓" : STEP_LABEL[r.status] ?? r.status}</span>
                  </button>
                ))}
                <div className="nav-head"><span>对话</span></div>
                <button className={`nav-item ${!page && selected === CHAT ? "on" : ""}`} onClick={() => pick(CHAT)}>
                  <span className="scope-name">小改动</span><span className="nav-state">{running(CHAT) ? "执行中" : ""}</span>
                </button>
                <div className="nav-head"><span>文档</span></div>
                <button className={`nav-item ${!page && selected === DOC ? "on" : ""}`} onClick={() => pick(DOC)}><span className="scope-name">整个项目（导图）</span></button>
                {groups.map((group) => {
                  const files = docs!.files.filter((f) => f.group === group);
                  const item = (path: string, label: string) => (
                    <button key={path} className={`nav-item ${!page && selected === DOC + path ? "on" : ""}`} onClick={() => pick(DOC + path)} title={path}><span className="scope-name">{label}</span></button>
                  );
                  // 一组只有一篇且同名（范围、技术地图等）时不用再套一层
                  if (files.length === 1 && files[0].path.endsWith(`${group}.md`)) return item(files[0].path, group);
                  return (
                    <details key={group} className="nav-group" open={files.some((f) => selected === DOC + f.path) || undefined}>
                      <summary>{group}<span className="nav-state">{files.length}</span></summary>
                      {files.map((f) => item(f.path, f.path.split("/").pop()!.replace(/\.md$/, "")))}
                    </details>
                  );
                })}
              </>}
            </nav>
            <div className="nav-foot">
              <button className="nav-item" onClick={() => setDialog({ kind: "company" })} title="创建公司">＋ 公司</button>
              {PAGES.map((x) => <button key={x.page} className={`nav-item ${page === x.page ? "on" : ""}`} onClick={() => setPage(x.page)} title={x.title}>{x.label}</button>)}
            </div>
          </aside>
        )}
        <main className="center">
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
                <div className="hint">项目内容放在它自己仓库的 Markdown 里。</div>
              </div>
            ) : <>
              {preparation && (!preparation.state.documented || preparation.running) && (
                <Prepare
                  key={project.id}
                  detail={preparation}
                  onSend={(message) => act(() => api.discuss(project.id, message))}
                  onConfirm={() => act(() => api.confirm(project.id))}
                />
              )}
              {selected === CHAT ? chat && (
                <ChatView
                  key={`${project.id}/${chat.view.id}`}
                  detail={chat}
                  onSend={(message) => act(() => api.chatSend(project.id, message))}
                  onAccept={() => act(() => api.chatAccept(project.id))}
                  onClose={() => act(() => api.chatClose(project.id))}
                  onConvert={(name) => act(async () => { const made = await api.chatConvert(project.id, name); setChat(null); setSelected(made.id); selection.current = { projectId: project.id, selected: made.id }; })}
                />
              ) : selected.startsWith(DOC) ? docs && (
                <DocsPage key={`${project.id}/${selected}`} docs={docs} path={selected.slice(DOC.length)} />
              ) : detail ? (
                <RequirementView
                  key={`${project.id}/${detail.view.summary.id}`}
                  detail={detail}
                  onAdvance={() => act(() => api.advance(project.id, detail.view.summary.id))}
                  onApprove={() => act(() => api.approve(project.id, detail.view.summary.id))}
                  onRevise={(role, comment) => act(() => api.revise(project.id, detail.view.summary.id, role, comment))}
                  onImplement={() => act(() => api.implement(project.id, detail.view.summary.id))}
                  onAccept={() => act(() => api.accept(project.id, detail.view.summary.id))}
                  onUnblock={(role, comment) => act(() => api.unblock(project.id, detail.view.summary.id, role, comment))}
                />
              ) : requirements.length === 0 && (
                <div className="placeholder">
                  <h2>还没有需求</h2>
                  <div className="hint">用一句话提一个；小改动用左边的“对话”。</div>
                  <button className="btn primary" onClick={() => setDialog({ kind: "requirement", project })}>新需求</button>
                </div>
              )}
            </>}
        </main>
        {rightOpen && project && !page && (
          <SidePanel
            key={project.id}
            project={project}
            detail={isRequirement(selected) ? detail : null}
            activity={(selected === CHAT ? chat?.activity : detail?.activity) ?? []}
            autoState={autoState}
            todo={[
              ...overview.approvals.filter((a) => a.project_id === project.id).map((a) => ({ item: a.requirement, text: `${a.role}的命令等你批准` })),
              ...overview.attention.filter((x) => x.project_id === project.id).map((x) => ({ item: x.requirement, text: `${x.kind === "chat" ? "对话" : x.requirement} ${attentionLabel[x.kind]}` })),
            ]}
            onOpen={pick}
            onAuto={(enabled, maxCalls) => act(() => api.setAuto(project.id, enabled, maxCalls))}
          />
        )}
      </div>
      {dialog && (
        <Dialogs
          dialog={dialog}
          onClose={() => setDialog(null)}
          onProject={(id) => { setDialog(null); openProject(id); void reload(); }}
          onRequirement={(id) => { setDialog(null); pick(id); }}
          onDone={() => { setDialog(null); void reload(); }}
        />
      )}
    </div>
  );
}

function SidePanel({ project, detail, activity, autoState, todo, onOpen, onAuto }: {
  project: Project;
  detail: Detail | null;
  activity: string[];
  autoState: AutoDetail | null;
  todo: { item: string; text: string }[];
  onOpen: (item: string) => void;
  onAuto: (enabled: boolean, maxCalls: number) => void;
}) {
  const status = detail?.view.summary.status;
  const step = status ? STEPS.indexOf(status === "待审" ? "实施中" : status) : -1;
  return (
    <aside className="panel">
      {status && (
        <section>
          <h4>进度</h4>
          <div className="progress">
            {STEPS.map((s, i) => (
              <div key={s} className={`progress-step ${i < step || status === "完成" ? "done" : i === step ? "now" : ""}`}>
                <i aria-hidden="true" />{STEP_LABEL[status === "待审" && s === "实施中" ? "待审" : s]}
              </div>
            ))}
          </div>
        </section>
      )}
      {autoState && <AutoBar detail={autoState} onChange={onAuto} />}
      <section>
        <h4>待你处理</h4>
        {todo.length === 0 ? <div className="hint">没有</div> : todo.map((t, i) => <button key={i} className="link todo" onClick={() => onOpen(t.item)}>{t.text}</button>)}
      </section>
      <section>
        <h4>动态</h4>
        {activity.length === 0 ? <div className="hint">本次打开应用后还没有执行记录</div> : activity.slice(-20).reverse().map((line, i) => <div key={i} className="activity-line" title={line}>{line}</div>)}
      </section>
      <section>
        <h4>项目</h4>
        <div className="hint path-line">{project.path}</div>
      </section>
    </aside>
  );
}

function AutoBar({ detail, onChange }: { detail: AutoDetail; onChange: (enabled: boolean, maxCalls: number) => void }) {
  const { config, running, last } = detail;
  const [limit, setLimit] = useState(String(config.max_calls));
  const parsed = Math.max(0, Math.floor(Number(limit) || 0));
  return (
    <section className="studio-auto">
      <h4>自动推进</h4>
      <label title="需求按编号一个接一个往下走：批准后自动实施。待批准、待看改动、阻塞或出错时停下等你。">
        <input type="checkbox" checked={config.enabled} onChange={(e) => onChange(e.target.checked, parsed)} /> 打开
      </label>
      <label className="hint">每次最多
        <input type="number" min={0} value={limit} onChange={(e) => setLimit(e.target.value)} onBlur={() => { if (parsed !== config.max_calls) onChange(config.enabled, parsed); }} aria-label="每次最多调用次数" />
        次调用（0 不限）
      </label>
      <div className="hint">
        {!config.enabled ? "关着：每一步由你点。"
          : running ? "正在推进…"
          : last ? `停下了${last.requirement ? `（需求 ${last.requirement}）` : ""}：${last.reason}${last.calls > 0 ? `，这次调用了 ${last.calls} 次` : ""}`
          : "开着。"}
      </div>
    </section>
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
          <Field label="级别" hint="小改动直接用左边的“对话”，不用建需求。"><select value={level} onChange={(e) => setLevel(e.target.value)}><option>M</option><option>L</option><option>高风险</option></select></Field>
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
