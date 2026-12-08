import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, subscribe } from "./api";
import { COMPANY_TABS, CompanyView, type CompanyTab } from "./CompanyView";
import { PROJECT_TABS, ProjectView, type ProjectTab } from "./ProjectView";
import { SettingsView } from "./SettingsView";
import { ModelsView } from "./ModelsView";
import { UsageView } from "./UsageView";
import { useNavHistory } from "./useNav";
import { Field, Modal, formatApprovalInput, hhmm, short } from "./common";
import type { Activity, BlockedMerge, StuckItem, ApprovalReq, Company, EmployeeCard, EventRow, PendingDecision, ProjectSummary, SchedStatus } from "./types";

const MAX_EVENTS = 2000;
const SCOPE_KEY = "crewforge.scope";
const COMPANY_KEY = "crewforge.company";
const FOLDED_KEY = "crewforge.foldedCompanies";

type Scope = { kind: "company" } | { kind: "project"; id: string } | { kind: "cost" } | { kind: "models" } | { kind: "settings" };

function loadScope(): Scope {
  try { const s = JSON.parse(localStorage.getItem(SCOPE_KEY) ?? ""); if (s?.kind) return s; } catch { /* 忽略 */ }
  return { kind: "company" };
}

function SchedChip({ s, onSettings, onAction }: { s: SchedStatus; onSettings: () => void; onAction: (fn: () => Promise<unknown>) => Promise<void> }) {
  if (s.level === "normal" && !s.override_until && s.waiting === 0) return null;
  const when = s.resume_at ? `，预计 ${hhmm(s.resume_at)} 恢复` : "";
  return (
    <div className={`sched-chip ${s.level}`} title={s.reason}>
      <button className="link-plain" onClick={onSettings}>
        {s.level === "paused" ? `⏸ 已暂停${when}` : s.level === "throttled" ? `⚠ 限速 ${s.effective_limit}/${s.user_limit}` : s.override_until ? `已临时忽略额度限制，至 ${hhmm(s.override_until)}` : "额度正常"}
        {s.waiting > 0 && ` · ${s.waiting} 个排队`}
      </button>
      {s.manual_pause && <button className="btn" onClick={() => void onAction(() => api.pauseScheduler(false))}>取消暂停</button>}
      {!s.manual_pause && s.level !== "normal" && <button className="btn" onClick={() => void onAction(() => api.overrideScheduler(30))}>仍然继续 30 分钟</button>}
    </div>
  );
}

