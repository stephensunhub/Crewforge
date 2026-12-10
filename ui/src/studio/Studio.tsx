// 左边用图标标签切换需求、文档、目录、规范；中间看内容；右边是 Spec / Vibe 对话窗口。
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Field, Modal, StateIcon, formatApprovalInput } from "../common";
import { ModelsView } from "../ModelsView";
import { SettingsView } from "../SettingsView";
import { useNavHistory } from "../useNav";
import { UsageView } from "../UsageView";
import { api } from "./api";
import { DocsPage } from "./Docs";
import { FileTree, FileView } from "./Files";
import { OVERALL_PATH, OverallPage } from "./Overall";
import { QuestionCard } from "./Question";
import { SessionList, SessionPage } from "./Sessions";
import { BY_REQUIREMENT, CasesPage, LAYER_NAME, LayerStatus, caseState, tally, type Layer as CaseLayer, type Running as CasesRunning } from "./Cases";
import { CHECK, StandardsPage } from "./Standards";
import { TerminalPanel } from "./Terminal";
import { ArchChat, NewRequirement, RequirementView, STEP_LABEL, SpecChat, VibeChat, finished, itemName, stepOf } from "./Work";
import type { AgentSession, Approval, Cases, ChatDetail, ArchDetail, Company, Detail, Docs, Entry, FileContent, Listing, Live, Overview, ResumeTarget, Standards, Summary, UpgradeView } from "./types";

/** 对话在后端的键。 */
const CHAT = "vibe";
/** 架构会话在后端的键 */
const ARCH = "arch";
/** 用例页“运行全部测试”在后端的键 */
const ALL_CASES = "all-cases";
/** 中间看什么："req"、"design"、"task:编号"、"case:编号" 是当前需求和它名下的内容；"doc:路径"（空路径是项目导图）；"file:路径"；"std:路径"（空路径是门禁状态）；"ovr:小节"（空是总体设计全文）；"cas:业务功能"（空是全部用例）。 */
const DOC = "doc:";
const FILE = "file:";
const STD = "std:";
const OVR = "ovr:";
const SES = "ses:";
const CAS = "cas:";

type Tab = "总体设计" | "需求" | "用例" | "文档" | "目录" | "规范" | "会话";
type Mode = "spec" | "vibe";
type Dialog =
  | { kind: "company" }
  | { kind: "project"; company: Company }
  | { kind: "standards"; company: Company };
type Page = "" | "models" | "usage" | "settings";

/** 线性图标，跟随文字颜色。 */
const ICONS = {
  back: "M10 3 5 8l5 5",
  forward: "M6 3l5 5-5 5",
  left: "M2.5 3h11v10h-11zM6 3v10",
  right: "M2.5 3h11v10h-11zM10 3v10",
  bell: "M4 11V7a4 4 0 0 1 8 0v4l1 1.5H3zM6.5 14a1.6 1.6 0 0 0 3 0",
  plus: "M8 3.5v9M3.5 8h9",
  spec: "M3 4l1.2 1.2L6.5 3M3 10l1.2 1.2L6.5 9M9 4h4.5M9 10h4.5",
  doc: "M4 2h5l3 3v9H4zM9 2v3h3M6 8.5h4M6 11h4",
  terminal: "M2.5 3h11v10h-11zM4.8 6.2 6.8 8l-2 1.8M8.2 10h3",
  folder: "M2 4.5a1 1 0 0 1 1-1h3.2l1.3 1.6H13a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1z",
  company: "M3 14V3h6v11M9 6.5h4V14M2 14h12M5 5.5h2M5 8h2M5 10.5h2",
  model: "M8 2l5 3v6l-5 3-5-3V5zM3 5l5 3 5-3M8 8v6",
  arch: "M8 2l6 3-6 3-6-3zM2 8l6 3 6-3M2 11l6 3 6-3",
  session: "M2.5 3h11v7H8.5L5.5 13v-3h-3zM5 6h6M5 8h4",
  cases: "M2.5 3h11v10h-11zM4.8 6.3l1.2 1.2 2-2.2M9.5 6.5h2.5M4.8 10.3l1.2 1.2 2-2.2M9.5 10.5h2.5",
  rules: "M8 2l5 2v4c0 3-2.2 5-5 6-2.8-1-5-3-5-6V4zM5.8 8l1.6 1.6L10.4 6.6",
  usage: "M3 13V8M8 13V3M13 13v-7",
  settings: "M8 5.8a2.2 2.2 0 1 0 0 4.4 2.2 2.2 0 0 0 0-4.4zM8 1.8v2M8 12.2v2M1.8 8h2M12.2 8h2M3.6 3.6 5 5M11 11l1.4 1.4M12.4 3.6 11 5M5 11l-1.4 1.4",
};
const Icon = ({ name }: { name: keyof typeof ICONS }) => (
  <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={ICONS[name]} /></svg>
);
const TABS: { tab: Tab; icon: keyof typeof ICONS }[] = [{ tab: "总体设计", icon: "arch" }, { tab: "需求", icon: "spec" }, { tab: "用例", icon: "cases" }, { tab: "文档", icon: "doc" }, { tab: "目录", icon: "folder" }, { tab: "规范", icon: "rules" }, { tab: "会话", icon: "session" }];
const PAGES: { page: Exclude<Page, "">; icon: keyof typeof ICONS; label: string }[] = [
  { page: "models", icon: "model", label: "模型" },
  { page: "usage", icon: "usage", label: "用量" },
  { page: "settings", icon: "settings", label: "设置" },
];
const QUIET: Live = { text: "", thinking: "" };
const remember = (key: string, value: string) => { try { localStorage.setItem(key, value); } catch { /* 记不住就算了 */ } };
const remembered = (key: string, fallback: string) => { try { return localStorage.getItem(key) ?? fallback; } catch { return fallback; } };

