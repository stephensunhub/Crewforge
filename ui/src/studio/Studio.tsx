// 左边用图标标签切换；“需求”标签里是会话：一个需求一个文件夹，Vibe 会话单独一组。中间是选中的那条会话；右边的面板看内容、变更、浏览器、终端、模拟器。
import { ifConfirmed } from "../confirm";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Field, Modal, RunInTerminal, StateIcon, formatApprovalInput } from "../common";
import { ModelsView } from "../ModelsView";
import { SettingsView } from "../SettingsView";
import { useNavHistory } from "../useNav";
import { UsageView } from "../UsageView";
import { api } from "./api";
import { DocsPage } from "./Docs";
import { FileTree, FileView } from "./Files";
import { OVERALL_PATH, OverallPage } from "./Overall";
import { ProjectId } from "./Progress";
import { QuestionCard } from "./Question";
import { SessionList, SessionPage, ago } from "./Sessions";
import { UnitTests } from "./UnitTests";
import { BugsPage, CasesPage, migration, caseState, tally, type Layer as CaseLayer, type Running as CasesRunning } from "./Cases";
import { CHECK, StandardsPage } from "./Standards";
import { BrowserPage, MINE } from "./Browser";
import { SimulatorPage } from "./Simulator";
import { TerminalPanel } from "./Terminal";
import { ChangesPage, TOOLS, ToolsPanel } from "./Tools";
import type { Tool } from "./Tools";
import { TidyPage } from "./Tidy";
import { CompanyManager } from "./Companies";
import { ExistingProject } from "./Existing";
import { IMPORT_RECORD, ImportPage, ImportRecord } from "./Import";
import { FlowGuide } from "./Flow";
import { ArchChat, NewRequirement, RequirementView, STEP_LABEL, SpecChat, VibeChat, finished, itemName, section, stepOf } from "./Work";
import type { AgentSession, Approval, BugItem, Cases, Chat, ChatDetail, ArchDetail, Company, Detail, Docs, Entry, FileContent, ImportDetail, ImportView, Listing, Live, Overview, ResumeTarget, Standards, Summary, UpgradeView, UnitDetail } from "./types";
import { whileBusy } from "../pending";

/** 普通对话的编号（v1）；需求完成后接着说的，编号就是需求号 */
const isChat = (id: string) => /^v\d+$/.test(id);
/** 整理需求占用“正在执行”的键（和后端 session::REVIEW 一致） */
const REVIEW = "review";
/** 架构会话在后端的键 */
const ARCH = "arch";
/** 导入在“正在执行”和待办里用的键 */
const IMPORT = "import";
/** 跑整套单元测试、AI 测业务用例共用的“正在执行”键 */
const ALL_CASES = "all-cases";
/** AI 集成测试的会话登记在这个键下（后端 session::AI_TEST），停止用它 */
const AI_TEST = "aitest";
/** 跑整套单元测试停止时用的编号（后端 session::UNIT_TEST） */
const UNIT_TEST = "unit-test";
/** 中间看什么："req"、"design"、"task:编号"、"case:编号" 是当前需求和它名下的内容；"doc:路径"（空路径是项目导图）；"file:路径"；"std:路径"（空路径是门禁状态）；"ovr:小节"（空是总体设计全文）；"cas:业务功能"（空是全部用例）。 */
const DOC = "doc:";
const FILE = "file:";
const STD = "std:";
/** 规范里的“开发流程”页 */
const FLOW = "flow:";
const OVR = "ovr:";
const CAS = "cas:";
/** 测试标签里的“单元测试”页 */
const UNIT_PAGE = "cas:#unit";
/** 单独跑一条、一个文件或模块时停止用的编号（后端 session::UNIT_PICK） */
const UNIT_PICK = "unit-pick";
const BUG = "bug:";
/** 中间显示“整理需求”页 */
const TIDY = "tidy:";

type Tab = "总体设计" | "需求" | "测试" | "文档" | "目录" | "规范" | "会话";
type Mode = "spec" | "vibe";
type Dialog =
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
  more: "M3.5 8h.01M8 8h.01M12.5 8h.01",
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
const TABS: { tab: Tab; icon: keyof typeof ICONS }[] = [{ tab: "总体设计", icon: "arch" }, { tab: "需求", icon: "spec" }, { tab: "测试", icon: "cases" }, { tab: "文档", icon: "doc" }, { tab: "目录", icon: "folder" }, { tab: "规范", icon: "rules" }, { tab: "会话", icon: "session" }];
const PAGES: { page: Exclude<Page, "">; icon: keyof typeof ICONS; label: string }[] = [
  { page: "models", icon: "model", label: "模型" },
  { page: "usage", icon: "usage", label: "用量" },
  { page: "settings", icon: "settings", label: "设置" },
];
const QUIET: Live = { text: "", thinking: "" };
const remember = (key: string, value: string) => { try { localStorage.setItem(key, value); } catch { /* 记不住就算了 */ } };
const remembered = (key: string, fallback: string) => { try { return localStorage.getItem(key) ?? fallback; } catch { return fallback; } };
/** 不再做的需求：撤掉的、拆成别的需求的。列表里置灰，默认不显示 */
const dropped = (status: string) => status === "已撤掉" || status === "已拆分";