export default function App() {
  const [companies, setCompanies] = useState<Company[]>([]);
  // 当前在看哪家公司：只决定界面上列什么，后台工作和待办收件箱不分公司
  const [companyId, setCompanyId] = useState<number>(() => { try { return Number(localStorage.getItem(COMPANY_KEY)) || 1; } catch { return 1; } });
  useEffect(() => { try { localStorage.setItem(COMPANY_KEY, String(companyId)); } catch { /* 忽略 */ } }, [companyId]);
  const [cards, setCards] = useState<EmployeeCard[]>([]);
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [events, setEvents] = useState<EventRow[]>([]);
  const [running, setRunning] = useState<string[]>([]);
  const [activities, setActivities] = useState<Activity[]>([]);
  const [stuck, setStuck] = useState<StuckItem[]>([]);
  const [blockedMerges, setBlockedMerges] = useState<BlockedMerge[]>([]);
  const [stuckHidden, setStuckHidden] = useState<string[]>([]);
  const [approvals, setApprovals] = useState<ApprovalReq[]>([]);
  const [sched, setSched] = useState<SchedStatus | null>(null);
  const concurrency = sched?.user_limit ?? 3;
  const [scope, setScope] = useState<Scope>(loadScope);
  // 左侧项目栏：项目多了纵向滚动，可搜索、可收起（记住上次的选择）
  const [sideOpen, setSideOpen] = useState<boolean>(() => { try { return localStorage.getItem("crewforge.side") !== "0"; } catch { return true; } });
  const [projQuery, setProjQuery] = useState("");
  useEffect(() => { try { localStorage.setItem("crewforge.side", sideOpen ? "1" : "0"); } catch { /* 忽略 */ } }, [sideOpen]);
  const [companyTab, setCompanyTab] = useState<CompanyTab>("employees");
  const [projectTab, setProjectTab] = useState<ProjectTab>("chat");
  const [error, setError] = useState("");
  // 界面上弹出的出错提示也记进“人工介入”，关掉之后还能回头看（同样的内容 60 秒内只记一次）
  useEffect(() => { if (error) void api.recordUiError(error).catch(() => undefined); }, [error]);
  const [inbox, setInbox] = useState(false);
  const [ready, setReady] = useState(false);
  const [pending, setPending] = useState<PendingDecision[]>([]);
  const [unverified, setUnverified] = useState<[string, string, number][]>([]);
  const [proposals, setProposals] = useState<PendingDecision[]>([]);
  const [actionCounts, setActionCounts] = useState<[string, string, number][]>([]);
  const [planCounts, setPlanCounts] = useState<[string, string, number][]>([]);
  const [goalCounts, setGoalCounts] = useState<[string, string, number][]>([]);
  const [meetingFocus, setMeetingFocus] = useState<string | null>(null);

  const employees = useMemo(() => cards.map((c) => c.employee), [cards]);
  const company = companies.find((c) => c.id === companyId) ?? companies[0] ?? null;
  // 左侧公司列表里哪些公司收起来了
  const [folded, setFolded] = useState<number[]>(() => { try { const v = JSON.parse(localStorage.getItem(FOLDED_KEY) ?? "[]"); return Array.isArray(v) ? v : []; } catch { return []; } });
  useEffect(() => { try { localStorage.setItem(FOLDED_KEY, JSON.stringify(folded)); } catch { /* 忽略 */ } }, [folded]);
  const [newCompany, setNewCompany] = useState<string | null>(null);
  const companyCards = useMemo(() => cards.filter((c) => c.employee.company_id === company?.id), [cards, company?.id]);
  const companyProjects = useMemo(() => projects.filter((p) => p.project.company_id === company?.id), [projects, company?.id]);
  const nameById = useMemo(() => new Map(employees.map((e) => [e.id, e.name])), [employees]);

  const reloadStatic = useCallback(async () => {
    try {
      const [c, cs, ps] = await Promise.all([api.companies(), api.employeeCards(), api.projects()]);
      setCompanies(c); setCards(cs); setProjects(ps);
    } catch (e) { setError(String(e)); }
  }, []);

  // 正在工作的员工此刻在做什么：有人在工作时每 5 秒刷新一次
  const runningKey = running.join("|");
  useEffect(() => {
    if (!runningKey) { setActivities([]); return; }
    let alive = true;
    const load = () => { void api.employeeActivities().then((a) => { if (alive) setActivities(a); }).catch(() => { /* 忽略 */ }); };
    load();
    const t = setInterval(load, 5000);
    return () => { alive = false; clearInterval(t); };
  }, [runningKey]);

  useEffect(() => {
    void (async () => {
      await reloadStatic();
      try {
        const [evs, run] = await Promise.all([api.recentEvents(null, 800), api.running()]);
        setEvents(evs); setRunning(run);
        setPending(await api.pendingDecisions());
        setProposals(await api.pendingProposals());
        setActionCounts(await api.actionCounts());
        setPlanCounts(await api.planProposedCounts());
        setGoalCounts(await api.goalProposalCounts());
        setUnverified(await api.unverifiedCounts());
        setSched(await api.schedulerStatus());
      } catch (e) { setError(String(e)); }
      setReady(true);
    })();
    const un = subscribe({
      onEvent: (e) => {
        // 事件由后端按 id 推送；启动时的初始加载与推送可能有重叠，按 id 去重
        setEvents((p) => (p.length > 0 && p[p.length - 1].id >= e.id ? p : [...p, e].slice(-MAX_EVENTS)));
        if (["employee_created", "project_created"].includes(e.kind)) void reloadStatic();
        if (e.kind === "scheduler_state" || e.kind === "task_queued" || e.kind === "task_started" || e.kind === "turn_result" || e.kind === "rate_limit") {
          void api.schedulerStatus().then(setSched).catch(() => undefined);
        }
        if (e.kind.startsWith("issue_") || e.kind === "agent_proposed") {
          void api.pendingDecisions().then(setPending).catch(() => undefined);
          void api.pendingProposals().then(setProposals).catch(() => undefined);
        }
        if (e.kind.startsWith("plan_") || e.kind === "agent_proposed") { void api.planProposedCounts().then(setPlanCounts).catch(() => undefined); void api.goalProposalCounts().then(setGoalCounts).catch(() => undefined); }
        if (e.kind.startsWith("action_") || ["meeting_minutes", "task_merged", "task_abandoned", "turn_result"].includes(e.kind)) void api.actionCounts().then(setActionCounts).catch(() => undefined);
        if (e.kind.startsWith("memory_") && e.kind !== "memory_injected") void api.unverifiedCounts().then(setUnverified).catch(() => undefined);
        if (["task_created", "task_merged", "task_abandoned", "task_started", "turn_result", "task_failed"].includes(e.kind)) void api.projects().then(setProjects).catch(() => undefined);
      },
      onApproval: (a) => setApprovals((p) => [...p, a]),
      onRunning: setRunning,
    });
    return () => { void un.then((fns) => fns.forEach((f) => f())); };
  }, [reloadStatic]);

  useEffect(() => { try { localStorage.setItem(SCOPE_KEY, JSON.stringify(scope)); } catch { /* 忽略 */ } }, [scope]);

  // 当前项目被归档或不存在时，回到公司页
  const currentProject = scope.kind === "project" ? projects.find((p) => p.project.id === scope.id) : undefined;
  // 从待办收件箱、前进后退进到别的公司的项目时，当前公司跟着切过去
  const projectCompany = currentProject?.project.company_id;
  useEffect(() => {
    if (!projectCompany) return;
    setCompanyId(projectCompany);
    setFolded((f) => f.filter((id) => id !== projectCompany));
  }, [projectCompany]);
  const openCompany = (id: number) => { setCompanyId(id); setScope({ kind: "company" }); };
  const toggleCompany = (id: number) => setFolded((f) => (f.includes(id) ? f.filter((x) => x !== id) : [...f, id]));
  async function createCompany() {
    if (!newCompany?.trim()) return;
    try {
      const c = await api.createCompany(newCompany);
      setNewCompany(null);
      await reloadStatic();
      openCompany(c.id);
    } catch (e) { setError(String(e)); }
  }
  const projKeyword = projQuery.trim().toLowerCase();
  useEffect(() => {
    if (ready && scope.kind === "project" && !currentProject) setScope({ kind: "company" });
  }, [ready, scope, currentProject]);

  // 全局前进 / 后退（顶栏按钮、鼠标侧键、Cmd+[ / Cmd+]）
  type Loc = { scope: Scope; companyTab: CompanyTab; projectTab: ProjectTab };
  const nav = useNavHistory<Loc>(
    { scope, companyTab, projectTab },
    (l) => (l.scope.kind === "company" ? `company:${l.companyTab}` : l.scope.kind === "project" ? `project:${l.scope.id}:${l.projectTab}` : l.scope.kind),
    (l) => { setScope(l.scope); setCompanyTab(l.companyTab); setProjectTab(l.projectTab); setInbox(false); },
    (l) => l.scope.kind !== "project" || projects.some((p) => p.project.id === (l.scope as { id: string }).id),
  );

  // 点通知面板以外的地方、或按 Esc，关闭通知面板
  const inboxRef = useRef<HTMLDivElement>(null);
  const bellRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!inbox) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (inboxRef.current?.contains(t) || bellRef.current?.contains(t)) return;
      setInbox(false);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setInbox(false); };
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => { document.removeEventListener("mousedown", onDown); document.removeEventListener("keydown", onKey); };
  }, [inbox]);

  const quota = useMemo(() => {
    for (let i = events.length - 1; i >= 0; i--)
      if (events[i].kind === "rate_limit") return events[i].payload as { status: string; five_hour: number | null; seven_day: number | null };
    return null;
  }, [events]);

  async function decide(a: ApprovalReq, allow: boolean) {
    setApprovals((p) => p.filter((x) => x.id !== a.id));
    try { await api.respondApproval(a.id, allow); } catch (e) { setError(String(e)); }
  }
  async function changeConcurrency(n: number) {
    try { await api.setConcurrency(n); setSched(await api.schedulerStatus()); } catch (e) { setError(String(e)); }
  }
  // 待办来源很多（事件之外，命令行或别的进程也会改库）：定时刷新并在窗口重新获得焦点时刷新，保证角标不过期
  const refreshInbox = useCallback(() => {
    void api.pendingDecisions().then(setPending).catch(() => undefined);
    void api.pendingProposals().then(setProposals).catch(() => undefined);
    void api.actionCounts().then(setActionCounts).catch(() => undefined);
    void api.planProposedCounts().then(setPlanCounts).catch(() => undefined);
    void api.goalProposalCounts().then(setGoalCounts).catch(() => undefined);
    void api.unverifiedCounts().then(setUnverified).catch(() => undefined);
    void api.projects().then(setProjects).catch(() => undefined);
    void api.stuckItems().then(setStuck).catch(() => undefined);
    void api.blockedMerges().then(setBlockedMerges).catch(() => undefined);
  }, []);
  useEffect(() => {
    const t = window.setInterval(refreshInbox, 20000);
    window.addEventListener("focus", refreshInbox);
    return () => { window.clearInterval(t); window.removeEventListener("focus", refreshInbox); };
  }, [refreshInbox]);
  // 额度窗口到期会自动恢复，没有事件可等；定时刷新让倒计时和状态保持准确
  useEffect(() => {
    const t = window.setInterval(() => void api.schedulerStatus().then(setSched).catch(() => undefined), 15000);
    return () => window.clearInterval(t);
  }, []);
  async function schedAction(fn: () => Promise<unknown>) {
    try { await fn(); setSched(await api.schedulerStatus()); } catch (e) { setError(String(e)); }
  }
  const openProject = (id: string, tab?: ProjectTab) => {
    const importing = projects.find((p) => p.project.id === id)?.project.onboarding === "in_progress";
    setProjectTab(tab ?? (importing ? "onboarding" : "chat"));
    setScope({ kind: "project", id });
  };
  // 点“工作中”的员工：跳到 TA 正在做的事所在的页面（会议、导入、计划、任务或群聊）
  const openWork = (a: Activity) => {
    if (!a.project_id) { setError(`无法跳转：这项工作（${a.what}）没有记录所属项目，员工在多个项目里时无法判断是哪一个。`); return; }
    openProject(a.project_id, a.tab as ProjectTab);
    if (a.meeting_id) setMeetingFocus(a.meeting_id);
  };
  const projectName = (id: string | null) => projects.find((p) => p.project.id === id)?.project.name ?? "";

  const actionStamp = useMemo(() => events.reduce((m, e) => (["action_item_status", "meeting_minutes", "task_merged", "lead_decided_action", "lead_triaged_actions"].includes(e.kind) ? Math.max(m, e.id) : m), 0), [events]);
  const projectIdForBadge = scope.kind === "project" ? scope.id : null;
  const [liveActions, setLiveActions] = useState(0);
  useEffect(() => {
    if (!projectIdForBadge) { setLiveActions(0); return; }
    let stale = false;
    api.projectActions(projectIdForBadge).then((l) => { if (!stale) setLiveActions(l.filter((a) => a.status === "open" || a.status === "working").length); }).catch(() => {});
    return () => { stale = true; };
  }, [projectIdForBadge, actionStamp]);
  const tabs = scope.kind === "company" ? COMPANY_TABS : scope.kind === "project" ? PROJECT_TABS.filter(([k]) => k !== "onboarding" || (currentProject?.project.onboarding ?? "none") !== "none") : null;
  const activeTab = scope.kind === "company" ? companyTab : projectTab;
  // 角标是待处理事项的总数（不是“有待办的项目数”）：行动项、待验证经验、待确认的计划条目都按条数算
  const sum = (a: [string, string, number][]) => a.reduce((n, x) => n + x[2], 0);
  const visibleStuck = stuck.filter((x) => !stuckHidden.includes(`${x.employee}:${x.since}:${x.kind}`));
  const inboxTotal = blockedMerges.length + visibleStuck.length + approvals.length + pending.length + proposals.length + sum(unverified) + sum(actionCounts) + sum(planCounts) + sum(goalCounts);
  const setTab = (t: string) => (scope.kind === "company" ? setCompanyTab(t as CompanyTab) : setProjectTab(t as ProjectTab));

  return (
    <div className="app">
      <header className="topbar">
        <div className="brand"><img src="/logo.png" alt="" /><b>Crewforge</b></div>
        <div className="navbtns">
          <button className="icon-btn" disabled={!nav.canBack} onClick={nav.back} title="后退（鼠标后退键 / Cmd+[）">‹</button>
          <button className="icon-btn" disabled={!nav.canForward} onClick={nav.forward} title="前进（鼠标前进键 / Cmd+]）">›</button>
          <button className={`icon-btn ${sideOpen ? "on" : ""}`} onClick={() => setSideOpen((v) => !v)} title={sideOpen ? "收起项目栏" : "展开项目栏"}>☰</button>
        </div>
        <div className="top-right">
          {sched && <SchedChip s={sched} onSettings={() => setScope({ kind: "settings" })} onAction={schedAction} />}
          {quota && (
            <div className="quota" title={`额度状态：${quota.status}`}>
              {([["5h", quota.five_hour], ["7d", quota.seven_day]] as const).map(([l, v]) => (
                <div key={l}>{l} {v != null ? `${Math.round(v * 100)}%` : "?"}
                  <div className="meter"><i className={(v ?? 0) > 0.85 ? "hot" : ""} style={{ width: `${Math.min(100, (v ?? 0) * 100)}%` }} /></div></div>
              ))}
            </div>
          )}
          <button ref={bellRef} className={`icon-btn ${inbox ? "on" : ""}`} onClick={() => setInbox((v) => !v)} title="待你处理">
            🔔{inboxTotal > 0 && <span className="count">{inboxTotal}</span>}
          </button>
        </div>
        {inbox && (
          <div className="inbox" ref={inboxRef}>
            <b>待你处理</b>
            {inboxTotal === 0 && <div className="hint" style={{ padding: "10px 0" }}>现在没有需要你处理的事项。</div>}
            {planCounts.map(([pid, pname, n]) => (
              <div className="inbox-item" key={`plan-${pid}`}>
                <div><span className="badge">确认计划</span> AI 起草了 <b>{n}</b> 个计划条目<span className="hint"> · {pname}</span></div>
                <div className="hint">为什么是你：计划要你批准后才会派活，批准前员工不会开始做。</div>
                <div className="btns"><button className="btn primary" onClick={() => { openProject(pid, "plan"); setInbox(false); }}>去确认</button></div>
              </div>
            ))}
            {goalCounts.map(([pid, pname, n]) => (
              <div className="inbox-item" key={`goal-${pid}`}>
                <div><span className="badge">改目标</span> 负责人提议修改项目目标<span className="hint"> · {pname}{n > 1 ? `（${n}）` : ""}</span></div>
                <div className="hint">为什么是你：项目目标只有你点头才会改，批准前员工仍按现有目标工作。</div>
                <div className="btns"><button className="btn primary" onClick={() => { openProject(pid, "plan"); setInbox(false); }}>去看看</button></div>
              </div>
            ))}
            {actionCounts.map(([pid, pname, n]) => (
              <div className="inbox-item" key={`act-${pid}`}>
                <div><span className="badge">需要你确认</span> <b>{n}</b> 件事拦着合并或要你来决定<span className="hint"> · {pname}</span></div>
                <div className="hint">为什么是你：拦合并的评审意见，员工改完后要你确认已解决；或者评审里指明要由人决定的事。“之后再说”的小事不在这里。</div>
                <div className="btns"><button className="btn primary" onClick={() => { openProject(pid, "duties"); setInbox(false); }}>看详情</button></div>
              </div>
            ))}
            {proposals.map((p) => (
              <div className="inbox-item" key={p.issue.id}>
                <div><span className="badge">确认议题</span> 员工提议了议题：<b>{p.issue.title}</b><span className="hint"> · {p.project_name}</span></div>
                {p.issue.summary && <div className="hint">{short(p.issue.summary, 120)}</div>}
                <div className="hint">为什么是你：AI 只能提议；是否值得讨论由你确认，确认前不占用大家的额度。你也可以驳回。</div>
                <div className="btns"><button className="btn primary" onClick={() => { openProject(p.issue.project_id, "issues"); setInbox(false); }}>去处理</button></div>
              </div>
            ))}
            {unverified.map(([pid, pname, n]) => (
              <div className="inbox-item" key={pid}>
                <div><span className="badge">验证经验</span> <b>{n}</b> 条经验等待验证<span className="hint"> · {pname}</span></div>
                <div className="hint">为什么是你：未验证的经验不会给员工用，你确认它真的有用才会生效。</div>
                <div className="btns"><button className="btn primary" onClick={() => { openProject(pid, "memory"); setInbox(false); }}>去验证</button></div>
              </div>
            ))}
            {pending.map((p) => (
              <div className="inbox-item" key={p.issue.id}>
                <div><span className="badge">拍板</span> 议题待你裁决：<b>{p.issue.title}</b><span className="hint"> · {p.project_name}</span></div>
                {p.issue.summary && <div className="hint">{short(p.issue.summary, 120)}</div>}
                <div className="hint">为什么是你：负责人没有裁决，或这个项目没有 AI 负责人；你始终可以拍板。</div>
                <div className="btns"><button className="btn primary" onClick={() => { openProject(p.issue.project_id, "issues"); setInbox(false); }}>去处理</button></div>
              </div>
            ))}
            {blockedMerges.map((b) => (
              <div className="inbox-item" key={b.task_id}>
                <div><span className="badge" style={{ color: "var(--warn)", borderColor: "var(--warn)" }}>合并被拦</span> <b>《{b.title}》</b> <span className="hint">· {b.employee}{b.project_id ? ` · ${projectName(b.project_id)}` : ""}</span></div>
                {b.kind === "conflict"
                  ? <div className="hint">合并冲突：{b.files.join("、")}。需要让 {b.employee} 先处理冲突，再合并。</div>
                  : b.dirty_files.length > 0
                    ? <div className="hint">主项目目录有未提交的改动，合并会被覆盖，所以被拦下了：<code>{b.dirty_files.join("、")}</code>。到终端里提交或还原这些文件（例如 <code>git -C {b.repo_path} checkout -- &lt;文件&gt;</code>），然后回来点“重新合并”。</div>
                    : <div className="hint">{b.reason}。主项目目录现在是干净的，可以重新合并。</div>}
                <div className="btns">
                  <button className="btn primary" disabled={!b.can_retry} title={b.can_retry ? "再合并一次" : "先处理主项目目录里未提交的改动"}
                    onClick={() => { void api.mergeTask(b.task_id).then((r) => { if (r.outcome === "conflict") setError(`合并冲突：${r.files.join("、")}`); else if (r.outcome === "blocked") setError(`仍然无法合并：${r.reason}`); else if (r.outcome === "open_action_items") setError(`评审里还有 ${r.items.length} 条“合并前”的行动项没处理，请先到会议页处理`); refreshInbox(); }).catch((e) => setError(String(e))); }}>重新合并</button>
                  {b.project_id && <button className="btn" onClick={() => { openProject(b.project_id!, "tasks"); setInbox(false); }}>去任务页</button>}
                  <button className="btn" onClick={() => refreshInbox()}>刷新</button>
                </div>
              </div>
            ))}
            {visibleStuck.map((x) => {
              const key = `${x.employee}:${x.since}:${x.kind}`;
              return (
                <div className="inbox-item" key={key}>
                  <div><span className="badge" style={{ color: "var(--warn)", borderColor: "var(--warn)" }}>卡住了</span> <b>{x.title}</b>{x.project_id && <span className="hint"> · {projectName(x.project_id)}</span>}</div>
                  <div className="hint">{x.detail}</div>
                  <div className="btns">
                    {x.hosts.map((h) => (
                      <button key={h} className="btn primary" title="加入全局沙箱白名单（设置里可以移除），下一次执行起生效"
                        onClick={() => { void api.addSandboxDomainChecked(h).then((ok) => { if (ok) { refreshInbox(); } }).catch((e) => setError(String(e))); }}>把 {h} 加入白名单</button>
                    ))}
                    {x.project_id && <button className="btn" onClick={() => { openProject(x.project_id!, x.tab as ProjectTab); if (x.meeting_id) setMeetingFocus(x.meeting_id); setInbox(false); }}>去看</button>}
                    <button className="btn" onClick={() => setStuckHidden((h) => [...h, key])}>先不管</button>
                  </div>
                </div>
              );
            })}
            {approvals.map((a) => (
              <div className="inbox-item" key={a.id}>
                <div><span className="badge">越权审批</span> <b>{a.employee}</b> 请求 <b>{a.tool}</b>{a.project_id && <span className="hint"> · {projectName(a.project_id)}</span>}</div>
                <div className="hint">为什么是你：工作区内的读写自动放行，这次操作超出了范围（{a.reason}）。</div>
                <code className="hint" style={{ whiteSpace: "pre-wrap" }}>{short(formatApprovalInput(a.tool, a.input), 240)}</code>
                <div className="btns">
                  <button className="btn primary" onClick={() => void decide(a, true)}>允许</button>
                  {a.tool === "SandboxNetworkAccess" && typeof a.input?.host === "string" && (
                    <button className="btn" title="这次允许，并把这个域名加入全局白名单，以后所有员工都不再为它询问你（在设置里可以移除）"
                      onClick={() => { void api.addSandboxDomainChecked(String(a.input.host)).then((ok) => { if (ok) void decide(a, true); }).catch((e) => setError(String(e))); }}>允许并加入白名单</button>
                  )}
                  <button className="btn danger" onClick={() => void decide(a, false)}>拒绝</button>
                  {a.project_id && <button className="btn" onClick={() => { openProject(a.project_id!); setInbox(false); }}>去项目</button>}
                </div>
              </div>
            ))}
          </div>
        )}
      </header>

      <div className="shell">
      <aside className={`projbar ${sideOpen ? "" : "slim"}`}>
          <div className="projbar-head"><span>公司 · {companies.length}</span></div>
          {projects.length > 6 && <input className="projbar-search" placeholder="搜索项目" value={projQuery} onChange={(e) => setProjQuery(e.target.value)} />}
          <div className="projbar-list">
            {companies.map((c) => {
              const own = projects.filter((p) => p.project.company_id === c.id);
              const shown = own.filter((p) => !projKeyword || p.project.name.toLowerCase().includes(projKeyword));
              if (projKeyword && shown.length === 0) return null;
              // 搜索时一律展开，免得匹配到的项目藏在收起的公司里
              const open = !!projKeyword || !folded.includes(c.id);
              return (
                <div className="company-group" key={c.id}>
                  <div className="company-row">
                    <button className="company-fold" onClick={() => toggleCompany(c.id)} title={open ? "收起" : "展开"} aria-expanded={open}>{open ? "▾" : "▸"}</button>
                    <button className={`scope ${scope.kind === "company" && company?.id === c.id ? "on" : ""}`} onClick={() => openCompany(c.id)} title={c.name}>
                      <span className="scope-name">{c.name}</span>{!open && own.some((p) => p.active_tasks > 0) && <i className="pip" title="有进行中的任务" />}
                    </button>
                  </div>
                  {open && shown.map((p) => (
                    <button key={p.project.id} className={`scope company-project ${scope.kind === "project" && scope.id === p.project.id ? "on" : ""}`} onClick={() => openProject(p.project.id)} title={p.project.name}>
                      <span className="scope-name">{p.project.name}</span>{p.active_tasks > 0 && <i className="pip" title={`${p.active_tasks} 个进行中任务`} />}
                    </button>
                  ))}
                  {open && own.length === 0 && <div className="hint company-empty">还没有项目</div>}
                </div>
              );
            })}
            {projKeyword && !projects.some((p) => p.project.name.toLowerCase().includes(projKeyword)) && <div className="hint" style={{ padding: "6px 10px" }}>没有匹配的项目</div>}
          </div>
        <div className="projbar-foot">
          <button className="scope" onClick={() => setNewCompany("")} title="创建公司"><span className="foot-ico">＋</span><span className="scope-name foot-label">创建公司</span></button>
          <button className={`scope ${scope.kind === "models" ? "on" : ""}`} onClick={() => setScope({ kind: "models" })} title="模型：LLM 通道、端点和每个通道里的模型"><span className="foot-ico">◈</span><span className="scope-name foot-label">模型</span></button>
          <button className={`scope ${scope.kind === "cost" ? "on" : ""}`} onClick={() => setScope({ kind: "cost" })} title="用量：调用次数、耗时、费用和每个会话的上下文"><span className="foot-ico">▤</span><span className="scope-name foot-label">用量</span></button>
          <button className={`scope ${scope.kind === "settings" ? "on" : ""}`} onClick={() => setScope({ kind: "settings" })} title="设置"><span className="foot-ico">⚙</span><span className="scope-name foot-label">设置</span></button>
        </div>
      </aside>
      <div className="shell-main">
      {tabs && (
        <div className="tabbar">
          {tabs.map(([k, label]) => (
            <button key={k} className={`tab ${activeTab === k ? "on" : ""}`} onClick={() => setTab(k)}>{label}{scope.kind === "project" && k === "actions" && liveActions > 0 && <span className="tab-count">{liveActions}</span>}</button>
          ))}
          {scope.kind === "project" && currentProject && <span className="hint tabbar-path" title={currentProject.project.path}>{currentProject.project.path}</span>}
        </div>
      )}

      {error && <div className="banner"><span>{error}</span><button onClick={() => setError("")}>✕</button></div>}

      <main className="content">
        {scope.kind === "company" && company && (
          <CompanyView key={company.id} tab={companyTab} cards={companyCards} projects={companyProjects} company={company} running={running} activities={activities} onOpenWork={openWork} events={events}
            onOpenProject={openProject} onGoScope={(k) => { setScope({ kind: k }); setInbox(false); }} onChanged={() => void reloadStatic()} onError={setError} />
        )}
        {scope.kind === "project" && currentProject && (
          <ProjectView key={currentProject.project.id} tab={projectTab} summary={currentProject} employees={employees.filter((e) => e.company_id === currentProject.project.company_id)} events={events}
            nameById={nameById} running={running} activities={activities} approvals={approvals} concurrency={concurrency}
            meetingFocus={meetingFocus} onFocusHandled={() => setMeetingFocus(null)} onOpenMeeting={(id) => { setProjectTab("meetings"); setMeetingFocus(id); }} onGoOnboarding={() => setProjectTab("onboarding")} onGoTab={(t) => setProjectTab(t)}
            onDecide={(a, allow) => void decide(a, allow)} onChanged={() => void reloadStatic()} onError={setError}
            onLeave={() => setScope({ kind: "company" })} />
        )}
        {scope.kind === "cost" && <UsageView events={events} onError={setError} />}
        {scope.kind === "models" && <ModelsView onError={setError} />}
        {scope.kind === "settings" && <SettingsView sched={sched} onConcurrency={(n) => void changeConcurrency(n)} onAction={schedAction} />}
      </main>
      </div>
      </div>
      {newCompany !== null && (
        <Modal title="创建公司" onClose={() => setNewCompany(null)} width={420}>
          <div className="form">
            <Field label="公司名称" hint="新公司从空白开始。员工只能属于一家公司，员工名称在所有公司之间不能重复。">
              <input autoFocus value={newCompany} onChange={(e) => setNewCompany(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing) void createCompany(); }} />
            </Field>
            <div className="form-btns"><button className="btn primary" disabled={!newCompany.trim()} onClick={() => void createCompany()}>创建</button></div>
          </div>
        </Modal>
      )}
    </div>
  );
}