export default function Studio() {
  const [overview, setOverview] = useState<Overview>({ companies: [], projects: [], approvals: [], running: [], attention: [], quota: null });
  const [projectId, setProjectId] = useState(() => remembered("studio.project", ""));
  /** 当前需求；空表示还没选（右边显示“新需求”） */
  const [requirement, setRequirement] = useState("");
  const [shown, setShown] = useState("req");
  const [composing, setComposing] = useState(false);
  const [tab, setTab] = useState<Tab>(() => remembered("crewforge.tab", "需求") as Tab);
  const [mode, setMode] = useState<Mode>(() => remembered("crewforge.mode", "spec") as Mode);
  const [workspace, setWorkspace] = useState("");
  const [requirements, setRequirements] = useState<Summary[]>([]);
  const [detail, setDetail] = useState<Detail | null>(null);
  const [chat, setChat] = useState<ChatDetail | null>(null);
  const [archDetail, setArchDetail] = useState<ArchDetail | null>(null);
  const [docs, setDocs] = useState<Docs | null>(null);
  const [listing, setListing] = useState<Listing | null>(null);
  const [standards, setStandards] = useState<Standards | null>(null);
  const [cases, setCases] = useState<Cases | null>(null);
  /** 手动跑集成测试时显示界面（浏览器开窗口）；记住选择。流程里自动跑的不受影响 */
  const [headed, setHeaded] = useState(() => remembered("crewforge.headed", "0") === "1");
  useEffect(() => { remember("crewforge.headed", headed ? "1" : "0"); }, [headed]);
  /** 用例页正在跑哪一层（点的时候记下，用来只让那一层转圈、显示用时） */
  const [casesClicked, setCasesClicked] = useState<{ layer: CaseLayer | "ai"; since: number } | null>(null);
  const [upgrade, setUpgrade] = useState<UpgradeView | null>(null);
  const [agentSessions, setAgentSessions] = useState<AgentSession[]>([]);
  const [content, setContent] = useState<FileContent | null>(null);
  /** 从搜索结果打开文件时要定位的行；0 是不定位 */
  const [line, setLine] = useState(0);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [resumable, setResumable] = useState<ResumeTarget[]>([]);
  const [terminalOpen, setTerminalOpen] = useState(false);
  /** 按“项目/需求或对话”存正在生成的文字 */
  const [lives, setLives] = useState<Record<string, Live>>({});
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [error, setError] = useState("");
  const [page, setPage] = useState<Page>("");
  const [inbox, setInbox] = useState(false);
  /** 没打开项目时的当前公司；打开项目后以项目所属公司为准 */
  const [companyId, setCompanyId] = useState(() => remembered("studio.company", ""));
  const [companyMenu, setCompanyMenu] = useState(false);
  const [leftOpen, setLeftOpen] = useState(() => remembered("crewforge.side", "1") !== "0");
  const [rightOpen, setRightOpen] = useState(() => remembered("crewforge.panel", "1") !== "0");

  const terminalUsed = useRef(false);
  /** 手上这份文档清单属于哪个项目 */
  const docsOf = useRef("");
  const wanted = { projectId, requirement, shown, tab, mode, workspace };
  const selection = useRef(wanted);
  selection.current = wanted;

  const fail = useCallback((e: unknown) => setError(String(e)), []);

  const reload = useCallback(async () => {
    const at = selection.current;
    const stale = () => JSON.stringify(selection.current) !== JSON.stringify(at);
    try {
      const next = await api.overview();
      setOverview(next);
      if (!next.projects.some((p) => p.id === at.projectId)) {
        setRequirements([]); setDetail(null); setDocs(null); setStandards(null); docsOf.current = "";
        return;
      }
      const list = await api.requirements(at.projectId);
      // 整套文档读起来比其他内容重：执行中又没在看文档时沿用上次的
      const busy = next.running.some(([p]) => p === at.projectId);
      const tree = docsOf.current !== at.projectId || !busy || at.shown.startsWith(DOC) ? await api.docs(at.projectId) : null;
      const now = list.some((r) => r.id === at.requirement) ? at.requirement : list[list.length - 1]?.id ?? "";
      const found = now ? await api.requirement(at.projectId, now) : null;
      const talk = at.tab !== "总体设计" && at.mode === "vibe" ? await api.chat(at.projectId) : null;
      const architect = at.tab === "总体设计" ? await api.arch(at.projectId) : null;
      // 工作区可能已经不在了（换了项目、需求还没建工作区），退回主目录
      const files = at.tab === "目录" ? await api.files(at.projectId, at.workspace).catch(() => null) : null;
      const file = at.shown.startsWith(FILE) ? await api.file(at.projectId, at.workspace, at.shown.slice(FILE.length)).catch((e) => ({ text: "", note: String(e) })) : null;
      const rules = at.tab === "规范" || at.shown.startsWith(STD) ? await api.projectStandards(at.projectId) : null;
      const upgrading = rules ? await api.upgrade(at.projectId) : null;
      const caseView = at.tab === "用例" || at.shown.startsWith(CAS) ? await api.cases(at.projectId) : null;
      const agents = at.tab === "会话" || at.shown.startsWith(SES) ? await api.sessions(at.projectId) : null;
      const thread = at.tab === "总体设计" ? ARCH : at.mode === "vibe" ? talk?.view.id ?? "" : now;
      const log = thread ? await api.transcript(at.projectId, thread) : [];
      const sessions = thread ? await api.resumable(at.projectId, thread) : [];
      if (stale()) return;
      setEntries(log); setResumable(sessions);
      if (rules) setStandards(rules);
      if (upgrading) setUpgrade(upgrading);
      if (agents) setAgentSessions(agents);
      if (caseView) setCases(caseView);
      setRequirements(list);
      if (tree) { docsOf.current = at.projectId; setDocs(tree); }
      setRequirement(now); setDetail(found); setChat(talk); setArchDetail(architect); setContent(file);
      if (at.tab === "目录") { if (files) setListing(files); else if (at.workspace) setWorkspace(""); }
    } catch (e) {
      fail(e);
    }
  }, []);

  useEffect(() => { void reload(); }, [projectId, requirement, shown, tab, mode, workspace, reload]);

  useEffect(() => {
    // 执行时事件很密，合并成最多每 300ms 读一次
    let timer: number | undefined;
    const off = api.onChanged(() => {
      timer ??= window.setTimeout(() => { timer = undefined; void reload(); }, 300);
    });
    return () => { window.clearTimeout(timer); void off.then((f) => f()); };
  }, [reload]);

  useEffect(() => {
    const off = api.onDelta((d) => {
      const key = `${d.project_id}/${d.requirement}`;
      setLives((old) => {
        const live = old[key] ?? QUIET;
        return { ...old, [key]: { ...live, [d.kind]: live[d.kind] + d.text } };
      });
    });
    return () => { void off.then((f) => f()); };
  }, []);

  // 记录里多了成条的内容，对应的“正在生成”就清掉
  useEffect(() => { setLives({}); }, [entries.length]);

  useEffect(() => {
    const toggle = (e: KeyboardEvent) => { if (e.ctrlKey && e.key === "`") { e.preventDefault(); setTerminalOpen((v) => !v); } };
    window.addEventListener("keydown", toggle);
    return () => window.removeEventListener("keydown", toggle);
  }, []);

  useEffect(() => { remember("crewforge.side", leftOpen ? "1" : "0"); }, [leftOpen]);
  useEffect(() => { remember("crewforge.panel", rightOpen ? "1" : "0"); }, [rightOpen]);
  useEffect(() => { remember("crewforge.tab", tab); }, [tab]);
  useEffect(() => { remember("crewforge.mode", mode); }, [mode]);
  // 记下每家公司最后打开的项目
  const owner = overview.projects.find((p) => p.id === projectId)?.company_id;
  useEffect(() => {
    if (!owner) return;
    setCompanyId(owner); remember("studio.company", owner); remember(`studio.project.${owner}`, projectId);
  }, [owner, projectId]);

  const forget = () => {
    setEntries([]); setLives({}); setResumable([]);
    setRequirements([]); setDetail(null); setChat(null); setDocs(null); docsOf.current = "";
    setListing(null); setStandards(null); setCases(null); setUpgrade(null); setAgentSessions([]); setContent(null); setArchDetail(null); setWorkspace(""); setComposing(false);
  };

  // 全局前进 / 后退（顶栏按钮、鼠标侧键、Cmd+[ / Cmd+]）
  const nav = useNavHistory(
    { page, projectId, requirement, shown },
    (l) => l.page || `${l.projectId}/${l.requirement}/${l.shown}`,
    (l) => {
      setPage(l.page); setInbox(false); setError("");
      if (l.projectId !== selection.current.projectId) forget();
      setProjectId(l.projectId); setRequirement(l.requirement); setShown(l.shown);
    },
    (l) => !!l.page || overview.projects.some((p) => p.id === l.projectId),
  );

  const openProject = (id: string) => {
    setPage(""); setError("");
    remember("studio.project", id);
    forget(); setRequirement(""); setShown("req"); setProjectId(id);
  };
  /** 切公司：回到这家公司上次打开的项目，没有就开第一个。 */
  const openCompany = (id: string) => {
    setCompanyMenu(false); setPage("");
    setCompanyId(id); remember("studio.company", id);
    if (company?.id === id && project) return;
    const own = overview.projects.filter((p) => p.company_id === id);
    const last = remembered(`studio.project.${id}`, "");
    openProject(own.find((p) => p.id === last)?.id ?? own[0]?.id ?? "");
  };
  const show = (next: string) => { setPage(""); setError(""); if (next !== shown) { setContent(null); setShown(next); } };
  const openRequirement = (id: string) => {
    setComposing(false); setMode("spec"); show("req");
    if (id !== requirement) { setDetail(null); setRequirement(id); }
  };
  const openPart = (part: string) => { setComposing(false); setMode("spec"); show(part); };
  const openChat = () => { setPage(""); setMode("vibe"); setRightOpen(true); };
  const openItem = (project: string, item: string) => {
    setInbox(false);
    if (project !== projectId) openProject(project);
    if (item === CHAT) openChat(); else { openRequirement(item); setRightOpen(true); }
  };
  const newRequirement = () => { setPage(""); setMode("spec"); setComposing(true); setRightOpen(true); };
  const pickTab = (next: Tab) => {
    setPage("");
    if (next === "需求" && (shown.startsWith(OVR) || shown.startsWith(SES) || shown.startsWith(CAS))) setShown("req");
    if (next === "用例" && !shown.startsWith(CAS)) setShown(CAS);
    if (next === tab) setLeftOpen((v) => !v);
    else { setTab(next); setLeftOpen(true); }
  };

  const act = async (run: () => Promise<unknown>) => {
    setError("");
    try { await run(); await reload(); } catch (e) { fail(e); }
  };

  const project = overview.projects.find((p) => p.id === projectId);
  const company = overview.companies.find((c) => c.id === (project?.company_id ?? companyId)) ?? overview.companies[0];
  const ownProjects = overview.projects.filter((p) => p.company_id === company?.id);
  const nameOf = (id: string) => overview.projects.find((p) => p.id === id)?.name ?? id;
  const waiting = overview.approvals.length + overview.attention.length;
  const running = (item: string) => overview.running.some(([p, q]) => p === projectId && q === item);
  // 用例页的“正在执行”：后端只知道在跑，跑哪一层由点的时候记下（不知道时按单元算）
  const casesRunning: CasesRunning = running(ALL_CASES) ? { layer: casesClicked?.layer ?? "unit", since: casesClicked?.since ?? Date.now() } : null;
  const runCasesLayer = (layer: CaseLayer | "ai", scope?: { requirement?: string; case?: string }) => {
    setCasesClicked({ layer, since: Date.now() });
    void act(() => (layer === "ai" ? api.aiTest(projectId, scope, headed) : api.runAllCases(projectId, layer, scope, headed)));
  };
  const ATTENTION_ICON = { next: "play", approval: "play", review: "search", check: "search", split: "branch", prereq: "layers", arch: "arch", chat: "alert", stopped: "stop" } as const;
  const attentionLabel = { next: "等你点继续", approval: "等你点继续", review: "等你看改动", check: "核对有问题", split: "等你确认拆分", prereq: "等你确认前置需求", arch: "要先改架构", chat: "等你处理", stopped: "停下了" } as const;
  const groups = [...new Set(docs?.files.map((f) => f.group) ?? [])];
  const docPicked = shown.startsWith(DOC) ? shown.slice(DOC.length) : null;
  const filePicked = shown.startsWith(FILE) ? shown.slice(FILE.length) : "";
  const stdPicked = shown.startsWith(STD) ? shown.slice(STD.length) : null;
  const casPicked = shown.startsWith(CAS) ? shown.slice(CAS.length) : null;
  const onRequirement = docPicked === null && !filePicked && stdPicked === null && casPicked === null && !shown.startsWith(OVR) && !shown.startsWith(SES);
  const part = onRequirement ? shown : "req";
  const ovrPicked = shown.startsWith(OVR) ? shown.slice(OVR.length) : null;
  const sesPicked = shown.startsWith(SES) ? shown.slice(SES.length) : null;
  const ovrReal = docs?.files.find((f) => f.path === OVERALL_PATH);
  /** 项目里还没有总体设计时，显示架构师写的、等你批准的草稿 */
  const ovrDraft = !ovrReal ? archDetail?.view.draft ?? undefined : undefined;
  const ovrFile = ovrReal ?? ovrDraft;
  /** 从会话页跳到它关联的地方：需求、Vibe 对话或总体设计（架构会话） */
  const jumpToSession = (s: AgentSession) => {
    if (s.kind === "架构") { setTab("总体设计"); setRightOpen(true); setPage(""); return; }
    setTab("需求");
    if (s.kind === "对话") openChat(); else openRequirement(s.requirement);
  };
  /** 带着话跳到架构会话：输入框里预填好，由你确认后发送 */
  const [archPrefill, setArchPrefill] = useState({ key: 0, text: "" });
  /** 带着话去对话模式：输入框里预填好，由你确认后发送 */
  const [vibePrefill, setVibePrefill] = useState({ key: 0, text: "" });
  const goVibe = (text: string) => { setVibePrefill((old) => ({ key: old.key + 1, text })); if (tab === "总体设计") setTab("需求"); openChat(); };
  const askHeaded = () => goVibe(HEADED_REQUEST);
  const goArch = (text: string) => { setArchPrefill((old) => ({ key: old.key + 1, text })); setTab("总体设计"); setPage(""); setRightOpen(true); };
  const acceptArch = () => act(() => api.archAccept(project!.id));
  /** 右边的对话跟着左边的标签：总体设计里是唯一的架构会话，其他标签是 Spec / Vibe 二选一 */
  const archChat = tab === "总体设计";
  const scaffold = requirements.find((r) => r.level === "架构");
  const createScaffold = () => act(async () => { const made = await api.createScaffold(project!.id); setTab("需求"); openRequirement(made.id); });
  const plain = overview.approvals.filter((a) => a.tool !== "AskUserQuestion");
  const asks = overview.approvals.filter((a) => a.tool === "AskUserQuestion");
  const approvals = plain.length > 0 && (
    <div className="approvals">
      {plain.map((a) => (
        <ApprovalCard key={a.id} approval={a} project={nameOf(a.project_id)} onDecide={(allow, remember) => act(() => api.respondApproval(a.id, allow, undefined, remember))} />
      ))}
    </div>
  );
  /** 模型的提问：选项按钮卡片，放在对话输入框上方（样式里用 order 排在输入框前） */
  const questions = asks.length > 0 && (
    <div className="questions">
      {asks.map((a) => (
        <QuestionCard key={a.id} approval={a} project={nameOf(a.project_id)} onAnswer={(answers) => act(() => api.respondApproval(a.id, true, answers))} onSkip={() => act(() => api.respondApproval(a.id, false))} />
      ))}
    </div>
  );
  const chatShown = rightOpen && project && !page;
  if (terminalOpen) terminalUsed.current = true;
  // 看目录时跟着所选工作区；否则跟着当前需求（它还没完成时有自己的工作区）
  const terminalWorkspace = tab === "目录" ? workspace : requirements.some((r) => r.id === requirement && !finished(r.status) && r.status !== "设计") ? requirement : "";
  const workspaceLabel = workspace ? (workspace.startsWith("v") ? "对话分支" : `需求 ${workspace} 的分支`) : "项目主目录";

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
          <button className={`icon-btn ${terminalOpen ? "on" : ""}`} onClick={() => { setPage(""); setTerminalOpen((v) => !v); }} title={terminalOpen ? "收起终端（Ctrl+`）" : "打开终端（Ctrl+`）"} aria-label="终端"><Icon name="terminal" /></button>
          <button className={`icon-btn ${rightOpen ? "on" : ""}`} onClick={() => setRightOpen((v) => !v)} title={rightOpen ? "收起对话窗口" : "打开对话窗口"} aria-label="对话窗口"><Icon name="right" /></button>
        </div>
        {inbox && (
          <div className="inbox">
            <b>待你处理</b>
            {waiting === 0 && <div className="hint" style={{ padding: "10px 0" }}>现在没有需要你处理的事项。</div>}
            {overview.approvals.map((a) => (
              <div className="inbox-item" key={a.id}>
                <div><span className="badge"><StateIcon name="shield" label="审批" /></span> {a.role}请求执行 {a.tool}<span className="hint"> · {nameOf(a.project_id)}</span></div>
                <div className="btns"><button className="btn primary" onClick={() => openItem(a.project_id, a.requirement)} title="去处理" aria-label="去处理"><StateIcon name="next" /></button></div>
              </div>
            ))}
            {overview.attention.map((x) => (
              <div className="inbox-item" key={`${x.project_id}/${x.requirement}`}>
                <div><span className="badge"><StateIcon name={ATTENTION_ICON[x.kind]} label={attentionLabel[x.kind]} /></span> {x.kind === "chat" ? "" : x.requirement} {x.name}<span className="hint"> · {nameOf(x.project_id)}</span></div>
                <div className="btns"><button className="btn primary" onClick={() => openItem(x.project_id, x.requirement)} title="去看看" aria-label="去看看"><StateIcon name="next" /></button></div>
              </div>
            ))}
          </div>
        )}
      </header>
      {error && <div className="banner"><span style={{ whiteSpace: "pre-wrap" }}>{error}</span><button onClick={() => setError("")} title="关闭" aria-label="关闭"><StateIcon name="x" /></button></div>}
      <div className="shell">
        <nav className="rail" aria-label="视图">
          {TABS.map((t) => (
            <button key={t.tab} className={!page && leftOpen && tab === t.tab ? "on" : ""} onClick={() => pickTab(t.tab)} aria-pressed={tab === t.tab}>
              <Icon name={t.icon} /><span>{t.tab}</span>
            </button>
          ))}
          <i className="spacer" />
          <button className={companyMenu ? "on" : ""} onClick={() => setCompanyMenu((v) => !v)} title={company ? `当前公司：${company.name}` : "公司"} aria-haspopup="menu" aria-expanded={companyMenu}><Icon name="company" /><span>公司</span></button>
          {companyMenu && <>
            <div className="menu-shade" onClick={() => setCompanyMenu(false)} />
            <div className="company-menu" role="menu" aria-label="公司">
              {overview.companies.map((c) => (
                <button key={c.id} role="menuitemradio" aria-checked={c.id === company?.id} onClick={() => openCompany(c.id)} title={c.description || c.name}>
                  <span className="scope-name">{c.name}</span>{c.id === company?.id && <span aria-hidden="true">✓</span>}
                </button>
              ))}
              <button role="menuitem" className="new" onClick={() => { setCompanyMenu(false); setDialog({ kind: "company" }); }} title="新公司" aria-label="新公司"><StateIcon name="plus" /></button>
            </div>
          </>}
          {PAGES.map((x) => (
            <button key={x.page} className={page === x.page ? "on" : ""} onClick={() => setPage(x.page)}><Icon name={x.icon} /><span>{x.label}</span></button>
          ))}
        </nav>
        {leftOpen && (
          <aside className="nav">
            <div className="nav-project">
              <select value={project ? projectId : ""} onChange={(e) => openProject(e.target.value)} aria-label="当前项目">
                {!project && <option value="">{ownProjects.length > 0 ? "选一个项目" : "还没有项目"}</option>}
                {ownProjects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
              </select>
              {company && (
                <div className="nav-company">
                  <span className="scope-name" title={company.name}>{company.name}</span>
                  <button className="link" onClick={() => setDialog({ kind: "standards", company })} title="公司规范" aria-label="公司规范"><StateIcon name="shield" /></button>
                  <button className="link" onClick={() => setDialog({ kind: "project", company })} title="新项目" aria-label="新项目"><StateIcon name="plus" /></button>
                </div>
              )}
            </div>
            <div className="nav-head">
              <span>{tab}</span>
              {tab === "需求" && project && <button className="icon-btn" title="新需求" aria-label="新需求" onClick={newRequirement}><Icon name="plus" /></button>}
            </div>
            {tab === "目录" && project && (
              <div className="nav-tools">
                <select value={workspace} onChange={(e) => { setWorkspace(e.target.value); setListing(null); if (filePicked) show("req"); }} aria-label="工作区">
                  <option value="">项目主目录</option>
                  {requirements.filter((r) => !finished(r.status)).map((r) => <option key={r.id} value={r.id}>需求 {r.id} 的分支</option>)}
                  {workspace && !requirements.some((r) => r.id === workspace && !finished(r.status)) && <option value={workspace}>{workspaceLabel}</option>}
                </select>
              </div>
            )}
            <div className="nav-list">
              {!project ? null : tab === "总体设计" ? (() => {
                const file = ovrFile;
                const item = (key: string, label: string) => (
                  <button key={key} className={`nav-item ${!page && ovrPicked === key ? "on" : ""}`} onClick={() => show(OVR + key)}><span className="scope-name">{label}</span></button>
                );
                return !docs ? <div className="hint nav-empty"><StateIcon name="spinner" label="加载中" spin /></div>
                  : !file ? <div className="hint nav-empty">还没有总体设计</div>
                  : <>{ovrDraft && <div className="hint nav-empty"><StateIcon name="pencil" label="草稿，等你批准" /></div>}{item("", "全文")}{file.map.children.map((c) => item(c.label, c.label))}</>;
              })() : tab === "需求" ? <>
                {requirements.length === 0 && <div className="hint nav-empty">还没有需求</div>}
                {requirements.map((r) => (
                  <div key={r.id}>
                    <button className={`nav-item ${!page && shown === "req" && r.id === requirement && !composing ? "on" : ""}`} onClick={() => openRequirement(r.id)} title={`${r.level} · ${STEP_LABEL[r.status] ?? r.status}`}>
                      <span className="scope-name">{r.id} {r.name}</span>
                      <ReqState status={r.status} level={r.level} running={running(r.id)} done={r.tasks_done} total={r.tasks_total} />
                    </button>
                    {detail?.view.summary.id === r.id && r.id === requirement && r.status !== "已拆分" && (
                      <RequirementTree view={detail.view} picked={!page && !composing ? shown : ""} onPick={openPart} running={detail.running} onRunCases={(layer) => act(() => api.runCases(project.id, detail.view.summary.id, layer, headed))} headed={headed} onHeaded={setHeaded} onAskHeaded={askHeaded} />
                    )}
                  </div>
                ))}
              </> : tab === "用例" ? (cases ? <>
                {(["unit", "integration"] as const).map((layer) => {
                  const last = cases.last_runs.find((r) => r.layer === layer);
                  return (
                    <button key={layer} className="nav-item" disabled={!!casesRunning} onClick={() => runCasesLayer(layer)}
                      title={`${layer === "unit" ? "在主目录跑全部单元测试（单元门禁的命令）" : "在主目录跑全部集成测试（scripts/e2e，像用户一样操作真实的产品）"}${last ? `。上次（${new Date(last.at).toLocaleString("zh-CN")}）：${last.summary}` : "。还没跑过"}`}>
                      <span className="scope-name">全部：跑{LAYER_NAME[layer]}测试</span>
                      <span className={`nav-state ${casesRunning?.layer === layer ? "" : last ? (last.ok ? "done" : "attention") : ""}`}><LayerStatus layer={layer} running={casesRunning} last={last} /></span>
                    </button>
                  );
                })}
                <HeadedToggle headed={headed} onChange={setHeaded} supported={cases.headed_supported} onAsk={askHeaded} />
                <button className={`nav-item ${!page && casPicked === "" ? "on" : ""}`} onClick={() => show(CAS)}><span className="scope-name">全部用例</span><span className="nav-state">{cases.groups.reduce((n, g) => n + g.items.length, 0)}</span></button>
                {(() => {
                  const entry = (key: string, label: string, items: typeof cases.groups[number]["items"], title: string) => {
                    const { passed, failed } = tally(items);
                    return (
                      <button key={key} className={`nav-item ${!page && casPicked === key ? "on" : ""}`} onClick={() => show(CAS + key)} title={title}>
                        <span className="scope-name">{label}</span>
                        <span className={`nav-state ${failed ? "bad" : passed === items.length && passed > 0 ? "done" : ""}`}>{failed ? <><StateIcon name="x" label={`失败 ${failed} 条`} />{failed}</> : `${passed}/${items.length}`}</span>
                      </button>
                    );
                  };
                  const all = cases.groups.flatMap((g) => g.items);
                  return <>
                    <details className="nav-group" open><summary>按业务功能<span className="nav-state">{cases.groups.length}</span></summary>
                      {cases.groups.map((g) => entry(g.name, g.name, g.items, g.path))}
                    </details>
                    {cases.requirements.length > 0 && <details className="nav-group" open><summary>按需求<span className="nav-state">{cases.requirements.length}</span></summary>
                      {cases.requirements.map((r) => entry(BY_REQUIREMENT + r.id, `${r.id} ${r.name}`, all.filter((c) => c.requirements.includes(r.id)), `需求 ${r.id} 的用例`))}
                    </details>}
                  </>;
                })()}
              </> : <div className="hint nav-empty"><StateIcon name="spinner" label="加载中" spin /></div>)
              : tab === "文档" ? <>
                <button className={`nav-item ${!page && docPicked === "" ? "on" : ""}`} onClick={() => show(DOC)}><span className="scope-name">整个项目（导图）</span></button>
                {groups.map((group) => {
                  const files = docs!.files.filter((f) => f.group === group);
                  const item = (path: string, label: string) => (
                    <button key={path} className={`nav-item ${!page && docPicked === path ? "on" : ""}`} onClick={() => show(DOC + path)} title={path}><span className="scope-name">{label}</span></button>
                  );
                  // 一组只有一篇且同名（范围、技术地图等）时不用再套一层
                  if (files.length === 1 && files[0].path.endsWith(`${group}.md`)) return item(files[0].path, group);
                  return (
                    <details key={group} className="nav-group" open>
                      <summary>{group}<span className="nav-state">{files.length}</span></summary>
                      {files.map((f) => item(f.path, f.path.split("/").pop()!.replace(/\.md$/, "")))}
                    </details>
                  );
                })}
              </> : tab === "规范" ? (standards ? <>
                {["项目约定", "通用协议"].map((group) => (
                  <details key={group} className="nav-group" open>
                    <summary>{group}{group === "通用协议" && standards.version && <span className="nav-state">{standards.version}</span>}</summary>
                    {standards.docs.filter((d) => d.group === group).map((d) => (
                      <button key={d.path} className={`nav-item ${!page && stdPicked === d.path ? "on" : ""}`} onClick={() => show(STD + d.path)} title={d.path}><span className="scope-name">{d.path.split("/").pop()!.replace(/\.md$/, "")}</span></button>
                    ))}
                  </details>
                ))}
                <button className={`nav-item ${!page && stdPicked === "" ? "on" : ""}`} onClick={() => show(STD)}><span className="scope-name">门禁状态</span></button>
                <button className={`nav-item ${!page && stdPicked === CHECK ? "on" : ""}`} onClick={() => show(STD + CHECK)}>
                  <span className="scope-name">结构自检</span>
                  <span className={`nav-state ${standards.structure.ran && standards.structure.ok && !standards.structure.outdated ? "done" : "attention"}`}>{!standards.structure.ran ? <StateIcon name="circle" label="未运行" /> : standards.structure.ok ? (standards.structure.outdated ? <StateIcon name="alert" label="内置框架版本更新，副本旧了" /> : <StateIcon name="check-circle" label="通过" />) : <><StateIcon name="alert" label={`${standards.structure.problems.length} 项问题`} />{standards.structure.problems.length}</>}</span>
                </button>
              </> : <div className="hint nav-empty"><StateIcon name="spinner" label="加载中" spin /></div>)
              : tab === "会话" ? <SessionList sessions={agentSessions} picked={sesPicked ?? agentSessions[0]?.id ?? ""} onPick={(id) => show(SES + id)} />
              : listing ? <FileTree key={`${projectId}/${workspace}`} listing={listing} picked={filePicked} onOpen={(path, at = 0) => { setLine(at); show(FILE + path); }} onSearch={(query) => api.search(projectId, workspace, query)} /> : <div className="hint nav-empty"><StateIcon name="spinner" label="加载中" spin /></div>}
            </div>
          </aside>
        )}
        <main className="center">
          {!chatShown && approvals}
          {!chatShown && questions}
          {page === "models" ? <ModelsView onError={setError} />
            : page === "usage" ? <UsageView onError={setError} />
            : page === "settings" ? <SettingsView onError={setError} />
            : !project ? (
              <div className="placeholder">
                <img src="/logo.png" alt="" />
                <h2>{!company ? "先创建一家公司" : ownProjects.length === 0 ? `${company.name} 还没有项目` : "选一个项目"}</h2>
                <div className="hint">项目内容放在它自己仓库的 Markdown 里。</div>
                {!company ? <button className="btn primary" onClick={() => setDialog({ kind: "company" })} title="新公司" aria-label="新公司"><StateIcon name="plus" /></button>
                  : ownProjects.length === 0 && <button className="btn primary" onClick={() => setDialog({ kind: "project", company })} title="新项目" aria-label="新项目"><StateIcon name="plus" /></button>}
              </div>
            ) : tab === "总体设计" && ovrPicked === null ? <OverallPage key={project.id} file={ovrFile} section="" scaffold={scaffold} onScaffold={createScaffold} draft={!!ovrDraft} onAccept={acceptArch} />
            : ovrPicked !== null ? <OverallPage key={`${project.id}/${shown}`} file={ovrFile} section={ovrPicked} scaffold={scaffold} onScaffold={createScaffold} draft={!!ovrDraft} onAccept={acceptArch} />
            : tab === "会话" ? <SessionPage key={`${project.id}/${sesPicked ?? ""}`} session={agentSessions.find((s) => s.id === (sesPicked ?? agentSessions[0]?.id))} onJump={jumpToSession} />
            : casPicked !== null ? cases && <CasesPage key={`${project.id}/${shown}`} cases={cases} group={casPicked} running={casesRunning} onRun={(layer, scope) => runCasesLayer(layer, scope)} />
            : stdPicked !== null ? standards && <StandardsPage key={`${project.id}/${shown}`} standards={standards} path={stdPicked} upgrade={upgrade} onPrepare={() => act(() => api.upgradePrepare(project.id))} onAccept={() => act(() => api.upgradeAccept(project.id))} onDiscard={() => act(() => api.upgradeDiscard(project.id))} />
            : docPicked !== null ? docs && <DocsPage key={`${project.id}/${shown}`} docs={docs} path={docPicked} />
              : filePicked ? (
                <FileView key={`${project.id}/${workspace}/${filePicked}`} path={filePicked} content={content} where={workspaceLabel} line={line} onReveal={() => act(() => api.reveal(project.id, workspace, filePicked))} />
              ) : detail ? <RequirementView key={`${project.id}/${detail.view.summary.id}`} detail={detail} item={part} onPick={openPart} onImplementTask={(task) => act(() => api.implementTask(project.id, detail.view.summary.id, task))} />
              : requirements.length === 0 && (
                <div className="placeholder">
                  <h2>还没有需求</h2>
                  <div className="hint">在右边说一句要做什么；小改动用 Vibe。</div>
                  <button className="btn primary" onClick={newRequirement} title="新需求" aria-label="新需求"><StateIcon name="plus" /></button>
                </div>
              )}
          {/* 终端第一次打开后一直挂着，收起或切到其他页时只隐藏 */}
          {project && (terminalOpen || terminalUsed.current) && (
            <TerminalPanel
              visible={terminalOpen && !page}
              projectId={project.id}
              workspace={terminalWorkspace}
              label={terminalWorkspace ? `${terminalWorkspace.startsWith("v") ? "对话" : `需求 ${terminalWorkspace}`} 的工作区` : "项目主目录"}
              resumable={resumable}
              onHide={() => setTerminalOpen(false)}
              onError={setError}
            />
          )}
        </main>
        {chatShown && (
          <aside className="chat">
            <div className="chat-head">
              {archChat ? (
                <div className="chat-subject"><b>架构会话</b><span className="hint scope-name">{running(ARCH) ? <StateIcon name="spinner" label="执行中" spin /> : "基础设施和总体架构"}</span></div>
              ) : <>
              <div className="seg wide-seg" role="tablist" aria-label="对话方式">
                <button role="tab" aria-selected={mode === "spec"} className={mode === "spec" ? "on" : ""} onClick={() => setMode("spec")} title="Spec：围绕一个需求，逐步推进" aria-label="Spec"><StateIcon name="spec" /></button>
                <button role="tab" aria-selected={mode === "vibe"} className={mode === "vibe" ? "on" : ""} onClick={() => setMode("vibe")} title={`Vibe：小改动，直接对话${running(CHAT) ? "（执行中）" : ""}`} aria-label="Vibe"><StateIcon name={running(CHAT) ? "spinner" : "bolt"} spin={running(CHAT)} /></button>
              </div>
              <div className="chat-subject">
                {mode === "vibe" ? <span className="hint"><StateIcon name="bolt" label="小改动直接说" /></span>
                  : composing || !detail ? <span className="hint"><StateIcon name="plus" label="新需求" /></span>
                  : <><span className="scope-name hint">{detail.view.summary.id} {detail.view.summary.name}</span><button className="link" onClick={newRequirement} title="新需求" aria-label="新需求"><StateIcon name="plus" /></button></>}
                {mode === "spec" && composing && detail && <button className="link" onClick={() => setComposing(false)} title={`返回 ${detail.view.summary.id}`} aria-label={`返回 ${detail.view.summary.id}`}><StateIcon name="prev" /></button>}
              </div>
              </>}
            </div>
            {approvals}
            {archChat ? (archDetail ? (
              <ArchChat
                key={project.id}
                detail={archDetail}
                hasOverall={!!ovrReal}
                prefill={archPrefill}
                entries={entries}
                live={lives[`${project.id}/${ARCH}`] ?? QUIET}
                onStop={() => act(() => api.stop(project.id, ARCH))}
                onSend={(message) => act(() => api.archSend(project.id, message))}
                onAccept={() => act(() => api.archAccept(project.id))}
                onDiscard={() => act(() => api.archDiscard(project.id))}
                onCompact={() => act(() => api.archCompact(project.id))}
              />
            ) : <div className="stream hint"><StateIcon name="spinner" label="加载中" spin /></div>)
              : mode === "vibe" ? (chat ? (
              <VibeChat
                key={`${project.id}/${chat.view.id}`}
                detail={chat}
                prefill={vibePrefill}
                entries={entries}
                live={lives[`${project.id}/${CHAT}`] ?? QUIET}
                onStop={() => act(() => api.stop(project.id, chat.view.id))}
                onSend={(message) => act(() => api.chatSend(project.id, message))}
                onAccept={() => act(() => api.chatAccept(project.id))}
                onClose={() => act(() => api.chatClose(project.id))}
                onConvert={(name) => act(async () => { const made = await api.chatConvert(project.id, name); openRequirement(made.id); })}
              />
            ) : <div className="stream hint"><StateIcon name="spinner" label="加载中" spin /></div>)
              : composing || (!detail && requirements.length === 0) ? (
                <NewRequirement key={project.id} onCreate={(name, level, goal) => act(async () => { const made = await api.createRequirement(project.id, name, level, goal); openRequirement(made.id); })} />
              ) : detail ? (
                <SpecChat
                  key={`${project.id}/${detail.view.summary.id}`}
                  detail={detail}
                  subject={onRequirement ? itemName(detail.view, shown) : ""}
                  entries={entries}
                  live={lives[`${project.id}/${detail.view.summary.id}`] ?? QUIET}
                  onStop={() => act(() => api.stop(project.id, detail.view.summary.id))}
                  onAdvance={() => act(() => api.advance(project.id, detail.view.summary.id))}
                  onRevise={(role, comment) => act(() => api.revise(project.id, detail.view.summary.id, role, comment))}
                  onImplement={() => act(() => api.implement(project.id, detail.view.summary.id))}
                  onImplementTask={(task) => act(() => api.implementTask(project.id, detail.view.summary.id, task))}
                  onAccept={() => act(() => api.accept(project.id, detail.view.summary.id))}
                  onUnblock={(role, comment) => act(() => api.unblock(project.id, detail.view.summary.id, role, comment))}
                  onConfirmSplit={(items) => act(async () => { const made = await api.confirmSplit(project.id, detail.view.summary.id, items); openRequirement(made.id); })}
                  onDeclineSplit={() => act(() => api.declineSplit(project.id, detail.view.summary.id))}
                  onConfirmPrereq={(items) => act(async () => { const made = await api.confirmPrereq(project.id, detail.view.summary.id, items); openRequirement(made.id); })}
                  onDeclinePrereq={() => act(() => api.declinePrereq(project.id, detail.view.summary.id))}
                  onGoArch={(reason) => goArch(`需求 ${detail.view.summary.id} ${detail.view.summary.name} 需要先改架构：${reason}\n\n请评估，需要的话按这个需求的要求更新总体设计。`)}
                  onResumeArch={() => act(() => api.archResume(project.id, detail.view.summary.id))}
                  onDeclineArch={() => act(() => api.archDecline(project.id, detail.view.summary.id))}
                  onResumeTaskArch={() => act(() => api.taskArchResume(project.id, detail.view.summary.id))}
                  onDeclineTaskArch={() => act(() => api.taskArchDecline(project.id, detail.view.summary.id))}
                  onReopenDesign={() => act(() => api.reopenDesign(project.id, detail.view.summary.id))}
                  onReassess={() => act(() => api.archReassess(project.id, detail.view.summary.id))}
                />
              ) : <div className="stream hint"><StateIcon name="spinner" label="加载中" spin /></div>}
          {questions}
          </aside>
        )}
      </div>
      {dialog && (
        <Dialogs
          dialog={dialog}
          onClose={() => setDialog(null)}
          onProject={(id) => { setDialog(null); openProject(id); }}
          onCompany={(id) => { setDialog(null); setCompanyId(id); remember("studio.company", id); openProject(""); void reload(); }}
          onDone={() => { setDialog(null); void reload(); }}
        />
      )}
    </div>
  );
}