export default function Studio() {
  const [overview, setOverview] = useState<Overview>({ companies: [], projects: [], approvals: [], running: [], attention: [], quota: null });
  /** 第一次读到公司和项目之前不显示“先创建一家公司”这类空状态，免得一打开就闪一下、像数据丢了 */
  const [loaded, setLoaded] = useState(false);
  const [projectId, setProjectId] = useState(() => remembered("studio.project", ""));
  /** 当前需求；空表示还没选（对话里显示“新需求”） */
  const [requirement, setRequirement] = useState("");
  const [shown, setShown] = useState("req");
  const [composing, setComposing] = useState(false);
  const [tab, setTab] = useState<Tab>(() => { const saved = remembered("crewforge.tab", "需求"); return TABS.find((t) => t.tab === saved)?.tab ?? "需求"; });
  const [mode, setMode] = useState<Mode>("spec");
  /** mode 是 vibe 时看哪条对话；空是还没说第一句的新对话，要挂在 chatFor 这个需求下（空是普通对话） */
  const [chatId, setChatId] = useState("");
  const [chatFor, setChatFor] = useState("");
  const [chats, setChats] = useState<Chat[]>([]);
  /** 归档了的需求 */
  const [archivedReqs, setArchivedReqs] = useState<string[]>([]);
  /** 左侧展开着的需求；Vibe 那组用 "" */
  const [unfolded, setUnfolded] = useState<Set<string>>(new Set([""]));
  const [workspace, setWorkspace] = useState("");
  const [requirements, setRequirements] = useState<Summary[]>([]);
  const [detail, setDetail] = useState<Detail | null>(null);
  const [chat, setChat] = useState<ChatDetail | null>(null);
  const [archDetail, setArchDetail] = useState<ArchDetail | null>(null);
  const [docs, setDocs] = useState<Docs | null>(null);
  const [listing, setListing] = useState<Listing | null>(null);
  const [standards, setStandards] = useState<Standards | null>(null);
  /** 单元测试页看哪里的代码：空是主目录，否则是需求或对话 */
  const [unitPlace, setUnitPlace] = useState("");
  const [units, setUnits] = useState<UnitDetail | null>(null);
  const [bugs, setBugs] = useState<BugItem[] | null>(null);
  /** 正在跑整套单元测试还是 AI 测业务用例（点的时候记下，用来显示在对应的页） */
  const [casesClicked, setCasesClicked] = useState<{ layer: CaseLayer; since: number } | null>(null);
  /** 导入进来的项目：当时的报告和核对记录 */
  const [importHistory, setImportHistory] = useState<ImportView | null>(null);
  const [upgrade, setUpgrade] = useState<UpgradeView | null>(null);
  const [agentSessions, setAgentSessions] = useState<AgentSession[]>([]);
  /** 会话标签里选中的会话；空是最上面那个 */
  const [sesPicked, setSesPicked] = useState("");
  /** 会话页选中的会话说过的话；换了会话、新的还没读到时 id 对不上，不显示旧的 */
  const [sesLog, setSesLog] = useState<{ id: string; entries: Entry[] }>({ id: "", entries: [] });
  const [content, setContent] = useState<FileContent | null>(null);
  /** 从搜索结果打开文件时要定位的行；0 是不定位 */
  const [line, setLine] = useState(0);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [resumable, setResumable] = useState<ResumeTarget[]>([]);
  /** 右边的面板：开没开、打开着哪些工具标签、正在看哪个（空是列出能打开的） */
  const [panelOpen, setPanelOpen] = useState(() => remembered("studio.panel", "1") !== "0");
  const [toolTabs, setToolTabs] = useState<Tool[]>([]);
  const [tool, setTool] = useState<Tool | "content" | "">("content");
  const [toolsWidth, setToolsWidth] = useState(() => Number(remembered("studio.toolsWidth", "0")) || 0);
  /** 拖分隔线改右边面板的宽度：最窄 300，最宽到窗口的 70% */
  const dragger = (key: string, set: (width: number) => void) => (e: React.PointerEvent<HTMLDivElement>) => {
    e.preventDefault();
    const bar = e.currentTarget, right = bar.nextElementSibling?.getBoundingClientRect().right ?? window.innerWidth;
    bar.setPointerCapture(e.pointerId);
    document.body.classList.add("resizing");
    let width = 0;
    const move = (ev: PointerEvent) => {
      width = Math.round(Math.min(Math.max(right - ev.clientX, 300), window.innerWidth * 0.7));
      set(width);
    };
    const up = () => {
      bar.removeEventListener("pointermove", move);
      bar.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing");
      if (width) remember(key, String(width));
    };
    bar.addEventListener("pointermove", move);
    bar.addEventListener("pointerup", up);
  };
  /** 代码块里点“在终端运行”的命令；key 每次加一，同一条命令再点也会再跑 */
  const [termRun, setTermRun] = useState<{ key: number; command: string }>({ key: 0, command: "" });
  /** 按“项目/需求或对话”存正在生成的文字 */
  const [lives, setLives] = useState<Record<string, Live>>({});
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [importing, setImporting] = useState<ImportDetail | null>(null);
  const [existing, setExisting] = useState<Company | null>(null);
  const [error, setError] = useState("");
  const [page, setPage] = useState<Page>("");
  const [inbox, setInbox] = useState(false);
  /** 没打开项目时的当前公司；打开项目后以项目所属公司为准 */
  const [companyId, setCompanyId] = useState(() => remembered("studio.company", ""));
  const [companyMenu, setCompanyMenu] = useState(false);
  const [leftOpen, setLeftOpen] = useState(() => remembered("crewforge.side", "1") !== "0");
  const [rightOpen, setRightOpen] = useState(() => remembered("crewforge.panel", "1") !== "0");

  const leftShown = leftOpen;
  const terminalUsed = useRef(false);
  /** 手上这份文档清单属于哪个项目 */
  const docsOf = useRef("");
  const [cases, setCases] = useState<Cases | null>(null);
  /** 业务用例页看哪个环境，本机是空 */
  const [testEnv, setTestEnv] = useState("");
  const wanted = { projectId, requirement, shown, tab, mode, chatId, chatFor, sesPicked, workspace, unitPlace, testEnv };
  const selection = useRef(wanted);
  selection.current = wanted;

  const fail = useCallback((e: unknown) => setError(String(e)), []);

  const reload = useCallback(async () => {
    const at = selection.current;
    const stale = () => JSON.stringify(selection.current) !== JSON.stringify(at);
    try {
      const next = await api.overview();
      setOverview(next);
      setLoaded(true);
      if (!next.projects.some((p) => p.id === at.projectId)) {
        setRequirements([]); setDetail(null); setDocs(null); setStandards(null); docsOf.current = "";
        return;
      }
      // 导入中的项目还没有需求、文档这些，只读导入的进度
      if (next.projects.find((p) => p.id === at.projectId)?.importing) {
        const found = await api.importView(at.projectId);
        if (!stale()) { setImporting(found); setEntries(found.entries); }
        return;
      }
      const list = await api.requirements(at.projectId);
      // 整套文档读起来比其他内容重：执行中又没在看文档时沿用上次的
      const busy = next.running.some(([p]) => p === at.projectId);
      const tree = docsOf.current !== at.projectId || !busy || at.shown.startsWith(DOC) ? await api.docs(at.projectId) : null;
      const [talks, shelved] = await Promise.all([api.chats(at.projectId), api.archivedRequirements(at.projectId)]);
      let talk = at.tab !== "总体设计" && at.mode === "vibe" ? await api.chat(at.projectId, at.chatId, at.chatFor) : null;
      const agents = at.tab === "会话" ? await api.sessions(at.projectId) : null;
      const reading = agents?.find((s) => s.id === at.sesPicked) ?? agents?.[0];
      const sesId = reading?.id ?? "";
      // 对话挂在需求下、会话属于某个需求时，右边跟着看那个需求
      const wantedRequirement = reading && (reading.requirement || talks.find((c) => c.id === reading.target)?.requirement) || talk?.view.requirement || at.requirement;
      const now = list.some((r) => r.id === wantedRequirement) ? wantedRequirement : list[list.length - 1]?.id ?? "";
      const found = now ? await api.requirement(at.projectId, now) : null;
      // 需求完成后，它的流程会话能接着说
      if (at.tab !== "总体设计" && at.mode === "spec" && found?.view.summary.status === "完成") talk = await api.chat(at.projectId, now, now);
      const architect = at.tab === "总体设计" ? await api.arch(at.projectId) : null;
      // 工作区可能已经不在了（换了项目、需求还没建工作区），退回主目录
      const files = at.tab === "目录" ? await api.files(at.projectId, at.workspace).catch(() => null) : null;
      const file = at.shown.startsWith(FILE) ? await api.file(at.projectId, at.workspace, at.shown.slice(FILE.length)).catch((e) => ({ text: "", note: String(e) })) : null;
      const rules = at.tab === "规范" || at.shown.startsWith(STD) ? await api.projectStandards(at.projectId) : null;
      const history = rules ? await api.importHistory(at.projectId) : null;
      const upgrading = rules ? await api.upgrade(at.projectId) : null;
      const caseView = at.tab === "测试" || at.shown.startsWith(CAS) ? await api.cases(at.projectId, at.testEnv) : null;
      const unitDetail = at.shown === UNIT_PAGE ? await api.unitView(at.projectId, at.unitPlace).catch((e) => { if (!at.unitPlace) throw e; setUnitPlace(""); return null; }) : null;
      const bugList = at.tab === "测试" || at.shown.startsWith(BUG) ? await api.bugs(at.projectId) : null;
      const sesEntries = sesId ? await api.sessionTranscript(at.projectId, sesId) : [];
      const thread = at.tab === "总体设计" ? ARCH : at.mode === "vibe" ? at.chatId : now;
      const log = thread ? await api.transcript(at.projectId, thread) : [];
      const sessions = thread ? await api.resumable(at.projectId, thread) : [];
      if (stale()) return;
      setEntries(log); setResumable(sessions);
      if (rules) { setStandards(rules); setImportHistory(history); }
      if (upgrading) setUpgrade(upgrading);
      if (agents) { setAgentSessions(agents); setSesLog({ id: sesId, entries: sesEntries }); }
      if (caseView) setCases(caseView);
      if (unitDetail) setUnits(unitDetail);
      if (bugList) setBugs(bugList);
      setRequirements(list); setChats(talks); setArchivedReqs(shelved);
      if (tree) { docsOf.current = at.projectId; setDocs(tree); }
      setRequirement(now); setDetail(found); setChat(talk); setArchDetail(architect); setContent(file);
      if (at.tab === "目录") { if (files) setListing(files); else if (at.workspace) setWorkspace(""); }
    } catch (e) {
      fail(e);
    }
  }, []);

  useEffect(() => { void reload(); }, [projectId, requirement, shown, tab, mode, chatId, chatFor, sesPicked, workspace, unitPlace, testEnv, reload]);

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
  // 不能只看条数：明细多了以后，后端每加一条就去掉一条旧的
  const newest = (all: Entry[]) => { const last = all[all.length - 1]; return last ? `${all.length}/${last.at}/${last.kind}` : ""; };
  useEffect(() => { setLives({}); }, [newest(entries), newest(sesLog.entries)]);

  const [browserTurn, setBrowserTurn] = useState(0);
  const [phoneFocus, setPhoneFocus] = useState({ who: MINE, turn: 0 });
  const openTool = (next: Tool) => { setPage(""); setPanelOpen(true); setToolTabs((old) => old.includes(next) ? old : [...old, next]); setTool(next); };
  const closeTool = (gone: Tool) => { const left = toolTabs.filter((t) => t !== gone); setToolTabs(left); if (tool === gone) setTool(left[left.length - 1] ?? "content"); };
  /** 在左边点了要看的东西：右边转到“内容” */
  const reveal = () => { setPanelOpen(true); setTool("content"); };
  useEffect(() => { remember("studio.panel", panelOpen ? "1" : "0"); }, [panelOpen]);
  // 快捷键：正看着就回到内容，否则打开
  const byKey = useRef<(tool: Tool) => void>(() => undefined);
  byKey.current = (next) => { if (!project || project.importing) return; if (panelOpen && !page && tool === next) setTool("content"); else openTool(next); };
  useEffect(() => {
    const press = (e: KeyboardEvent) => { const hit = TOOLS.find((t) => t.match(e)); if (hit) { e.preventDefault(); byKey.current(hit.tool); } };
    window.addEventListener("keydown", press);
    return () => window.removeEventListener("keydown", press);
  }, []);

  useEffect(() => { remember("crewforge.side", leftOpen ? "1" : "0"); }, [leftOpen]);
  useEffect(() => { remember("crewforge.panel", rightOpen ? "1" : "0"); }, [rightOpen]);
  useEffect(() => { remember("crewforge.tab", tab); }, [tab]);
  // 记下每家公司最后打开的项目
  const owner = overview.projects.find((p) => p.id === projectId)?.company_id;
  useEffect(() => {
    if (!owner) return;
    setCompanyId(owner); remember("studio.company", owner); remember(`studio.project.${owner}`, projectId);
  }, [owner, projectId]);

  const forget = () => {
    setEntries([]); setLives({}); setResumable([]);
    setImporting(null); setRequirements([]); setDetail(null); setChat(null); setChats([]); setArchivedReqs([]); setMode("spec"); setChatId(""); setChatFor(""); setSesPicked(""); setUnfolded(new Set([""])); setDocs(null); docsOf.current = "";
    setListing(null); setStandards(null); setImportHistory(null); setCases(null); setTestEnv(""); setUnits(null); setUnitPlace(""); setBugs(null); setUpgrade(null); setAgentSessions([]); setSesLog({ id: "", entries: [] }); setContent(null); setArchDetail(null); setWorkspace(""); setComposing(false);
  };

  // 全局前进 / 后退（顶栏按钮、鼠标侧键、Cmd+[ / Cmd+]）
  const nav = useNavHistory(
    { page, projectId, requirement, shown, mode, chatId, chatFor, sesPicked },
    (l) => l.page || `${l.projectId}/${l.requirement}/${l.shown}/${l.mode === "vibe" ? l.chatId || `+${l.chatFor}` : ""}/${l.sesPicked}`,
    (l) => {
      setPage(l.page); setInbox(false); setError(""); reveal();
      if (l.projectId !== selection.current.projectId) forget();
      setProjectId(l.projectId); setRequirement(l.requirement); setShown(l.shown); setMode(l.mode); setChatId(l.chatId); setChatFor(l.chatFor); setSesPicked(l.sesPicked); setComposing(false);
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
  const show = (next: string) => { setPage(""); setError(""); reveal(); if (next !== shown) { setContent(null); setShown(next); } };
  const unfold = (id: string) => setUnfolded((old) => new Set(old).add(id));
  // 刚打开项目时选中的需求也要展开，看得到现在在哪条会话
  useEffect(() => { if (requirement) unfold(requirement); }, [requirement]);
  /** 打开需求的流程会话 */
  const openRequirement = (id: string) => {
    setComposing(false); setMode("spec"); unfold(id); show("req");
    if (id !== requirement) { setDetail(null); setRequirement(id); }
  };
  const openPart = (part: string) => { setComposing(false); show(part); };
  /** 打开一条对话；id 为空是开新的，挂在 under 这个需求下。右边正在看别的（bug、浏览器……）时不动它 */
  const openChat = (id: string, under = "") => {
    setPage(""); setError(""); setComposing(false); setRightOpen(true); unfold(under);
    if (tab === "总体设计" || tab === "会话") setTab("需求");
    if (mode !== "vibe" || id !== chatId || under !== chatFor) { setChat(null); setEntries([]); }
    setMode("vibe"); setChatId(id); setChatFor(under);
    if (under && under !== requirement) { setDetail(null); setRequirement(under); }
  };
  /** 从左侧列表点开：右边也切过去（需求的内容，或空白） */
  const pickChat = (id: string, under: string) => { openChat(id, under); setContent(null); setShown("req"); };
  /** 说一句：正开着一条对话就接在里面，没有就新开一条 */
  const sayInChat = async (message: string) => {
    const [id, under] = mode === "vibe" && !archChat ? [chatId, chatFor] : ["", ""];
    openChat(await api.chatSend(projectId, id, under, "developer", message), under);
  };
  const openItem = (project: string, item: string) => {
    setInbox(false);
    if (project !== projectId) openProject(project);
    if (item === IMPORT) setPage("");
    // 挂在哪个需求下读到对话时才知道，右边随后跟过去
    else if (isChat(item)) { setTab("需求"); pickChat(item, project === projectId ? chats.find((c) => c.id === item)?.requirement ?? "" : ""); }
    else { setTab("需求"); openRequirement(item); setRightOpen(true); }
  };
  /** 新需求里预填的内容（从业务用例页点“迁移”来的）；key 变了输入框才会换成新内容 */
  const [prefill, setPrefill] = useState<{ key: number; name: string; goal: string }>({ key: 0, name: "", goal: "" });
  const draftRequirement = (name: string, goal: string) => { setPrefill((old) => ({ key: old.key + 1, name, goal })); setTab("需求"); setPage(""); setMode("spec"); setComposing(true); setRightOpen(true); };
  const newRequirement = () => { if (prefill.goal) setPrefill((old) => ({ key: old.key + 1, name: "", goal: "" })); setPage(""); setMode("spec"); setComposing(true); setRightOpen(true); };
  const pickTab = (next: Tab) => {
    setPage("");
    if (next === "需求" && (shown.startsWith(OVR) || shown.startsWith(CAS))) setShown("req");
    if (next === "会话") { setShown("req"); setRightOpen(true); }
    if (next === "测试" && !shown.startsWith(CAS)) setShown(CAS);
    if (next === tab) setLeftOpen(!leftShown);
    else { setTab(next); setLeftOpen(true); reveal(); }
  };

  /** 返回有没有做成；没做成的原因显示在顶上 */
  const act = async (run: () => Promise<unknown>): Promise<boolean> => {
    setError("");
    return whileBusy(async () => { try { await run(); await reload(); return true; } catch (e) { fail(e); return false; } });
  };

  // 角色和系统检查都能停；两步之间（提交、合并）停不了，说一声，不让按钮看起来没反应
  const stop = (thread: string) => act(async () => { if (project && !await api.stop(project.id, thread)) throw "正在切换步骤（或刚结束），稍等再点停止"; });
  const project = overview.projects.find((p) => p.id === projectId);
  const company = overview.companies.find((c) => c.id === (project?.company_id ?? companyId)) ?? overview.companies[0];
  const ownProjects = overview.projects.filter((p) => p.company_id === company?.id);
  const nameOf = (id: string) => overview.projects.find((p) => p.id === id)?.name ?? id;
  const waiting = overview.approvals.length + overview.attention.length;
  const running = (item: string) => overview.running.some(([p, q]) => p === projectId && q === item);
  // 整套单元测试或 AI 测试的“正在执行”：后端只知道在跑，跑的是单元还是集成由点的时候记下（不知道时按单元算）
  const casesRunning: CasesRunning = running(ALL_CASES) ? { layer: casesClicked?.layer ?? "unit", since: casesClicked?.since ?? Date.now() } : null;
  // 集成测试开始用手机了，自动打开模拟器给你看。一次测试只打开一次，你收起来就不再弹；正在看设置等整页的不打断
  const aiTesting = casesRunning?.layer === "ai", onPage = useRef(page);
  onPage.current = page;
  useEffect(() => {
    if (!aiTesting || !projectId) return;
    let gone = false;
    void (async () => {
      while (!gone) {
        // 看不了就是没在用手机
        const using = await api.phone(projectId, AI_TEST).then((v) => v.state.kind === "working", () => false);
        if (gone) return;
        if (using) { if (!onPage.current) { setPhoneFocus((old) => ({ who: AI_TEST, turn: old.turn + 1 })); openTool("simulator"); } return; }
        await new Promise((done) => setTimeout(done, 2000));
      }
    })();
    return () => { gone = true; };
  }, [aiTesting, projectId]);
  const runCasesLayer = (layer: CaseLayer, start: () => Promise<void>) => {
    setCasesClicked({ layer, since: Date.now() });
    void act(start);
  };
  /** 修复 bug：交给开发（对话模式），切过去看它修 */
  // 交不了（没接测试命令、对话需升级、bug 不是未修复）时停在 bug 页，顶上显示原因
  const fixBug = (bug: string) => { void act(async () => { openChat(await api.bugFix(projectId, bug)); }); };
  const ATTENTION_ICON = { next: "play", approval: "play", review: "search", check: "search", decide: "alert", split: "branch", prereq: "layers", arch: "arch", chat: "alert", import: "play", stopped: "stop" } as const;
  const attentionLabel = { next: "等你点继续", approval: "等你点继续", review: "等你看改动", check: "核对有问题", decide: "有事要你定", split: "等你确认拆分", prereq: "等你确认前置需求", arch: "要先改架构", chat: "等你处理", import: "导入等你确认", stopped: "停下了" } as const;
  const groups = [...new Set(docs?.files.map((f) => f.group) ?? [])];
  const docPicked = shown.startsWith(DOC) ? shown.slice(DOC.length) : null;
  const filePicked = shown.startsWith(FILE) ? shown.slice(FILE.length) : "";
  const stdPicked = shown.startsWith(STD) ? shown.slice(STD.length) : null;
  const casPicked = shown.startsWith(CAS) ? shown.slice(CAS.length) : null;
  const bugPicked = shown.startsWith(BUG) ? shown.slice(BUG.length) : null;
  const tidyPicked = shown === TIDY;
  const flowPicked = shown === FLOW;
  const [showDropped, setShowDropped] = useState(() => remembered("crewforge.showDropped", "0") === "1");
  const [showArchived, setShowArchived] = useState(false);
  const archivedCount = chats.filter((c) => c.archived && c.id !== c.requirement).length + archivedReqs.length;
  const droppedCount = requirements.filter((r) => dropped(r.status)).length;
  const onRequirement = docPicked === null && !filePicked && stdPicked === null && casPicked === null && bugPicked === null && !tidyPicked && !flowPicked && !shown.startsWith(OVR);
  const part = onRequirement ? shown : "req";
  const ovrPicked = shown.startsWith(OVR) ? shown.slice(OVR.length) : null;
  const ovrReal = docs?.files.find((f) => f.path === OVERALL_PATH);
  /** 项目里还没有总体设计时，显示架构师写的、等你批准的草稿 */
  const ovrDraft = !ovrReal ? archDetail?.view.draft ?? undefined : undefined;
  const ovrFile = ovrReal ?? ovrDraft;
  /** 从会话标签跳到它关联的地方：需求、Vibe 对话或总体设计（架构会话） */
  const session = agentSessions.find((s) => s.id === sesPicked) ?? agentSessions[0];
  /** 选中的会话属于哪个需求；不属于任何需求是空，右边就空白 */
  const sesRequirement = session ? session.requirement || (chats.find((c) => c.id === session.target)?.requirement ?? "") : "";
  const jumpToSession = (s: AgentSession) => {
    if (s.kind === "架构") { setTab("总体设计"); setRightOpen(true); setPage(""); return; }
    setTab("需求");
    if (s.kind === "对话") pickChat(s.target, chats.find((c) => c.id === s.target)?.requirement ?? ""); else openRequirement(s.requirement);
  };
  /** 带着话跳到架构会话：输入框里预填好，由你确认后发送 */
  const [archPrefill, setArchPrefill] = useState({ key: 0, text: "" });
  const goArch = (text: string) => { setArchPrefill((old) => ({ key: old.key + 1, text })); setTab("总体设计"); setPage(""); setRightOpen(true); };
  const acceptArch = () => act(() => api.archAccept(project!.id));
  /** 对话跟着左边的标签：总体设计里是唯一的架构会话，其他标签是左侧选中的那条会话 */
  const archChat = tab === "总体设计";
  const scaffold = requirements.find((r) => r.level === "架构");
  const createScaffold = () => act(async () => { const made = await api.createScaffold(project!.id); setTab("需求"); openRequirement(made.id); });
  const plain = overview.approvals.filter((a) => a.tool !== "AskUserQuestion");
  const asks = overview.approvals.filter((a) => a.tool === "AskUserQuestion");
  const approvals = plain.length > 0 && (
    <div className="approvals">
      {plain.map((a) => (
        <ApprovalCard key={a.id} approval={a} project={nameOf(a.project_id)} onDecide={(allow) => act(() => api.respondApproval(a.id, allow))} />
      ))}
    </div>
  );
  /** 一次允许所有审批：先列出要放行的操作给你确认。提问要选答案，不在里面；已经失效的跳过 */
  const approveAll = () => {
    const list = plain.map((a) => `· ${a.role}（${nameOf(a.project_id)}）${a.tool}：${formatApprovalInput(a.tool, a.input).split("\n")[0].slice(0, 80)}`);
    void ifConfirmed(`全部通过这 ${plain.length} 个审批？\n\n${list.join("\n")}`, () => act(() => Promise.allSettled(plain.map((a) => api.respondApproval(a.id, true)))), "全部通过");
  };
  /** 模型的提问：选项按钮卡片，放在对话输入框上方（样式里用 order 排在输入框前） */
  const questions = asks.length > 0 && (
    <div className="questions">
      {asks.map((a) => (
        <QuestionCard key={a.id} approval={a} project={nameOf(a.project_id)} onAnswer={(answers) => act(() => api.respondApproval(a.id, true, answers))} onSkip={() => act(() => api.respondApproval(a.id, false))} />
      ))}
    </div>
  );
  const chatShown = rightOpen && project && !project.importing && !page;
  /** 在项目里：右边的面板带标签；别的整页（模型、设置、导入……）只有内容 */
  const inProject = loaded && !!project && !project.importing && !page;
  // 对话收起时面板一定要在，不然什么都不剩
  const panelShown = !inProject || panelOpen || !chatShown;
  const showing = inProject ? tool : "content";
  if (toolTabs.includes("terminal")) terminalUsed.current = true;
  // 看目录时跟着所选工作区；否则跟着当前需求（它还没完成时有自己的工作区）
  const chatWorkspace = chatShown && !archChat && mode === "vibe" ? chatId : "";
  const terminalWorkspace = tab === "目录" ? workspace : chatWorkspace ? chatWorkspace : mode === "vibe" && !chatFor ? "" : requirements.some((r) => r.id === requirement && !finished(r.status) && r.status !== "设计") ? requirement : "";
  // 变更和浏览器里的产品服务跟着正在看的那个：开着对话就是对话的工作区，否则和终端一样
  const browserWorkspace = tab === "目录" && workspace ? workspace : chatWorkspace || terminalWorkspace;
  /** 在我自己的浏览器标签页里打开网页，并转过去看 */
  const openInBrowser = (url: string) => { openTool("browser"); void act(async () => { await api.browserGo(projectId, MINE, { kind: "new_tab", url }); setBrowserTurn((n) => n + 1); }); };
  const toolLabel = browserWorkspace ? (browserWorkspace.startsWith("v") ? `对话 ${browserWorkspace}` : `需求 ${browserWorkspace}`) : "项目主目录";
  const draftService = () => {
    void act(async () => openChat(await api.chatSend(projectId, "", "", "developer", "在仓库根目录写 dev-service.json，让 Crewforge 能给每个工作区各自启动一份产品来调试网页。只写这一份，不改别的，除非端口写死了改不了。\n\n格式：{\"command\": \"…\", \"url\": \"http://127.0.0.1:{port}/\", \"ready_seconds\": 60}\n- command 是启动开发服务的命令，在仓库根目录运行，一直在前台，不能放到后台。\n- 端口由 Crewforge 分配：写成 {port}，环境变量 PORT 也是它。不能写死端口，被占用时要直接报错，不要自己换一个。\n- url 只能是本机地址，端口写 {port}。\n- 需要后端的，连本机已经在运行的那一份，或用项目自己的脚本一起启动。\n- 不用自己启动来试：我确认命令之后 Crewforge 会启动。\n\n写完告诉我启动命令是什么、要不要先装依赖或先启动别的服务。")));
  };
  const draftMobile = () => {
    void act(async () => openChat(await api.chatSend(projectId, "", "", "developer", "在仓库根目录写 dev-mobile.json，让 Crewforge 能给每个工作区各自编译手机应用，装进自己的 iOS 模拟器来调试。只写这一份，不改别的。\n\n格式：{\"dir\": \"手机应用的目录\", \"build\": \"…\", \"app\": \"编译出来的 .app\"}\n- dir 是手机应用在仓库里的目录，在根目录就写空的。\n- build 是编译出模拟器能用的包的命令，在 dir 里运行，要包括装依赖；用项目自己指定的工具版本（比如 .fvmrc）。只编译，不打开模拟器、不运行。\n- app 是编译好的 .app 的位置，相对 dir，比如 build/ios/iphonesimulator/Runner.app。\n- 不用自己编译来试：我确认命令之后 Crewforge 会编译。\n- 项目里没有 iOS 应用就不要写，直接告诉我。\n\n写完告诉我编译命令是什么、连哪个后端。")));
  };
  const workspaceLabel = workspace ? (workspace.startsWith("v") ? "对话分支" : `需求 ${workspace} 的分支`) : "项目主目录";

  const vibeChat = (talk: ChatDetail, goal = "") => {
    const { id, requirement: under } = talk.view;
    return (
      <VibeChat
        key={`${projectId}/${id || `+${under}`}`}
        detail={talk}
        goal={goal}
        entries={entries}
        live={lives[`${projectId}/${id}`] ?? QUIET}
        onStop={() => stop(id)}
        onSend={(role, message) => act(async () => { const said = await api.chatSend(projectId, id, under, role, message); if (!id) openChat(said, under); })}
        onPick={(role, engine, model) => act(() => api.chatPick(projectId, role, engine, model))}
        onAccept={() => act(() => api.chatAccept(projectId, id))}
        onClose={() => act(() => api.chatClose(projectId, id))}
        onClearCaches={(dirs) => act(() => api.clearCaches(projectId, id, dirs))}
        onConvert={(name) => act(async () => { const made = await api.chatConvert(projectId, id, name); openRequirement(made.id); })}
      />
    );
  };

  return (
    <ProjectId.Provider value={projectId ?? ""}>
    <RunInTerminal.Provider value={project ? (command: string) => { setPage(""); openTool("terminal"); setTermRun((old) => ({ key: old.key + 1, command })); } : null}>
    <div className="app">
      <header className="topbar">
        <button className={`icon-btn ${leftShown ? "on" : ""}`} onClick={() => setLeftOpen(!leftShown)} title={leftShown ? "收起左栏" : "展开左栏"} aria-label="左栏"><Icon name="left" /></button>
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
          <button className={`icon-btn ${rightOpen ? "on" : ""}`} onClick={() => setRightOpen((v) => !v)} title={rightOpen ? "收起对话窗口" : "打开对话窗口"} aria-label="对话窗口"><Icon name="right" /></button>
          <button className={`icon-btn ${inProject && panelShown ? "on" : ""}`} disabled={!inProject || !chatShown} onClick={() => setPanelOpen(!panelShown)} title={panelShown ? "收起右侧面板" : "右侧面板：内容、变更、浏览器、终端、模拟器"} aria-label="右侧面板"><Icon name="more" /></button>
        </div>
        {inbox && (
          <div className="inbox">
            <div className="inbox-head">
              <b>待你处理</b>
              {plain.length > 0 && <button className="btn primary" onClick={approveAll} title={`全部通过：允许这 ${plain.length} 个审批（提问不算，要你自己选）`} aria-label="全部通过"><StateIcon name="check" /> 全部通过</button>}
            </div>
            {waiting === 0 && <div className="hint" style={{ padding: "10px 0" }}>现在没有需要你处理的事项。</div>}
            {overview.approvals.map((a) => (
              <div className="inbox-item" key={a.id}>
                <div><span className="badge"><StateIcon name="shield" label="审批" /></span> {a.role}请求执行 {a.tool}<span className="hint"> · {nameOf(a.project_id)}</span></div>
                <div className="btns"><button className="btn primary" onClick={() => openItem(a.project_id, a.requirement)} title="去处理" aria-label="去处理"><StateIcon name="next" /></button></div>
              </div>
            ))}
            {overview.attention.map((x) => (
              <div className="inbox-item" key={`${x.project_id}/${x.requirement}`}>
                <div><span className="badge"><StateIcon name={ATTENTION_ICON[x.kind]} label={attentionLabel[x.kind]} /></span> {x.kind === "chat" || x.requirement === IMPORT ? "" : x.requirement} {x.name}<span className="hint"> · {nameOf(x.project_id)}</span></div>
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
            <button key={t.tab} className={!page && leftShown && tab === t.tab ? "on" : ""} onClick={() => pickTab(t.tab)} aria-pressed={tab === t.tab}>
              <Icon name={t.icon} /><span>{t.tab}</span>
            </button>
          ))}
          <i className="spacer" />
          <button className={companyMenu ? "on" : ""} onClick={() => setCompanyMenu((v) => !v)} title={company ? `公司和项目（当前公司：${company.name}）：切换、新建、编辑、删除` : "公司和项目"} aria-haspopup="dialog" aria-expanded={companyMenu}><Icon name="company" /><span>公司</span></button>

          {PAGES.map((x) => (
            <button key={x.page} className={page === x.page ? "on" : ""} onClick={() => setPage(x.page)}><Icon name={x.icon} /><span>{x.label}</span></button>
          ))}
        </nav>
        {leftShown && (
          <aside className="nav">
            <div className="nav-project">
              <div className="nav-project-row">
                <select value={project ? projectId : ""} onChange={(e) => openProject(e.target.value)} aria-label="当前项目">
                  {!project && <option value="">{!loaded ? "加载中…" : ownProjects.length > 0 ? "选一个项目" : "还没有项目"}</option>}
                  {ownProjects.map((p) => <option key={p.id} value={p.id}>{p.name}</option>)}
                </select>
              </div>
              {company && (
                <div className="nav-company">
                  <span className="scope-name" title={company.name}>{company.name}</span>
                </div>
              )}
            </div>
            <div className="nav-head">
              <span>{tab}</span>
              {tab === "需求" && project && !project.importing && <button className="icon-btn" title="新需求" aria-label="新需求" onClick={newRequirement}><Icon name="plus" /></button>}
            </div>
            {tab === "目录" && project && !project.importing && (
              <div className="nav-tools">
                <select value={workspace} onChange={(e) => { setWorkspace(e.target.value); setListing(null); if (filePicked) show("req"); }} aria-label="工作区">
                  <option value="">项目主目录</option>
                  {requirements.filter((r) => !finished(r.status)).map((r) => <option key={r.id} value={r.id}>需求 {r.id} 的分支</option>)}
                  {workspace && !requirements.some((r) => r.id === workspace && !finished(r.status)) && <option value={workspace}>{workspaceLabel}</option>}
                </select>
              </div>
            )}
            <div className="nav-list">
              {!project ? null : project.importing ? <div className="hint nav-empty">正在导入，完成后这里才有内容</div> : tab === "总体设计" ? (() => {
                const file = ovrFile;
                const item = (key: string, label: string) => (
                  <button key={key} className={`nav-item ${!page && ovrPicked === key ? "on" : ""}`} onClick={() => show(OVR + key)}><span className="scope-name">{label}</span></button>
                );
                return !docs ? <div className="hint nav-empty"><StateIcon name="spinner" label="加载中" spin /></div>
                  : !file ? <div className="hint nav-empty">还没有总体设计</div>
                  : <>{ovrDraft && <div className="hint nav-empty"><StateIcon name="pencil" label="草稿，等你批准" /></div>}{item("", "全文")}{file.map.children.map((c) => item(c.label, c.label))}</>;
              })() : tab === "需求" ? <>
                {requirements.length === 0 && <div className="hint nav-empty">还没有需求</div>}
                {requirements.length > 0 && (
                  <button className={`nav-item ${!page && tidyPicked ? "on" : ""}`} onClick={() => show(TIDY)} title="整理需求：让架构师判断哪些需求该撤掉，你确认后一次撤掉">
                    <span className="scope-name"><StateIcon name="search" /> 整理需求</span>
                    {running(REVIEW) && <span className="nav-state attention"><StateIcon name="spinner" label="判断中" spin /></span>}
                  </button>
                )}
                {droppedCount > 0 && (
                  <label className="hint nav-toggle" title="撤掉的、拆成别的需求的需求">
                    <input type="checkbox" checked={showDropped} onChange={(e) => { setShowDropped(e.target.checked); remember("crewforge.showDropped", e.target.checked ? "1" : "0"); }} />
                    显示不再做的需求（{droppedCount}）
                  </label>
                )}
                {archivedCount > 0 && (
                  <label className="hint nav-toggle" title="归档只是收起来，什么都没删；接着聊就自动放回来">
                    <input type="checkbox" checked={showArchived} onChange={(e) => setShowArchived(e.target.checked)} />
                    显示已归档（{archivedCount}）
                  </label>
                )}
                {(() => {
                  const chatState = (c: Chat) => running(c.id) ? <span className="nav-state attention"><StateIcon name="spinner" label="执行中" spin /></span>
                    : !c.closed && (c.error || c.status !== "进行中") ? <span className="nav-state attention"><StateIcon name="alert" label={c.error ? "停下了" : c.status} /></span>
                    : <span className="nav-state">{ago(c.last_at)}</span>;
                  const shelve = (id: string, archived: boolean) => <button className="icon-btn" disabled={running(id)} title={archived ? "放回列表" : "归档：收起来，不删东西"} aria-label={archived ? "放回列表" : "归档"} onClick={() => { void act(() => api.chatArchive(projectId, id, !archived)); }}><StateIcon name={archived ? "unarchive" : "archive"} /></button>;
                  const drop = (c: Chat) => ifConfirmed(`删除会话“${c.title}”？\n\n对话记录、它的工作区和分支都会删掉，没合并的改动也一起删，找不回来。已经合进主分支的不受影响。\n\n只是不想看到的话，可以用归档。`, () => act(async () => {
                    await api.chatDelete(projectId, c.id);
                    // 正看着它：回到它所在需求的流程会话，或一条新的 Vibe
                    if (mode === "vibe" && chatId === c.id) { if (c.requirement) openRequirement(c.requirement); else pickChat("", ""); }
                  }), "删除");
                  const chatRow = (c: Chat) => (
                    <div key={c.id} className={`ses-line ${c.archived ? "dropped" : ""}`}>
                      <button className={`nav-item ${!page && !archChat && !composing && mode === "vibe" && chatId === c.id ? "on" : ""}`} onClick={() => pickChat(c.id, c.requirement)} title={`${c.id} · ${c.title}${c.error ? `\n停下了：${c.error}` : ""}`}>
                        <span className="scope-name">{c.title}</span>
                        {chatState(c)}
                      </button>
                      <span className="ses-acts">{shelve(c.id, c.archived)}<button className="icon-btn" disabled={running(c.id)} title="删除" aria-label="删除" onClick={() => void drop(c)}><StateIcon name="trash" /></button></span>
                    </div>
                  );
                  const fresh = (under: string) => !page && !archChat && !composing && mode === "vibe" && !chatId && chatFor === under
                    && <button className="nav-item on" onClick={() => pickChat("", under)}><span className="scope-name">新会话</span></button>;
                  const folder = (id: string, name: ReactNode, tip: string, state: ReactNode, extra: { cls?: string; acts?: ReactNode; plus?: string; open: () => void }, children: ReactNode) => {
                    const open = unfolded.has(id);
                    return (
                      <div key={id || "vibe"} className={`ses-folder ${extra.cls ?? ""}`}>
                        <div className="ses-folder-head">
                          <button className="nav-item" aria-expanded={open} title={tip} onClick={() => { if (open) setUnfolded((old) => { const next = new Set(old); next.delete(id); return next; }); else { unfold(id); extra.open(); } }}>
                            <StateIcon name={open ? "folder-open" : "folder"} /><span className="scope-name">{name}</span>{state}
                          </button>
                          {extra.acts}
                          {extra.plus && <button className="icon-btn" title={extra.plus} aria-label={extra.plus} onClick={() => pickChat("", id)}><Icon name="plus" /></button>}
                        </div>
                        {open && <div className="ses-list">{children}</div>}
                      </div>
                    );
                  };
                  const listed = chats.filter((c) => showArchived || !c.archived);
                  const plainChats = listed.filter((c) => !c.requirement);
                  return <>
                    {folder("", "Vibe", "小改动，直接对话", <span className="nav-state">{plainChats.length || ""}</span>, { plus: "新的 Vibe 会话", open: () => undefined }, <>
                      {fresh("")}{plainChats.map(chatRow)}
                      {plainChats.length === 0 && !fresh("") && <div className="hint nav-empty">小改动点右边的加号直接说</div>}
                    </>)}
                    {/* 不再做的默认不显示（正在看的也一样） */}
                    {requirements.filter((r) => (showDropped || !dropped(r.status)) && (showArchived || !archivedReqs.includes(r.id))).map((r) => folder(r.id, `${r.id} ${r.name}`, `${r.id} ${r.name}\n${r.level} · ${STEP_LABEL[r.status] ?? r.status}`,
                      <ReqState status={r.status} level={r.level} running={running(r.id)} done={r.tasks_done} total={r.tasks_total} />,
                      { cls: dropped(r.status) || archivedReqs.includes(r.id) ? "dropped" : "", acts: finished(r.status) && shelve(r.id, archivedReqs.includes(r.id)), plus: dropped(r.status) ? undefined : finished(r.status) ? "在这个需求下开新会话" : "在这个需求下开新会话（需求没完成，只能问不能改）", open: () => openRequirement(r.id) }, <>
                        <button className={`nav-item ${!page && !archChat && !composing && mode === "spec" && r.id === requirement ? "on" : ""}`} onClick={() => openRequirement(r.id)} title="三个角色按步骤走的那条会话"><span className="scope-name">流程会话</span>{(() => { const said = chats.find((c) => c.id === r.id); return said && chatState(said); })()}</button>
                        {fresh(r.id)}{listed.filter((c) => c.requirement === r.id && c.id !== r.id).map(chatRow)}
                      </>))}
                  </>;
                })()}
              </> : tab === "测试" ? (cases ? <>
                {(() => {
                  const items = cases.groups.flatMap((g) => g.items);
                  const { failed } = tally(items);
                  const open = bugs?.filter((b) => b.status !== "已关闭").length ?? 0;
                  const unit = cases.unit_last;
                  const entry = (key: string, on: boolean, label: string, what: string, state: ReactNode, tone: string) => (
                    <button className={`nav-item test-item ${!page && on ? "on" : ""}`} onClick={() => show(key)}>
                      <span className="scope-name">{label}<span className="hint">{what}</span></span>
                      <span className={`nav-state ${tone}`}>{state}</span>
                    </button>
                  );
                  const spin = <StateIcon name="spinner" label="正在跑" spin />;
                  return <>
                    {entry(CAS, casPicked !== null && shown !== UNIT_PAGE, "业务用例", "产品该有什么表现，AI 来测", casesRunning?.layer === "ai" ? spin : failed ? <><StateIcon name="x" label={`失败 ${failed} 条`} />{failed}</> : items.length, failed ? "bad" : "")}
                    {entry(UNIT_PAGE, shown === UNIT_PAGE, "单元测试", "项目的测试代码，程序来跑", running(UNIT_PICK) || casesRunning?.layer === "unit" ? spin : unit && <StateIcon name={unit.ok ? "check-circle" : "alert"} label={`上次整套：${unit.summary}`} />, unit ? (unit.ok ? "done" : "attention") : "")}
                    {entry(BUG, bugPicked !== null, "bug", "测业务用例时发现的问题", open ? <><StateIcon name="alert" label={`没关闭的 ${open} 个`} />{open}</> : bugs?.length ?? "", open ? "attention" : "")}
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
                <button className={`nav-item ${!page && flowPicked ? "on" : ""}`} onClick={() => show(FLOW)} title="开发流程：每一步、会遇到的问题和分支，标出当前需求走到哪"><span className="scope-name">开发流程</span></button>
                {["项目约定"].map((group) => (
                  <details key={group} className="nav-group" open>
                    <summary>{group}</summary>
                    {standards.docs.filter((d) => d.group === group).map((d) => (
                      <button key={d.path} className={`nav-item ${!page && stdPicked === d.path ? "on" : ""}`} onClick={() => show(STD + d.path)} title={d.path}><span className="scope-name">{d.path.split("/").pop()!.replace(/\.md$/, "")}</span></button>
                    ))}
                  </details>
                ))}
                <button className={`nav-item ${!page && stdPicked === "" ? "on" : ""}`} onClick={() => show(STD)}><span className="scope-name">门禁状态</span></button>
                {importHistory && <button className={`nav-item ${!page && stdPicked === IMPORT_RECORD ? "on" : ""}`} onClick={() => show(STD + IMPORT_RECORD)} title="导入时的调查报告、基线、开发和测试的核对意见"><span className="scope-name">导入记录</span></button>}
                <button className={`nav-item ${!page && stdPicked === CHECK ? "on" : ""}`} onClick={() => show(STD + CHECK)}>
                  <span className="scope-name">结构自检</span>
                  <span className={`nav-state ${standards.structure.ran && standards.structure.ok && !standards.structure.outdated ? "done" : "attention"}`}>{!standards.structure.ran ? <StateIcon name="circle" label="未运行" /> : standards.structure.ok ? (standards.structure.outdated ? <StateIcon name="alert" label="检查脚本可以更新" /> : <StateIcon name="check-circle" label="通过" />) : <><StateIcon name="alert" label={`${standards.structure.problems.length} 项问题`} />{standards.structure.problems.length}</>}</span>
                </button>
              </> : <div className="hint nav-empty"><StateIcon name="spinner" label="加载中" spin /></div>)
              : tab === "会话" ? <SessionList sessions={agentSessions} picked={session?.id ?? ""} onPick={(id) => { setSesPicked(id); setRightOpen(true); show("req"); }} />
              : listing ? <FileTree key={`${projectId}/${workspace}`} listing={listing} picked={filePicked} onOpen={(path, at = 0) => { setLine(at); show(FILE + path); }} onSearch={(query) => api.search(projectId, workspace, query)} /> : <div className="hint nav-empty"><StateIcon name="spinner" label="加载中" spin /></div>}
            </div>
          </aside>
        )}
        {chatShown && (
          <aside className="chat">
            {tab !== "会话" && <div className="chat-head">
              {archChat ? (
                <div className="chat-subject"><b>架构会话</b><span className="hint scope-name">{running(ARCH) ? <StateIcon name="spinner" label="执行中" spin /> : "基础设施和总体架构"}</span></div>
              ) : <>
              <div className="chat-subject">
                {mode === "vibe" ? <><b className="scope-name">{chats.find((c) => c.id === chatId)?.title || "新会话"}</b><span className="hint">{chatFor || chat?.view.requirement ? `需求 ${chatFor || chat?.view.requirement}` : "Vibe"}</span></>
                  : composing || !detail ? <b className="scope-name">新需求</b>
                  : <><b className="scope-name">{detail.view.summary.id} {detail.view.summary.name}</b><span className="hint">流程会话</span></>}
                {mode === "spec" && composing && detail && <button className="link" onClick={() => setComposing(false)} title={`返回 ${detail.view.summary.id}`} aria-label={`返回 ${detail.view.summary.id}`}><StateIcon name="prev" /></button>}
              </div>
              </>}
            </div>}
            {approvals}
            {tab === "会话" ? <SessionPage key={`${project.id}/${session?.id ?? ""}`} session={session} entries={sesLog.id === session?.id ? sesLog.entries : null}
                    live={(session?.active && lives[`${project.id}/${session.target.split("-")[0]}`]) || QUIET} onJump={jumpToSession}
                onResume={(id) => { setTab("需求"); pickChat(id, chats.find((c) => c.id === id)?.requirement ?? ""); }} />
              : archChat ? (archDetail ? (
              <ArchChat
                key={project.id}
                detail={archDetail}
                hasOverall={!!ovrReal}
                prefill={archPrefill}
                entries={entries}
                live={lives[`${project.id}/${ARCH}`] ?? QUIET}
                onStop={() => stop(ARCH)}
                onSend={(message) => act(() => api.archSend(project.id, message))}
                onAccept={() => act(() => api.archAccept(project.id))}
                onDiscard={() => act(() => api.archDiscard(project.id))}
                onCompact={() => act(() => api.archCompact(project.id))}
              />
            ) : <div className="stream hint"><StateIcon name="spinner" label="加载中" spin /></div>)
              : mode === "vibe" ? (chat && chat.view.id === chatId ? (
              vibeChat(chat)
            ) : <div className="stream hint"><StateIcon name="spinner" label="加载中" spin /></div>)
              : composing || (!detail && requirements.length === 0) ? (
                <NewRequirement key={`${project.id}/${prefill.key}`} id={prefill.key} initial={prefill} onCreate={(name, level, goal) => act(async () => { const made = await api.createRequirement(project.id, name, level, goal); setPrefill((old) => ({ key: old.key + 1, name: "", goal: "" })); openRequirement(made.id); })} />
              ) : detail?.view.summary.status === "完成" ? (chat?.view.id === detail.view.summary.id ? vibeChat(chat, section(detail.view.requirement.content, "目标"))
                : <div className="stream hint"><StateIcon name="spinner" label="加载中" spin /></div>)
              : detail ? (
                <SpecChat
                  key={`${project.id}/${detail.view.summary.id}`}
                  detail={detail}
                  subject={onRequirement ? itemName(detail.view, shown) : ""}
                  entries={entries}
                  live={lives[`${project.id}/${detail.view.summary.id}`] ?? QUIET}
                  onStop={() => stop(detail.view.summary.id)}
                  onAdvance={() => act(() => api.advance(project.id, detail.view.summary.id))}
                  onRevise={(role, comment) => act(() => api.revise(project.id, detail.view.summary.id, role, comment))}
                  onImplement={() => act(() => api.implement(project.id, detail.view.summary.id))}
                  onImplementTask={(task) => act(() => api.implementTask(project.id, detail.view.summary.id, task))}
                  onAccept={() => act(() => api.accept(project.id, detail.view.summary.id))}
                  onTaskSay={(message) => act(() => api.taskSay(project.id, detail.view.summary.id, message))}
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
                  onChange={(change) => act(() => api.changeRequirement(project.id, detail.view.summary.id, change))}
                  onDecide={(answers, defaults) => act(() => api.decide(project.id, detail.view.summary.id, answers, defaults))}
                  onRetest={() => act(() => api.retest(project.id, detail.view.summary.id))}
                  onDiscardLeftover={() => act(() => api.discardLeftover(project.id, detail.view.summary.id))}
                  onClearCaches={(dirs) => act(() => api.clearCaches(project.id, detail.view.summary.id, dirs))}
                  onWithdraw={() => act(() => api.withdraw(project.id, detail.view.summary.id))}
                  onKeep={() => act(() => api.tidyKeep(project.id, detail.view.summary.id))}
                  onFixCaseRefs={(ids) => act(() => api.fixCaseRefs(project.id, detail.view.summary.id, ids))}
                  onOpenTidy={() => show(TIDY)}
                  onReassess={() => act(() => api.archReassess(project.id, detail.view.summary.id))}
                />
              ) : <div className="stream hint"><StateIcon name="spinner" label="加载中" spin /></div>}
          {questions}
          </aside>
        )}
        {chatShown && panelShown && <div className="splitter" onPointerDown={dragger("studio.toolsWidth", setToolsWidth)} onDoubleClick={() => { setToolsWidth(0); remember("studio.toolsWidth", "0"); }} title="拖动调整右侧面板的宽度，双击恢复默认" role="separator" aria-orientation="vertical" aria-label="调整右侧面板宽度" />}
        {/* 收起时只是隐藏：终端里的进程、打开的标签都留着 */}
        <div className={`tools-slot ${chatShown ? "" : "solo"}`} hidden={!panelShown}>
          <ToolsPanel bare={!inProject} tabs={toolTabs} active={showing} onOpen={openTool} onPick={setTool} onCloseTab={closeTool} onClose={chatShown ? () => setPanelOpen(false) : undefined} width={chatShown ? toolsWidth : 0}>
            {!chatShown && approvals}
            {!chatShown && questions}
            <main className="center" hidden={showing !== "content"}>
              {page === "models" ? <ModelsView onError={setError} />
                : page === "usage" ? <UsageView onError={setError} />
                : page === "settings" ? <SettingsView onError={setError} />
                : !loaded ? <div className="placeholder"><StateIcon name="spinner" label="加载中" spin /></div>
                : !project ? (
                  <div className="placeholder">
                    <img src="/logo.png" alt="" />
                    <h2>{!company ? "先创建一家公司" : ownProjects.length === 0 ? `${company.name} 还没有项目` : "选一个项目"}</h2>
                    <div className="hint">项目内容放在它自己仓库的 Markdown 里。</div>
                    {/* 公司和项目的管理只在“公司和项目”弹窗里 */}
                    {(!company || ownProjects.length === 0) && <button className="btn primary" onClick={() => setCompanyMenu(true)} title="打开“公司和项目”" aria-label="打开公司和项目"><StateIcon name="plus" /> {!company ? "新公司" : "新项目"}</button>}
                  </div>
                ) : project.importing ? (importing
                  ? <ImportPage key={`${project.id}/${importing.view.state.step}/${importing.view.state.base}`} detail={importing} live={lives[`${project.id}/${IMPORT}`] ?? QUIET}
                      onConfirm={(c) => act(() => api.importConfirm(project.id, c))}
                      onSurvey={(comment) => act(() => api.importSurvey(project.id, comment))}
                      onBaseline={() => act(() => api.importBaseline(project.id))}
                      onAdopt={(comment) => act(() => api.importAdopt(project.id, comment))}
                      onAccept={() => act(() => api.importAccept(project.id))}
                      onStop={() => act(() => api.stop(project.id, IMPORT))}
                      onAbandon={() => { void ifConfirmed(`放弃导入“${project.name}”？\n\n删掉这次建的工作区、import 分支（包括起草好还没合并的文档）、调查报告和基线，仓库里的文件不动。`, () => act(async () => { await api.deleteProject(project.id); forget(); setProjectId(""); })); }} />
                  : <div className="placeholder"><StateIcon name="spinner" label="加载中" spin /></div>)
                : tab === "总体设计" && ovrPicked === null ? <OverallPage key={project.id} file={ovrFile} section="" scaffold={scaffold} needsScaffold={archDetail?.view.needs_scaffold ?? false} onScaffold={createScaffold} draft={!!ovrDraft} onAccept={acceptArch} />
                : ovrPicked !== null ? <OverallPage key={`${project.id}/${shown}`} file={ovrFile} section={ovrPicked} scaffold={scaffold} needsScaffold={archDetail?.view.needs_scaffold ?? false} onScaffold={createScaffold} draft={!!ovrDraft} onAccept={acceptArch} />
                : tab === "会话" && onRequirement && (!sesRequirement || detail?.view.summary.id !== sesRequirement) ? null
                : flowPicked ? <FlowGuide view={requirement && detail?.view.summary.id === requirement ? detail.view : null} />
                : tidyPicked ? <TidyPage key={project.id} projectId={project.id} onOpen={openRequirement} onError={fail} />
                : bugPicked !== null ? bugs && <BugsPage key={project.id} bugs={bugs} onFix={fixBug} onOpenChat={openChat} onOpenRequirement={(id) => { setTab("需求"); openRequirement(id); }} onReopen={(id) => act(() => api.bugReopen(project.id, id))} onClose={(id) => act(() => api.bugClose(project.id, id))} />
                : shown === UNIT_PAGE ? (units ? <UnitTests key={project.id} detail={units} workspace={unitPlace} onWorkspace={(w) => { setUnits(null); setUnitPlace(w); }}
                    suite={{ command: cases?.unit_command ?? "", last: cases?.unit_last ?? null, running: casesRunning?.layer === "unit", blocked: casesRunning?.layer === "ai" ? "AI 正在测业务用例，等它结束" : "" }}
                    onRunAll={() => runCasesLayer("unit", () => api.runAllCases(project.id))}
                    onStopAll={() => stop(UNIT_TEST)}
                    onRun={(pick) => act(() => api.unitRun(project.id, { ...pick, workspace: unitPlace }))}
                    onStop={() => stop(UNIT_PICK)}
                    onDraft={(comment) => act(() => api.unitDraft(project.id, comment))}
                    onEnable={() => act(() => api.unitEnable(project.id))} /> : <div className="placeholder hint"><StateIcon name="spinner" label="加载中" spin /></div>)
                : casPicked !== null ? cases && <CasesPage key={project.id} onBrowser={openInBrowser} cases={cases} running={casesRunning} onOpenUnit={() => show(UNIT_PAGE)} onMigrate={(d) => { const m = migration(d); draftRequirement(m.name, m.goal); }} onOpenRequirement={(id) => { setTab("需求"); openRequirement(id); }} drafting={running(REVIEW)} env={testEnv} onEnv={setTestEnv} onPreview={(scope, left, env) => api.aiPreview(project.id, scope, left, env)} onConfirm={(env) => api.integrationConfirm(project.id, env)} onRemove={(env) => act(() => api.integrationRemove(project.id, env))} onRun={(scope, left, first) => runCasesLayer("ai", () => api.aiTest(project.id, scope, left, first, testEnv))}
                  onDraft={(env, comment) => act(() => api.integrationDraft(project.id, env, comment))} onEnable={() => act(() => api.integrationEnable(project.id))} onAccept={(id) => act(() => api.caseAccept(project.id, id, testEnv))}
                  onStop={() => act(async () => { if (!await api.stop(project.id, AI_TEST)) throw "AI 测试还在准备工作区（或刚结束），稍等再点停止"; })} />
                : stdPicked === IMPORT_RECORD ? importHistory && <ImportRecord key={project.id} view={importHistory} />
                : stdPicked !== null ? standards && <StandardsPage key={`${project.id}/${shown}`} standards={standards} path={stdPicked} upgrade={upgrade} projectId={project.id} onGatesApplied={openChat} onGoScaffold={() => { setTab("总体设计"); setPage(""); setRightOpen(true); }} onError={fail} onPrepare={() => act(() => api.upgradePrepare(project.id))} onAccept={() => act(() => api.upgradeAccept(project.id))} onDiscard={() => act(() => api.upgradeDiscard(project.id))} />
                : docPicked !== null ? docs && <DocsPage key={`${project.id}/${shown}`} docs={docs} path={docPicked} />
                  : filePicked ? (
                    <FileView key={`${project.id}/${workspace}/${filePicked}`} path={filePicked} content={content} where={workspaceLabel} line={line} onReveal={() => act(() => api.reveal(project.id, workspace, filePicked))} />
                  ) : tab !== "会话" && mode === "vibe" && !archChat && !chatFor && !chat?.view.requirement ? null
                  : detail ? <div className="req-pane">
                    <RequirementTree view={detail.view} picked={shown} onPick={openPart} />
                    <div className="center"><RequirementView key={`${project.id}/${detail.view.summary.id}`} detail={detail} item={part} onPick={openPart} onOpenUnit={() => { if (unitPlace !== detail.view.summary.id) { setUnits(null); setUnitPlace(detail.view.summary.id); } setTab("测试"); show(UNIT_PAGE); }} onImplementTask={(task) => act(() => api.implementTask(project.id, detail.view.summary.id, task))} /></div>
                  </div>
                  : requirements.length === 0 && (
                    <div className="placeholder">
                      <h2>还没有需求</h2>
                      <div className="hint">在对话里说一句要做什么；小改动用左边的 Vibe。</div>
                      <button className="btn primary" onClick={newRequirement} title="新需求" aria-label="新需求"><StateIcon name="plus" /></button>
                    </div>
                  )}
            </main>
              {panelShown && showing === "changes" && project && <ChangesPage key={`${project.id}/${browserWorkspace}`} projectId={project.id} workspace={browserWorkspace} label={toolLabel} />}
              {panelShown && showing === "browser" && project && <BrowserPage key={project.id} projectId={project.id} workspace={browserWorkspace} label={toolLabel} turn={browserTurn} onDraft={draftService} onComment={sayInChat} />}
              {panelShown && showing === "simulator" && project && <SimulatorPage key={project.id} projectId={project.id} workspace={browserWorkspace} focus={phoneFocus} onDraft={draftMobile} />}
              {terminalUsed.current && project && !project.importing && (
                <TerminalPanel
                  visible={panelShown && showing === "terminal"}
                  projectId={project.id}
                  workspace={terminalWorkspace}
                  label={terminalWorkspace ? `${terminalWorkspace.startsWith("v") ? "对话" : `需求 ${terminalWorkspace}`} 的工作区` : "项目主目录"}
                  resumable={resumable}
                  run={termRun}
                  onError={setError}
                />
              )}
          </ToolsPanel>
        </div>
      </div>
      {/* 放在最外层：放进左侧图标栏会套上图标栏的按钮样式（图标在上、居中、悬停高亮） */}
      {companyMenu && (
        <CompanyManager companies={overview.companies} projects={overview.projects} current={company?.id ?? ""} currentProject={project?.id ?? ""}
          onSwitch={(id) => openCompany(id)}
          onOpenProject={(cid, pid) => { setCompanyMenu(false); setCompanyId(cid); remember("studio.company", cid); openProject(pid); }}
          onNewProject={(c) => { setCompanyMenu(false); setDialog({ kind: "project", company: c }); }}
          onExisting={(c) => { setCompanyMenu(false); setExisting(c); }}
          onStandards={(c) => { setCompanyMenu(false); setDialog({ kind: "standards", company: c }); }}
          onChanged={reload}
          onClose={() => setCompanyMenu(false)} />
      )}
      {existing && <ExistingProject company={existing} onClose={() => setExisting(null)} onProject={(id) => { setExisting(null); setCompanyId(existing.id); remember("studio.company", existing.id); openProject(id); }} />}
      {dialog && (
        <Dialogs
          key={`${dialog.kind}/${dialog.company.id}`}
          dialog={dialog}
          onClose={() => setDialog(null)}
          onProject={(id) => { setDialog(null); openProject(id); }}
          onDone={() => { setDialog(null); void reload(); }}
        />
      )}
    </div>
    </RunInTerminal.Provider>
    </ProjectId.Provider>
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
    : status === "已撤掉" ? ["x", ""]
    : status === "待你决定" || status === "待确认拆分" || status === "待确认前置" || status === "待确认架构" ? ["alert", "attention"]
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

/** 右边需求内容的目录：需求本身、一个设计、若干任务、若干用例。 */
function RequirementTree({ view, picked, onPick }: { view: Detail["view"]; picked: string; onPick: (part: string) => void }) {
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
      {leaf("req", "需求", "")}
      {view.designs.length === 0 ? <div className="nav-none">设计<span className="nav-state"><StateIcon name="circle" label="还没写" /></span></div> : leaf("design", "设计", "")}
      {group("任务", view.tasks.length, "拆任务后有", view.tasks.map((t) => leaf(`task:${t.id}`, `${t.id} ${t.title}`, <TaskState task={t} />, t.state === "完成" ? "done" : t.state === "阻塞" ? "attention" : "")))}
      {group("用例", view.case_items.length, view.summary.level === "架构" ? "骨架需求不写用例" : "还没写", <>
        {view.case_items.map((c) => {
          const s = caseState(c);
          return leaf(`case:${c.id}`, `${c.id} ${c.title}`, <StateIcon name={s.icon} label={s.label} />, s.tone);
        })}
      </>)}
    </div>
  );
}

function ApprovalCard({ approval, project, onDecide }: { approval: Approval; project: string; onDecide: (allow: boolean) => void }) {
  return (
    <div className="apv">
      <b>{approval.role}请求执行 {approval.tool}</b>
      <div className="hint">{project} · {isChat(approval.requirement) ? "对话" : `需求 ${approval.requirement}`} · {approval.reason}</div>
      <pre>{formatApprovalInput(approval.tool, approval.input)}</pre>
      <div className="btns">
        <button className="btn primary" onClick={() => onDecide(true)} title="允许" aria-label="允许"><StateIcon name="check" /></button>
        <button className="btn danger" onClick={() => onDecide(false)} title="拒绝" aria-label="拒绝"><StateIcon name="x" /></button>
      </div>
    </div>
  );
}

function Dialogs({ dialog, onClose, onProject, onDone }: {
  dialog: Dialog;
  onClose: () => void;
  onProject: (id: string) => void;
  onDone: () => void;
}) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const [scope, setScope] = useState("");
  const [parent, setParent] = useState("");
  const [folder, setFolder] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  /** 原来的规范读出来了；没读出来不能保存，会把它盖成空的 */
  const [read, setRead] = useState(false);

  useEffect(() => {
    if (dialog.kind === "standards") api.standards(dialog.company.id).then((old) => { setText(old); setRead(true); }, (e) => setError(String(e)));
  }, [dialog]);

  const submit = async () => {
    setBusy(true); setError("");
    try {
      if (dialog.kind === "standards") { await api.setStandards(dialog.company.id, text); onDone(); }
      else if (dialog.kind === "project") {
        const path = `${parent.replace(/\/$/, "")}/${folder.trim()}`;
        onProject((await api.createProject(dialog.company.id, name, text, scope, path)).id);
      }
    } catch (e) {
      setError(String(e));
      setBusy(false);
    }
  };

  const title = { project: "新项目", standards: "公司工程规范" }[dialog.kind];
  const ready = dialog.kind === "standards" ? read : (name.trim() !== "" && (dialog.kind !== "project" || (parent !== "" && folder.trim() !== "")));

  return (
    <Modal title={title} onClose={onClose} width={520}>
      <div className="form">
        {dialog.kind !== "standards" && <Field label="名称"><input autoFocus value={name} onChange={(e) => setName(e.target.value)} /></Field>}
        {dialog.kind === "standards" && <Field label="工程规范" hint="最多 100 行、5000 字。只影响之后新建的项目。"><textarea rows={14} style={{ maxHeight: 360 }} value={text} disabled={!read} onChange={(e) => setText(e.target.value)} /></Field>}
        {dialog.kind === "project" && <>
          <Field label="简介"><textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="这个项目给谁用、解决什么问题" /></Field>
          <Field label="边界" hint="做什么、不做什么。和简介一起写进项目第一版 docs/范围.md，之后由角色维护。"><textarea value={scope} onChange={(e) => setScope(e.target.value)} placeholder={"做：…\n不做：…"} /></Field>
          <Field label="放在哪个文件夹下">
            <div className="row">
              <input value={parent} onChange={(e) => setParent(e.target.value)} placeholder="/Users/…/workspace" />
              <button type="button" className="btn" onClick={async () => { const dir = await open({ directory: true }); if (typeof dir === "string") setParent(dir); }} title="选择" aria-label="选择"><StateIcon name="folder" /></button>
            </div>
          </Field>
          <Field label="项目文件夹名" hint="新建一个空文件夹；已经有仓库的，在“公司和项目”里点“已有项目”。"><input value={folder} onChange={(e) => setFolder(e.target.value)} /></Field>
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