const LEVEL_ICON: Record<string, string> = { M: "level-m", L: "level-l", 高风险: "alert", 架构: "arch" };

/** 需求的状态：行上的数字是任务完成数；第几步放在图标的悬停提示里（详情页上方有进度条）。 */
function ReqState({ status, level, running, done, total }: { status: string; level: string; running: boolean; done: number; total: number }) {
  const { steps, step } = stepOf(status, level);
  const no = step >= 0 && status !== "完成" ? `${step + 1}/${steps.length}` : "";
  const label = `${running ? "执行中 · " : ""}${no ? `第 ${no} 步 ` : ""}${STEP_LABEL[status] ?? status}`;
  const [icon, tone] = running ? ["spinner", "attention"]
    : status === "完成" ? ["check-circle", "done"]
    : status === "已拆分" ? ["branch", ""]
    : status === "待确认拆分" || status === "待确认前置" || status === "待确认架构" ? ["alert", "attention"]
    : status === "等前置" ? ["circle", "attention"]
    : status === "实施中" ? ["circle", "attention"]
    : ["play", "attention"];
  return <span className={`nav-state ${tone}`}><StateIcon name={LEVEL_ICON[level] ?? "dot"} label={`级别：${level}`} /> {total > 0 && <span className="step-no" title={`任务 ${done}/${total} 完成`}>{done}/{total} </span>}<StateIcon name={icon} label={label} spin={running} /></span>;
}

/** 任务的状态：已完成 / 阻塞 / 进行中 / 待开始。 */
function TaskState({ task }: { task: Detail["view"]["tasks"][number] }) {
  if (task.state === "完成") return <StateIcon name="check-circle" label="已完成" />;
  if (task.state === "阻塞") return <StateIcon name="alert" label="阻塞" />;
  if (task.state === "取消") return <StateIcon name="x" label="已取消" />;
  if (task.state === "进行中") return <StateIcon name="spinner" label={task.phase || "进行中"} />;
  return <StateIcon name="circle" label="待开始" />;
}

/** 当前需求下面的三样：一个设计、若干任务、若干用例。 */
/** 让开发给项目加上“显示界面”的支持：在对话模式里预填的话 */
const HEADED_REQUEST = "让集成测试支持手动运行时显示界面：scripts/e2e 和测试配置读环境变量 CREWFORGE_HEADED，等于 1 时用看得见的方式运行（浏览器开窗口，比如 Playwright 的 headless 设为 false），整轮只开一个窗口，测试在里面一个接一个地跑（比如复用同一个浏览器窗口、每个测试开新标签页，测试之间清空存储保持隔离），不要每个测试开关一个窗口、反复抢焦点；没设时照常不显示。只改测试的运行配置，不改业务代码和测试内容。";

/**
 * “集成测试运行时显示界面”的开关：项目按约定读 CREWFORGE_HEADED=1，浏览器项目会开窗口。
 * 项目还不支持时勾了也照常在后台跑：说出来，并给一个让开发加上的入口（对话模式，预填好要求）。
 */
function HeadedToggle({ headed, onChange, supported, onAsk }: { headed: boolean; onChange: (v: boolean) => void; supported: boolean; onAsk: () => void }) {
  return <>
    <label className="nav-item" title="手动跑集成测试时用看得见的方式运行（浏览器开窗口；桌面应用、模拟器本来就有界面）。要项目的集成测试配置支持 CREWFORGE_HEADED=1。流程里自动跑的测试不受影响，始终不显示">
      <input type="checkbox" checked={headed} onChange={(e) => onChange(e.target.checked)} /> <span className="scope-name">集成测试显示界面</span>
    </label>
    {headed && (!supported ? (
      <div className="hint nav-empty" style={{ whiteSpace: "normal" }}>
        这个项目的集成测试还不支持显示界面（脚本和配置里没有读 CREWFORGE_HEADED 的地方），勾了也照常在后台跑。
        <button className="link" onClick={onAsk}>让开发加上</button>
      </div>
    ) : (
      <div className="hint nav-empty" style={{ whiteSpace: "normal" }}>
        应当整轮只开一个窗口、测试顺序跑。如果还是每个测试开关窗口、抢焦点，<button className="link" onClick={onAsk}>让开发调整显示方式</button>
      </div>
    ))}
  </>;
}

function RequirementTree({ view, picked, onPick, running, onRunCases, headed, onHeaded, onAskHeaded }: { view: Detail["view"]; picked: string; onPick: (part: string) => void; running: boolean; onRunCases: (layer: "unit" | "integration") => void; headed: boolean; onHeaded: (v: boolean) => void; onAskHeaded: () => void }) {
  const leaf = (part: string, label: string, state: ReactNode, tone = "") => (
    <button key={part} className={`nav-item ${picked === part ? "on" : ""}`} onClick={() => onPick(part)} title={label}>
      <span className="scope-name">{label}</span><span className={`nav-state ${tone}`}>{state}</span>
    </button>
  );
  const group = (name: string, count: number, empty: string, children: ReactNode) => count === 0
    ? <div className="nav-none">{name}<span className="nav-state"><StateIcon name="circle" label={empty} /></span></div>
    : <details className="nav-group" open><summary>{name}<span className="nav-state">{count}</span></summary>{children}</details>;
  return (
    <div className="nav-tree">
      {view.designs.length === 0 ? <div className="nav-none">设计<span className="nav-state"><StateIcon name="circle" label="还没写" /></span></div> : leaf("design", "设计", "")}
      {group("任务", view.tasks.length, "拆任务后有", view.tasks.map((t) => leaf(`task:${t.id}`, `${t.id} ${t.title}`, <TaskState task={t} />, t.state === "完成" ? "done" : t.state === "阻塞" ? "attention" : "")))}
      {group("用例", view.case_items.length, view.summary.level === "架构" ? "骨架需求不写用例" : "还没写", <>
        {view.case_items.some((c) => c.verify === "自动") && (
          (["unit", "integration"] as const).map((layer) => (
            <button key={layer} className="nav-item" disabled={running} onClick={() => onRunCases(layer)} title={`${layer === "unit" ? "在这个需求的分支上跑单元测试（单元门禁的命令）" : "在这个需求的分支上跑集成测试（scripts/e2e，像用户一样操作真实的产品）"}。${view.case_run_errors.filter((e) => e.startsWith(LAYER_NAME[layer])).join("\n") || (view.case_run_at ? `上次运行：${new Date(view.case_run_at).toLocaleString("zh-CN")}` : "还没运行过")}`}>
              <span className="scope-name">跑{LAYER_NAME[layer]}测试</span><span className={`nav-state ${view.case_run_errors.some((e) => e.startsWith(LAYER_NAME[layer])) ? "attention" : ""}`}><StateIcon name={view.case_run_errors.some((e) => e.startsWith(LAYER_NAME[layer])) ? "alert" : "play"} label={`跑${LAYER_NAME[layer]}测试`} /></span>
            </button>
          ))
        )}
        {view.case_items.some((c) => c.verify === "自动") && <HeadedToggle headed={headed} onChange={onHeaded} supported={view.headed_supported} onAsk={onAskHeaded} />}
        {view.case_items.map((c) => {
          const s = caseState(c);
          return leaf(`case:${c.id}`, `${c.id} ${c.title}`, <StateIcon name={s.icon} label={s.label} />, s.tone);
        })}
      </>)}
    </div>
  );
}

function ApprovalCard({ approval, project, onDecide }: { approval: Approval; project: string; onDecide: (allow: boolean, remember?: boolean) => void }) {
  return (
    <div className="apv">
      <b>{approval.role}请求执行 {approval.tool}</b>
      <div className="hint">{project} · {approval.requirement === CHAT ? "对话" : `需求 ${approval.requirement}`} · {approval.reason}</div>
      <pre>{formatApprovalInput(approval.tool, approval.input)}</pre>
      <div className="btns">
        <button className="btn primary" onClick={() => onDecide(true)} title="允许" aria-label="允许"><StateIcon name="check" /></button>
        <button className="btn danger" onClick={() => onDecide(false)} title="拒绝" aria-label="拒绝"><StateIcon name="x" /></button>
        {approval.remember && (
          <button className="btn" onClick={() => onDecide(true, true)} title={`这个项目让 AI 测试时，以“${approval.remember}”开头的命令以后都不再问（只在让 AI 测试时生效）`}>
            <StateIcon name="check-circle" /> 以后都允许「{approval.remember}」
          </button>
        )}
      </div>
    </div>
  );
}

function Dialogs({ dialog, onClose, onProject, onCompany, onDone }: {
  dialog: Dialog;
  onClose: () => void;
  onProject: (id: string) => void;
  onCompany: (id: string) => void;
  onDone: () => void;
}) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const [parent, setParent] = useState("");
  const [folder, setFolder] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (dialog.kind === "standards") api.standards(dialog.company.id).then(setText, (e) => setError(String(e)));
  }, [dialog]);

  const submit = async () => {
    setBusy(true); setError("");
    try {
      if (dialog.kind === "company") { onCompany((await api.createCompany(name, text)).id); }
      else if (dialog.kind === "standards") { await api.setStandards(dialog.company.id, text); onDone(); }
      else if (dialog.kind === "project") {
        const path = `${parent.replace(/\/$/, "")}/${folder.trim()}`;
        onProject((await api.createProject(dialog.company.id, name, text, path)).id);
      }
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const title = { company: "新公司", project: "新项目", standards: "公司工程规范" }[dialog.kind];
  const ready = dialog.kind === "standards" || (name.trim() !== "" && (dialog.kind !== "project" || (parent !== "" && folder.trim() !== "")));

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
              <button type="button" className="btn" onClick={async () => { const dir = await open({ directory: true }); if (typeof dir === "string") setParent(dir); }} title="选择" aria-label="选择"><StateIcon name="folder" /></button>
            </div>
          </Field>
          <Field label="项目文件夹名" hint="新建一个空文件夹；已有代码的项目暂时不支持导入。"><input value={folder} onChange={(e) => setFolder(e.target.value)} /></Field>
        </>}
        {error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{error}</div>}
        <div className="form-btns">
          <button className="btn" onClick={onClose} title="取消" aria-label="取消"><StateIcon name="x" /></button>
          <button className="btn primary" disabled={!ready || busy} onClick={submit} title="确定" aria-label="确定"><StateIcon name="check" /></button>
        </div>
      </div>
    </Modal>
  );
}
