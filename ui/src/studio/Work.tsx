// 右边面板看需求的内容；中间是对话窗口：Spec（围绕一个需求）和 Vibe（小改动）。
import { ifConfirmed } from "../confirm";
import { useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { ModelPicker } from "./ModelPicker";
import { api } from "./api";
import { ROLE_ICON, StateIcon, Md } from "../common";
import { MindMap, ViewToggle } from "./Docs";
import { Mine, Transcript, duration } from "./Transcript";
import { ProjectId, TestProgress } from "./Progress";
import { HumanText } from "./HumanText";
import { DecisionCard, DecisionsCard, type Answers, type Choice } from "./Question";
import type { ArchDetail, Bulk, ChatDetail, Detail, Doc, Entry, Live, MapNode, Proposal } from "./types";

/** 每一步停下等你点“继续”：点继续就等于认可了上一步。 */
export const STEPS = ["设计", "用例", "拆任务", "核对", "待实施", "实施中", "测试", "完成"];
export const STEP_LABEL: Record<string, string> = { 设计: "需求与设计", 用例: "写用例+测试", 复核: "拆任务", 拆任务: "拆任务", 核对: "三方核对", 核对有问题: "核对有问题", 待实施: "任务就绪", 实施中: "实现", 测试: "测试", 待审: "待合并", 完成: "完成", 待批准: "拆任务", 待你决定: "等你定", 待确认拆分: "确认拆分", 待确认前置: "确认前置", 等前置: "等前置", 待确认架构: "确认架构", 已拆分: "已拆分", 已撤掉: "已撤掉" };
/** 不会再往下走的状态 */
export const finished = (status: string) => status === "完成" || status === "已拆分" || status === "已撤掉";

/** 工作区里成批的缓存文件：说清多了什么、来自哪，只清掉它们，写好的内容留着。 */
function Caches({ found, after, onClear }: { found: Bulk[]; after: string; onClear: (dirs: string[]) => void }) {
  if (found.length === 0) return null;
  const line = (b: Bulk) => `${b.dir}：${b.count.toLocaleString()} 个文件，${b.known ? "像是依赖缓存或构建产物" : "认不出是什么，请先确认里面没有要留的"}`;
  const ask = `删掉工作区里的这些目录？\n\n${found.map(line).join("\n")}\n\n整个目录都会删掉，找不回来。其他写好的内容、已提交的内容和主目录都不动。`;
  return (
    <div className="note warn">
      工作区里多出了成批的文件，不该提交：
      <ul>{found.map((b) => <li key={b.dir}>{line(b)}</li>)}</ul>
      清掉后写好的内容都还在，{after}。以后还会生成的话，把目录加进项目的 .gitignore。
      <div><button className="btn primary" onClick={() => { void ifConfirmed(ask, () => onClear(found.map((b) => b.dir))); }} title="只删上面这些目录，其他内容不动"><StateIcon name="trash" /> 只清掉这些</button></div>
    </div>
  );
}

type Tab = "需求" | "核对意见" | "改动";
const TABS: Tab[] = ["需求", "核对意见", "改动"];
const TAB_ICON: Record<Tab, string> = { 需求: "doc", 核对意见: "search", 改动: "diff" };

export function Diff({ text }: { text: string }) {
  return <pre className="diff">{text.split("\n").map((line, i) => <div key={i} className={line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : line.startsWith("@@") ? "hunk" : ""}>{line || " "}</div>)}</pre>;
}

/** 当前在第几步：骨架需求的需求和任务都是架构师的，没有测试写用例和三方核对。 */
export function stepOf(status: string, level: string) {
  const steps = level === "架构" ? STEPS.filter((s) => s !== "核对" && s !== "用例" && s !== "测试") : STEPS;
  const step = steps.indexOf(status === "待审" ? (level === "架构" ? "实施中" : "测试") : status === "待确认拆分" || status === "待确认前置" || status === "等前置" || status === "待确认架构" || status === "待你决定" ? "设计" : status === "待批准" || status === "复核" ? "拆任务" : status === "核对有问题" ? "核对" : status);
  return { steps, step };
}

function Progress({ status, level }: { status: string; level: string }) {
  const { steps, step } = stepOf(status, level);
  const label = (s: string, i: number) => STEP_LABEL[i === step && (status === "待审" || status === "待确认拆分" || status === "待确认前置" || status === "等前置" || status === "待确认架构" || status === "待你决定" || status === "核对有问题") ? status : s];
  const [open, setOpen] = useState(false);
  const all = status === "完成";
  const at = all ? steps.length - 1 : Math.max(step, 0);
  return (
    <>
      <button className={`progress-line ${all ? "done" : ""}`} aria-expanded={open} onClick={() => setOpen(!open)} title={open ? "收起步骤" : "看全部步骤"}>
        <i aria-hidden="true" />{step < 0 && !all ? status : label(steps[at], at)}<span className="hint">{all ? steps.length : at + 1}/{steps.length}</span>
      </button>
      {open && <ol className="progress" aria-label="进度">
        {steps.map((s, i) => (
          <li key={s} className={i < step || all ? "done" : i === step ? "now" : ""} aria-current={i === step ? "step" : undefined}>
            <i aria-hidden="true" />{label(s, i)}
          </li>
        ))}
      </ol>}
    </>
  );
}

/** 右边目录里选中的是需求的哪一项，给人看的名字。 */
export function itemName(view: Detail["view"], item: string): string {
  if (item === "design") return "设计";
  const id = item.slice(item.indexOf(":") + 1);
  if (item.startsWith("task:")) return `任务 ${id}`;
  if (item.startsWith("case:")) return `用例 ${id} ${view.case_items.find((c) => c.id === id)?.title ?? ""}`.trim();
  return "";
}

/** item："req" 需求本身；"design"；"task:编号"；"case:编号"。 */
export function RequirementView({ detail, item, onPick, onOpenUnit, onImplementTask }: { detail: Detail; item: string; onPick: (item: string) => void; /** 打开单元测试页，看这个需求的工作区 */ onOpenUnit: () => void; /** 只做这一个任务 */ onImplementTask: (task: string) => void }) {
  const { view, maps } = detail;
  const [tab, setTab] = useState<Tab>("需求");
  const [mode, setMode] = useState<"text" | "map">("text");
  const id = item.slice(item.indexOf(":") + 1);

  // 能切成导图的只有整篇文档
  const docs: Doc[] | null = item === "design" ? view.designs : item === "req" && tab === "需求" ? [view.requirement] : null;
  const docMap = (list: Doc[]): MapNode => (list.length === 1 && maps[list[0].path]
    ? maps[list[0].path]
    : { label: "设计", detail: "", note: "", children: list.map((d) => maps[d.path]).filter(Boolean) });
  const links = (kind: "task" | "case", ids: string[], has: (id: string) => boolean) => ids.map((x) => (
    has(x) ? <button key={x} className="link" onClick={() => onPick(`${kind}:${x}`)}>{x}</button> : <span key={x}>{x}</span>
  ));

  let body: ReactNode;
  if (docs) {
    body = docs.length === 0 ? <div className="hint">架构师还没写设计。</div>
      : mode === "map" ? <MindMap key={item} root={docMap(docs)} />
      : docs.map((d) => (
        <section key={d.path} className="studio-doc">
          <div className="hint">{d.path}</div>
          <Md text={d.content} />
        </section>
      ));
  } else if (item.startsWith("task:")) {
    const task = view.tasks.find((t) => t.id === id);
    body = !task ? <div className="hint">这个任务已经不在了。</div> : (
      <div className="studio-item">
        <h3><span className="badge state-badge"><StateIcon name={task.state === "完成" ? "check-circle" : task.state === "阻塞" ? "alert" : task.state === "取消" ? "x" : task.state === "进行中" ? "spinner" : "circle"} label={task.phase || task.state} /></span> {task.id} {task.title}</h3>
        {task.blocked && <div className="note bad"><Md text={task.blocked} compact /></div>}
        {task.cases.length > 0 && <div className="studio-refs"><span className="hint">要通过的用例</span>{links("case", task.cases, (x) => view.case_items.some((c) => c.id === x))}</div>}
        {task.depends.length > 0 && <div className="studio-refs"><span className="hint">依赖</span>{links("task", task.depends, (x) => view.tasks.some((t) => t.id === x))}</div>}
        {(() => {
          const waiting = task.depends.filter((d) => view.tasks.some((t) => t.id === d && t.state !== "完成"));
          const open = ["待实施", "实施中", "测试"].includes(view.summary.status) && task.state !== "完成" && view.summary.level !== "架构";
          return open && (
            <div className="studio-actions">
              <button className="btn primary" disabled={detail.running || waiting.length > 0} title={waiting.length ? `先做完依赖：${waiting.join("、")}` : "只执行这个任务"} aria-label="只执行这个任务" onClick={() => onImplementTask(task.id)}><StateIcon name="play" /> 只执行这个任务</button>
              <span className="hint">也可以在对话里“执行全部任务”，一次做完。</span>
            </div>
          );
        })()}
      </div>
    );
  } else if (item.startsWith("case:")) {
    const found = view.case_items.find((c) => c.id === id);
    body = !found ? <div className="hint">这条用例已经不在了。</div> : (
      <div className="studio-item">
        <h3><span className="badge state-badge"><StateIcon name={found.verify === "人工" ? "hand" : "bolt"} label={`${found.verify}验证`} /></span> {found.id} {found.title}</h3>
        <div className="hint">{found.path}</div>
        <Md text={found.body} />
      </div>
    );
  } else if (tab === "核对意见") {
    body = view.checks.length > 0 ? view.checks.map((c) => (
      <section key={c.role} className="studio-doc">
        <h3><StateIcon name={c.ok ? "check-circle" : "alert"} label={c.ok ? "核对通过" : "有问题"} /> {c.role}</h3>
        <Md text={c.text} />
      </section>
    )) : view.review ? <><div className="hint">旧流程的开发复核意见</div><Md text={view.review} /></> : <div className="hint">拆完任务后，架构师、测试、开发会一起核对，意见在这里。</div>;
  } else {
    body = view.diff ? <>
      {view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
      <Diff text={view.diff} />
    </> : <div className="hint">只有需要你看过才能合并时，这里才有内容。</div>;
  }

  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>{item === "req" ? `${view.summary.id} ${view.summary.name}` : itemName(view, item)}</b>
          <span className="hint">{item === "req" ? <><StateIcon name={{ M: "level-m", L: "level-l", 高风险: "alert", 架构: "arch" }[view.summary.level] ?? "dot"} label={`级别：${view.summary.level}`} /> · 分支 {view.branch}</> : `需求 ${view.summary.id} ${view.summary.name}`}</span>
        </div>
        {["实施中", "测试", "待审"].includes(view.summary.status) && <button className="btn" onClick={onOpenUnit} title="在这个需求自己的工作区里，只跑它影响到的单元测试"><StateIcon name="bolt" /> 跑它的单元测试</button>}
        {docs && <ViewToggle mode={mode} onChange={setMode} />}
      </div>
      {item === "req" && view.summary.status !== "已拆分" && view.summary.status !== "已撤掉" && <Progress status={view.summary.status} level={view.summary.level} />}
      {item === "req" && (
        <div className="tabbar">
          {TABS.map((t) => <button key={t} className={`tab ${t === tab ? "on" : ""}`} onClick={() => setTab(t)} title={t} aria-label={t}><StateIcon name={TAB_ICON[t]} /></button>)}
        </div>
      )}
      <div className={`center-body ${docs && mode === "map" ? "fill" : ""}`}>{body}</div>
    </>
  );
}

/** 消息区：本来停在底部时跟着新内容走；往上翻看时不打扰。 */
function Stream({ children, version }: { children: ReactNode; version: string }) {
  const box = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  useEffect(() => { if (following.current && box.current) box.current.scrollTop = box.current.scrollHeight; }, [version]);
  return (
    <div className="stream" ref={box} onScroll={(e) => { const el = e.currentTarget; following.current = el.scrollHeight - el.scrollTop - el.clientHeight < 60; }}>
      {children}
    </div>
  );
}

/** 正在执行：跑系统检查时写明在跑什么、跑了多久（大项目要十几分钟，只有一个转圈看不出是不是卡住了）。 */
function Running({ entries, thread, onStop }: { entries: Entry[]; /** 需求或对话的编号 */ thread: string; onStop: () => void }) {
  const last = entries.filter((e) => e.kind === "check_start" || e.kind === "check_end" || e.kind === "run_start").pop();
  const checking = last?.kind === "check_start" ? last : null;
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!checking) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, [checking?.at]);
  return (
    <>
    <div className="running">
      <span className="status run"><StateIcon name="spinner" label="执行中" spin />{checking && <span title={String(checking.data.command ?? "")}> {checking.data.waiting ? "正在" : "正在跑"}{String(checking.data.what ?? "检查")} · {duration(now - checking.at)}</span>}</span>
      <button className="btn danger" onClick={onStop} title="停止" aria-label="停止"><StateIcon name="stop" /></button>
    </div>
    {checking && !checking.data.waiting && <TestProgress thread={thread} />}
    </>
  );
}

function Bubble({ from, children }: { from: string; children: ReactNode }) {
  if (from === "你") return <Mine>{children}</Mine>;
  return (
    <div className={from === "系统" ? "told" : "say"}>
      <div className="said-by"><span className={`who ${from === "系统" ? "system" : ""}`}>{ROLE_ICON[from] && <StateIcon name={ROLE_ICON[from]} />}{from === "系统" ? "Crewforge" : from}</span></div>
      {children}
    </div>
  );
}

/** 输入框里的附件：路径给角色读，preview 是粘贴的图片在界面上的缩略图（只在这次打开时有）。 */
type Attachment = { path: string; name: string; preview?: string };

/** 输入框的草稿：文字和附件。full 是发出去的整段话：附件的路径写在文字后面，角色用 Read 读（只读工具自动放行）。 */
/** 按 key（项目 + 需求或对话）存在组件外面：切到别的页面再回来，没发出去的还在。只在内存里，关掉应用就没有了。 */
const DRAFTS = new Map<string, { text: string; files: Attachment[] }>();
function useDraft(key: string, initial = "") {
  const [, redraw] = useState(0);
  const read = () => DRAFTS.get(key) ?? { text: initial, files: [] };
  const put = (change: (old: { text: string; files: Attachment[] }) => { text: string; files: Attachment[] }) => { DRAFTS.set(key, change(read())); redraw((n) => n + 1); };
  const setText = (next: string | ((old: string) => string)) => put((d) => ({ ...d, text: typeof next === "string" ? next : next(d.text) }));
  const setFiles = (next: Attachment[] | ((old: Attachment[]) => Attachment[])) => put((d) => ({ ...d, files: typeof next === "function" ? next(d.files) : next }));
  const { text, files } = read();
  const full = files.length === 0 ? text : `${text.trimEnd()}\n\n附件（用 Read 查看）：\n${files.map((f) => `- ${f.path}`).join("\n")}`;
  return { text, setText, files, setFiles, full, empty: !text.trim() && files.length === 0, clear: () => { setText(""); setFiles([]); },
    /** 没发出去的放回来；这期间又写了别的，接在后面 */
    restore: (old: string, had: Attachment[]) => { setText((now) => now ? `${old}\n${now}` : old); setFiles((now) => [...had, ...now]); } };
}
type Draft = ReturnType<typeof useDraft>;

/** 发送：按下就清空输入框、先把话显示出来，执行记录里有了再换成记录里的；没发出去的放回输入框。
 *  不这样的话，要等后台收下、整页重新读完才有变化，看起来像没按到。`run` 返回 false 是没发出去。 */
function useSending(draft: Draft, entries: Entry[], running: boolean, messages = 0) {
  // 这句话出现在记录里的标志：多了一次执行；还没有执行记录时看对话条数
  const mark = entries.length > 0 ? String(entries.filter((e) => e.kind === "run_start").pop()?.at ?? "") : `#${messages}`;
  const [sent, setSent] = useState<{ text: string; mark: string; busy: boolean } | null>(null);
  const submit = async (run: () => unknown, said?: string) => {
    const { text, files } = draft;
    setSent({ text: said ?? draft.full, mark, busy: true });
    if (said === undefined) draft.clear();
    if (await run() === false) {
      setSent(null);
      if (said === undefined) draft.restore(text, files);
    } else setSent((s) => s && { ...s, busy: false });
  };
  const text = sent && sent.mark === mark && (sent.busy || running) ? sent.text : "";
  const bubble = text && <div className="sending"><Bubble from="你"><HumanText text={text} /></Bubble><div className="hint"><StateIcon name="spinner" spin /> 正在发出…</div></div>;
  return { submit, bubble, text };
}

const IMAGE = /\.(png|jpe?g|gif|webp|heic|bmp|tiff?)$/i;
const baseName = (p: string) => p.split("/").pop() || p;

/** 输入框：Enter 发送，Option+Enter（或 Shift+Enter）换行；输入法选字时按的 Enter 不算。内容多了自动加高，到上限后滚动。
 *  文件可以粘贴、拖进来或点回形针选，显示成文字上方的卡片（图片带缩略图），发送时把路径附在后面。
 *  有路径的（Finder 复制或拖进来的）直接用；截图等只有内容的先存进应用数据目录。 */
function Composer({ draft, placeholder, onSubmit, children, extra, disabled = false }: { draft: Draft; placeholder: string; onSubmit: () => void; children: ReactNode; /** 按钮那一行上面的东西 */ extra?: ReactNode; /** 现在不能输入：灰掉，不抢焦点 */ disabled?: boolean }) {
  const area = useRef<HTMLTextAreaElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const [saving, setSaving] = useState(0);
  const [error, setError] = useState("");
  const latest = useRef({ draft, disabled });
  latest.current = { draft, disabled };

  // 跟着内容加高：先收回再按内容撑开，上限由 CSS 的 max-height 管
  useLayoutEffect(() => {
    const ta = area.current;
    if (!ta) return;
    ta.style.height = "auto";
    ta.style.height = `${ta.scrollHeight + 2}px`;
  }, [draft.text]);

  const add = (items: Attachment[]) => {
    if (items.length === 0 || latest.current.disabled) return;
    latest.current.draft.setFiles((old) => [...old, ...items.filter((i) => !old.some((o) => o.path === i.path))]);
    area.current?.focus();
  };
  const addPaths = (paths: string[]) => add(paths.map((path) => ({ path, name: baseName(path) })));
  const save = async (files: File[]) => {
    setSaving((n) => n + 1);
    setError("");
    try {
      add(await Promise.all(files.map(async (f) => ({ path: await api.saveAttachment(f), name: f.name || "附件", preview: f.type.startsWith("image/") ? URL.createObjectURL(f) : undefined }))));
    } catch (e) { setError(`附件没存上：${e}`); }
    finally { setSaving((n) => n - 1); }
  };
  const remove = (path: string) => draft.setFiles((old) => old.filter((f) => { if (f.path === path && f.preview) URL.revokeObjectURL(f.preview); return f.path !== path; }));

  // 从 Finder 拖进窗口：系统接管了拖放（网页收不到 drop），从窗口事件拿真实路径。落在输入框所在的对话栏里才算
  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    getCurrentWebview().onDragDropEvent((ev) => {
      if (ev.payload.type !== "drop" || !root.current) return;
      const box = (root.current.parentElement ?? root.current).getBoundingClientRect();
      // 类型叫 PhysicalPosition，但 macOS 上给的就是逻辑坐标（wry 直接取 draggingLocation），不能再除缩放
      const { x, y } = ev.payload.position;
      if (x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) addPaths(ev.payload.paths);
    }).then((f) => { if (gone) f(); else off = f; });
    return () => { gone = true; off?.(); };
  }, []);

  return (
    <div ref={root} className={`composer ${disabled ? "locked" : ""}`}>
      {draft.files.length > 0 && (
        <div className="attachments">
          {draft.files.map((f) => (
            <div key={f.path} className="attachment" title={f.path}>
              {f.preview ? <img src={f.preview} alt={f.name} /> : <span className="attachment-file"><StateIcon name={IMAGE.test(f.name) ? "eye" : "doc"} /><span>{f.name}</span></span>}
              <button className="attachment-x" onClick={() => remove(f.path)} title="去掉这个附件" aria-label={`去掉附件 ${f.name}`}><StateIcon name="x" /></button>
            </div>
          ))}
        </div>
      )}
      <textarea ref={area} rows={2} value={draft.text} onChange={(e) => draft.setText(e.target.value)} placeholder={placeholder} aria-label={placeholder} disabled={disabled}
        title="Enter 发送，Option+Enter 换行；可以粘贴或拖进文件、截图"
        onKeyDown={(e) => {
          if (e.key !== "Enter" || e.nativeEvent.isComposing || e.keyCode === 229) return;
          if (e.shiftKey) return; // 文本框自己换行
          e.preventDefault();
          if (e.altKey) { document.execCommand("insertText", false, "\n"); return; }
          if (saving === 0) onSubmit();
        }}
        onPaste={(e) => {
          const data = e.clipboardData;
          const files = Array.from(data.files);
          if (files.length === 0 && !data.types.includes("Files")) return; // 普通文字照常粘贴
          e.preventDefault();
          const text = data.getData("text/plain");
          // Finder 复制的文件优先用系统剪贴板里的真实路径；截图、网页图片只有内容，存一份
          void api.clipboardFiles().catch(() => [] as string[]).then((paths) => {
            if (paths.length > 0) addPaths(paths);
            else if (files.length > 0) void save(files);
            else if (text) document.execCommand("insertText", false, text);
          });
        }} />
      {(saving > 0 || error) && <div className={error ? "note bad" : "hint"}>{error || "正在保存附件…"}</div>}
      {extra}
      <div className="composer-row">
        <button className="link" disabled={disabled} title="添加文件（也可以粘贴或拖进来）" aria-label="添加文件"
          onClick={async () => { const picked = await open({ multiple: true }); addPaths(picked === null ? [] : Array.isArray(picked) ? picked : [picked]); }}>
          <StateIcon name="paperclip" />
        </button>
        {children}
      </div>
    </div>
  );
}

/** 需求名放进文件名，去掉不能用的字符。 */
const nameFrom = (goal: string) => goal.split("\n")[0].replace(/[\\/:*?"<>|#\s]+/g, "").slice(0, 16);

export function NewRequirement({ id, initial, onCreate }: { /** 第几份新需求；建好一份就换一个，草稿跟着它 */ id: number; /** 预填的名称和目标，看过再提交 */ initial?: { name: string; goal: string }; onCreate: (name: string, level: string, goal: string) => Promise<unknown> | void }) {
  const draft = useDraft(`${useContext(ProjectId)}/new/${id}`, initial?.goal);
  const goal = draft.full;
  const [name, setName] = useState(initial?.name ?? "");
  const [level, setLevel] = useState("M");
  const [busy, setBusy] = useState(false);
  const finalName = name.trim() || nameFrom(goal);
  const submit = async () => {
    if (!goal.trim() || !finalName || busy) return;
    setBusy(true);
    await onCreate(finalName, level, goal);
    setBusy(false);
  };
  return (
    <>
      <Stream version="new">
        <div className="chat-intro">
          <b>新需求</b>
          <div className="hint">说一句要做什么。每一步做完都停下，看过点“继续”才进入下一步：架构师写设计 → 测试写用例和测试 → 拆任务 → 三方核对 → 实现 → 测试 → 完成。会消耗模型额度。</div>
          <div className="hint">小改动用左边的 Vibe，不用建需求。</div>
        </div>
      </Stream>
      <Composer draft={draft} placeholder="例如：支付后 7 天内可以全额退款" onSubmit={submit}>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder={nameFrom(goal) || "名称（可不填）"} aria-label="需求名称" />
        <div className="seg" role="group" aria-label="级别">
          {([["M", "level-m", "M：一般需求"], ["L", "level-l", "L：较大的需求"], ["高风险", "alert", "高风险：合并前要你看过改动"]] as const).map(([k, icon, tip]) => (
            <button key={k} className={level === k ? "on" : ""} aria-pressed={level === k} onClick={() => setLevel(k)} title={tip} aria-label={tip}><StateIcon name={icon} /></button>
          ))}
        </div>
        <button className="btn primary" disabled={!goal.trim() || busy} onClick={submit} title="开始" aria-label="开始"><StateIcon name="play" /></button>
      </Composer>
    </>
  );
}

export const section = (content: string, title: string) => content.split(/^## /m).find((s) => s.startsWith(title))?.slice(title.length).trim() ?? "";

/** 拆分建议：每一项可以改名称和目标，也可以去掉；至少留两项，只要一个就选“按一个需求写”。 */
function SplitEditor({ proposals, onConfirm, onDecline, checking = false, min = 2, confirmLabel = "按这个拆", confirmIcon = "branch", declineLabel = "按一个需求写" }: { proposals: Proposal[]; onConfirm: (items: Proposal[]) => void; onDecline: () => void; /** 架构师正在核对这些项，核对完才能确认 */ checking?: boolean; /** 至少留几项 */ min?: number; confirmLabel?: string; confirmIcon?: string; declineLabel?: string }) {
  const [items, setItems] = useState(proposals);
  const change = (i: number, part: Partial<Proposal>) => setItems((old) => old.map((p, n) => (n === i ? { ...p, ...part } : p)));
  const complete = items.every((p) => p.name.trim() && p.goal.trim());
  const ready = items.length >= min && complete;
  return (
    <>
      <div className="studio-split-edit">
        {items.map((p, i) => (
          <div key={i} className="studio-split-item">
            <div className="row">
              {p.existing
                ? <span title="已有的需求，不新建，只登记为依赖"><StateIcon name="layers" /> 已有需求 {p.existing} {p.name}</span>
                : <input value={p.name} onChange={(e) => change(i, { name: e.target.value })} aria-label={`第 ${i + 1} 个需求的名称`} />}
              {items.length > min && <button className="link" onClick={() => setItems((old) => old.filter((_, n) => n !== i))} title="去掉" aria-label="去掉"><StateIcon name="trash" /></button>}
            </div>
            {p.existing ? <div className="hint">{p.goal}</div> : <textarea value={p.goal} rows={2} onChange={(e) => change(i, { goal: e.target.value })} aria-label={`第 ${i + 1} 个需求的目标`} />}
          </div>
        ))}
      </div>
      {!complete && <div className="hint">名称和目标都要写。</div>}
      {checking && <div className="hint"><StateIcon name="spinner" label="核对中" spin /> 架构师正在核对这些前置有没有已经建好的，核对完再确认，免得重复建</div>}
      <div className="studio-actions">
        <button className="btn primary" disabled={!ready || checking} onClick={() => onConfirm(items)} title={confirmLabel} aria-label={confirmLabel}><StateIcon name={confirmIcon} /> {confirmLabel}</button>
        <button className="btn" onClick={onDecline} title={declineLabel} aria-label={declineLabel}><StateIcon name="doc" /> {declineLabel}</button>
      </div>
    </>
  );
}

/** 开发认为测试有误时任务阻塞原因的开头（和后端 assess::TEST_DISPUTE_PREFIX 一致） */
const DISPUTE = "开发认为测试有误：";
/** 评估里“新规则：”之后的部分（改用例时要人先看）；没有是空 */
const newRules = (text: string) => { const at = text.indexOf("新规则："); return at < 0 ? "" : text.slice(at + "新规则：".length).trim(); };

export function SpecChat({ detail, subject, entries, live, onStop, onAdvance, onRevise, onImplement, onImplementTask, onAccept, onUnblock, onTaskSay, onConfirmSplit, onDeclineSplit, onConfirmPrereq, onDeclinePrereq, onGoArch, onResumeArch, onDeclineArch, onResumeTaskArch, onDeclineTaskArch, onReopenDesign, onChange, onRetest, onDecide, onDiscardLeftover, onClearCaches, onReassess, onWithdraw, onKeep, onFixCaseRefs, onOpenTidy }: {
  detail: Detail;
  /** 中间正在看的设计、任务或用例；提意见时带上 */
  subject: string;
  entries: Entry[];
  live: Live;
  onStop: () => void;
  onAdvance: () => void;
  onRevise: (role: string, comment: string) => Promise<unknown> | void;
  onImplement: () => void;
  onImplementTask: (task: string) => void;
  onAccept: () => void;
  onUnblock: (role: string, comment: string) => Promise<unknown> | void;
  /** 停在实施中或测试：对正在做的角色说话，它接着做 */
  onTaskSay: (message: string) => Promise<unknown> | void;
  onConfirmSplit: (items: Proposal[]) => void;
  onDeclineSplit: () => void;
  onConfirmPrereq: (items: Proposal[]) => void;
  onDeclinePrereq: () => void;
  /** 要先改架构：去架构会话处理（把原因带过去）、架构改好后继续、不改架构 */
  onGoArch: (reason: string) => void;
  onResumeArch: () => void;
  onDeclineArch: () => void;
  /** 任务要改架构：架构会话改好后继续（并入新总体设计，测试核对后实现）；不改（架构师给做法交给开发） */
  onResumeTaskArch: () => void;
  onDeclineTaskArch: () => void;
  /** 改设计：退回设计重走（去掉批准、任务清单作废，已有实现保留） */
  onReopenDesign: () => void;
  /** 任务拆了以后改需求：退回设计 */
  onChange: (change: string) => Promise<boolean>;
  /** 阻塞的任务其实做完了：什么都不改，重跑测试 */
  onRetest: () => void;
  /** 逐条定完，带着决定接着做 */
  onDecide: (answers: Answers, defaults: string) => void;
  onDiscardLeftover: () => void;
  onClearCaches: (dirs: string[]) => void;
  /** 重做架构师对“需要改架构”的评估 */
  onReassess: () => void;
  /** 按架构师的建议撤掉这个需求 */
  onWithdraw: () => Promise<unknown> | void;
  /** 看了架构师的撤掉建议，决定保留 */
  onKeep: () => void;
  /** 把挡住检查的别的需求文档里、主分支上还没有的用例编号改掉 */
  onFixCaseRefs: (ids: string[]) => void;
  /** 去“整理需求”页 */
  onOpenTidy: () => void;
}) {
  const { view, running } = detail;
  const status = view.summary.status;
  /** 架构师建议撤掉或要你定（整理需求得出的）；建议保留的不算 */
  const suggest = detail.tidy && detail.tidy.verdict !== "保留" && !finished(status) ? detail.tidy : null;
    const blocked = status === "实施中" ? view.tasks.find((t) => t.state === "阻塞") : undefined;
  const [role, setRole] = useState("架构师");
  const [handler, setHandler] = useState("开发");
  const draft = useDraft(`${useContext(ProjectId)}/${view.summary.id}`);
  const comment = draft.full;
  const sending = useSending(draft, entries, running);
  // 看着用例时默认找测试，看着设计时找架构师
  const about = subject.startsWith("用例") ? "测试" : subject === "设计" ? "架构师" : "";
  useEffect(() => { if (about) setRole(about); }, [about]);
  // 拆任务之前（还没有任务）设计、用例都能改；点了继续进入下一步就等于认可
  // 拆完任务后核对阶段也能改，改完再核对一轮
  const early = (["设计", "用例", "复核", "拆任务", "待批准"].includes(status) && view.tasks.length === 0) || status === "待你决定" || status === "核对" || status === "核对有问题";
  /** 停在实施中、没有阻塞：说的话交给正在做任务的角色（骨架需求是架构师），接着它的会话做；停在测试时交给改测试没过的地方的开发 */
  const doer = status === "测试" ? "开发" : status === "实施中" && !blocked ? (view.summary.level === "架构" ? "架构师" : "开发") : "";
  const writing = !running && (blocked !== undefined || early || doer !== "");
  // 每个状态点“继续”做什么
  const next = (): (() => void) | null => status === "待审" ? onAccept
    : status === "等前置" ? (view.waiting_on.length === 0 ? onAdvance : null)
    : ["待实施", "实施中", "测试"].includes(status) ? (blocked ? null : onImplement)
    : early ? onAdvance : null;
  // 对话里的口令：和按钮等价
  const command = (text: string): (() => void) | null => {
    const t = text.trim().replace(/[。.!！\s]+$/g, "");
    if (/^(继续|下一步|好|好的|可以|通过|批准|ok|OK)$/.test(t)) return next();
    if (/^(执行全部任务|全部执行|开始实施|开始实现)$/.test(t)) return ["待实施", "实施中", "测试"].includes(status) && !blocked ? onImplement : null;
    if (/^合并$/.test(t)) return status === "待审" ? onAccept : null;
    const one = /^(?:做|执行)(?:任务)?\s*(\S+)$/.exec(t);
    if (one && ["待实施", "实施中", "测试"].includes(status) && view.tasks.some((x) => x.id === one[1])) return () => onImplementTask(one[1]);
    return null;
  };
  const sayable = !running && (writing || next() !== null);
  /** 写的不是口令、这一步又不能发意见：说清楚，不能点了没反应 */
  const unsendable = !running && !writing && comment.trim() !== "" && !command(comment);
  /** 任务拆了、还没做完：改需求要退回设计（拆之前直接让架构师改就行） */
  const changeable = !running && !finished(status) && view.tasks.length > 0;
  const change = () => { void ifConfirmed(`按这段话改需求？\n\n${comment}\n\n会取消批准、作废任务清单，设计、用例和任务按新要求重走；已经写好的代码保留。`, () => sending.submit(() => onChange(comment))); };
  const goal = section(view.requirement.content, "目标");

  const act = (label: string, run: () => void) => <button className="btn primary" onClick={run} title={label} aria-label={label}><StateIcon name={label.includes("合并") ? "merge" : label.startsWith("去架构") ? "arch" : "play"} /> {label}</button>;
  const assessment = view.assessment;
  const recommended = assessment && !assessment.error ? assessment.verdict : "";
  /** 架构师评估后的决定：做成和提问一样的卡片，建议的排第一、默认选中，确认就照做 */
  const decision = (question: ReactNode, items: Choice[], note?: ReactNode) => (
    <DecisionCard key={`${status}/${recommended}/${assessment?.text.length ?? 0}`} who="架构师" question={question} recommended={recommended}
      detail={<>
        {!assessment ? <div className="note warn">架构师还没有评估。可以点下面的“重做评估”，也可以直接选。</div>
          : assessment.error ? <div className="note warn">架构师的评估没做成：{assessment.error}。可以点下面的“重做评估”，也可以直接选。</div>
          : <details className="chat-fold" open><summary>评估{recommended ? `：建议${recommended}` : "（没写出明确结论）"}</summary><Md text={assessment.text} compact /></details>}
        {note}
      </>}
      choices={items}
      footnote="不想照这些选项做，也可以在下面的输入框写自己的意见交给开发或测试。" />
  );
  const reassess = <button className="btn" onClick={onReassess} title="让架构师重新评估这个提案（只看不改）"><StateIcon name="search" /> 重做评估</button>;
  /** 带评估去架构会话：评估里的方案也一起预填 */
  const toArch = (reason: string) => onGoArch(assessment && !assessment.error && assessment.text ? `${reason}\n\n架构师的评估：\n${assessment.text}` : reason);
  /** 测试有误、其他原因阻塞时的几种解法：交给测试改测试或用例、交给开发改实现、退回设计（评估作为意见带过去） */
  const fixChoices: Choice[] = [
        ...(view.retest ? [{ key: "重跑测试", label: "不用改，重跑测试", description: "任务已经做完，失败是环境原因（端口被占、服务没开等）；直接排队重跑，不经过开发和测试", run: onRetest }] : []),
        { key: "改测试", label: "交给测试：改测试", description: "评估作为意见交给测试", disabled: !assessment || !!assessment.error, run: () => onUnblock("测试", `按架构师的评估改测试：\n${assessment?.text ?? ""}`) },
        { key: "改用例", label: "交给测试：改用例", description: "改用例就是改业务规则；评估作为意见交给测试，改用例和测试", disabled: !assessment || !!assessment.error, run: () => onUnblock("测试", `你已确认按架构师的评估改用例（业务规则）和对应的测试：\n${assessment?.text ?? ""}`) },
        { key: "改实现", label: "交给开发：改实现", description: "测试和用例没错，评估作为意见交给开发", disabled: !assessment || !!assessment.error, run: () => onUnblock("开发", `测试和用例没错，按架构师的评估改实现：\n${assessment?.text ?? ""}`) },
        { key: "改设计", label: "退回设计", description: "取消批准、任务清单作废（已有实现保留），架构师按评估改设计后重走", run: onReopenDesign },
  ];
  /** 核对有问题：架构师把三方意见汇总成一个推荐（交给谁、带什么意见），人在卡片里确认 */
  const route = view.check_route;
  const routeComment = route && !route.error && route.comment && route.comment !== "无" ? route.comment : "";
  const checkCard = (
    <DecisionCard key={`check/${route?.verdict ?? ""}/${route?.comment.length ?? 0}/${route?.error ?? ""}`} who="架构师" recommended={route && !route.error ? route.verdict : undefined}
      question="三方核对发现了问题（各方意见在中间的“核对意见”）。怎么处理？"
      detail={<>
        {view.checks.filter((c) => !c.ok).map((c) => <details key={c.role} className="chat-fold"><summary>{c.role}：有问题</summary><Md text={c.text} compact /></details>)}
        {!route ? <div className="note warn">架构师还没汇总（可能还在汇总，或这次核对出自旧版本）。可以直接选，意见会带上全部核对意见。</div>
          : route.error ? <div className="note warn">架构师的汇总没做成：{route.error}。可以直接选，意见会带上全部核对意见。</div>
          : <details className="chat-fold" open><summary>汇总：{route.verdict || "（没写出明确结论）"}</summary>{route.reason && <Md text={`**理由**\n\n${route.reason}`} compact />}{routeComment && <Md text={`**要交出去的意见**\n\n${routeComment}`} compact />}</details>}
      </>}
      choices={[
        { key: "交给架构师", label: "交给架构师：改设计、任务或停止条件", description: "带着汇总的意见和全部核对意见；改完回到核对再看一轮", run: () => void onRevise("架构师", routeComment || "按核对意见修改设计和任务。") },
        { key: "交给测试", label: "交给测试：改用例或测试", description: "带着汇总的意见和全部核对意见；改完回到核对再看一轮", run: () => void onRevise("测试", routeComment || "按核对意见修改用例和测试。") },
        { key: "不用改", label: "不用改，进入任务就绪", description: "意见不影响实施，直接开始", run: onAdvance },
      ]}
      footnote="不想照这些选项做，也可以在下面的输入框写自己的意见交给架构师或测试。" />
  );
  const prerequisites = view.requirement.content.match(/^依赖需求：(.+)$/m)?.[1].trim();
  const undecided = view.asking && (view.asking.items.some((i) => !i.decided) || (view.asking.defaults.length > 0 && !view.asking.defaults_decided));
  const [say, button]: [ReactNode, ReactNode] = status === "待你决定" ? (undecided
      ? [<DecisionsCard key={view.asking!.items.map((i) => i.id + i.title + i.decided).join("/")} asking={view.asking!} next={view.tasks.length > 0 || view.cases.length > 0 ? "照决定往下做" : view.summary.level === "架构" ? "拆任务" : "写用例和测试"} onConfirm={onDecide} />, null]
      : ["要你定的都定好了。点继续，角色照着做。", act("继续", onAdvance)])
    : status === "待确认拆分" ? ["架构师认为这里有几件能各自上线的事，建议拆成下面的需求。可以改名称和目标，或去掉不要的：", null]
    : status === "待确认前置" ? ["架构师认为这个需求缺前置需求：它用到的能力，别的需求还没有做出来。建议先把下面的需求做完，这个需求等着；标着“已有需求”的不会再建。可以改名称和目标、去掉不要的，或者不补，按现有的写：", null]
    : status === "等前置" ? (view.waiting_on.length > 0
      ? [`等前置需求 ${view.waiting_on.join("、")} 完成（合并进主分支）后才能继续。在左边“需求”里打开它们去做。`, null]
      : [`前置需求都完成了。点继续：回到设计，架构师会对照它们实际做出的东西，核对设计里的假设。`, act("继续：核对设计", onAdvance)])
    : status === "待确认架构" && view.arch_by === "测试" ? [decision(`测试写用例时认为要先改架构（总体设计只能在架构会话里改）：${view.arch_reason}。怎么办？`, [
        { key: "改架构", label: "改架构：去架构会话", description: "总体设计只能在架构会话里改，评估里的方案会预填进去；改好后回来点“架构已更新，继续”，回到设计按新架构重写", run: () => toArch(view.arch_reason) },
        { key: "改设计", label: "不改架构，改设计", description: "回到设计，架构师按评估在现有总体设计下改设计", run: onDeclineArch },
      ]), <>
        <button className="btn" disabled={!view.arch_updated} title={view.arch_updated ? "架构已更新，继续" : "架构会话里还没有合并新的改动"} onClick={onResumeArch}><StateIcon name="play" /> 架构已更新，继续</button>
        {reassess}
      </>]
    : status === "待确认架构" ? [`架构师认为这个需求要先改架构（总体设计只能在架构会话里改）：${view.arch_reason}。改好后点继续，回到设计按新架构重写；不改的话，架构师按现有的总体设计写。`, <>
        {act("去架构会话处理", () => onGoArch(view.arch_reason))}
        <button className="btn" disabled={!view.arch_updated} title={view.arch_updated ? "架构已更新，继续" : "架构会话里还没有合并新的改动"} onClick={onResumeArch} aria-label="架构已更新，继续"><StateIcon name="play" /></button>
        <button className="btn" onClick={onDeclineArch} title="不改架构，按现有的写" aria-label="不改架构，按现有的写"><StateIcon name="next" /></button>
      </>]
    : status === "已拆分" ? ["已经拆成其他需求，这个到此为止。", null]
    : status === "已撤掉" ? ["这个需求已经撤掉，到此为止。原内容在 git 历史里（见需求文件）。", null]
    : status === "设计" ? [prerequisites && view.waiting_on.length === 0
        ? `前置需求 ${prerequisites} 都完成了。下一步：架构师对照它们实际做出的东西写设计。`
        : "需求建好了。下一步：架构师写设计。", act("继续：写设计", onAdvance)]
    : status === "用例" ? ["设计写好了，在右边看。点继续就等于认可设计，下一步：测试写用例和测试代码（先让它们失败）。想改设计，直接在下面说。", act("继续：写用例和测试", onAdvance)]
    : status === "拆任务" || status === "待批准" || status === "复核" ? ["用例和测试写好了，在右边看。点继续就等于认可设计、用例和测试，下一步：架构师拆任务，拆完三方核对。想改，直接在下面说。", act("继续：拆任务", onAdvance)]
    : status === "核对" ? ["任务拆好了，在右边看。下一步：架构师、测试、开发一起核对总体设计、需求、设计、任务和用例（只看不改），都通过就进入任务就绪。想先改，直接在下面说。", act("继续：三方核对", onAdvance)]
    : status === "核对有问题" ? [checkCard, null]
    : status === "待实施" ? (view.decisions
      ? [<><div>任务清单就绪。这是旧流程列出来的待定事项：<b>点继续只会开始实施，不会按它们去改用例。</b>要改的，先在下面写意见交给架构师或测试，改好再继续。</div><div className="note warn"><b>待提出人决定</b><Md text={view.decisions} compact /></div></>, act("看过待决定事项，继续：执行全部任务", onImplement)]
      : ["任务清单就绪。点继续一次做完全部任务；也可以在右边点开一个任务，只执行它。", act("继续：执行全部任务", onImplement)])
    : status === "测试" ? [view.merge_resolved
        ? <>把主分支并进来时有冲突，开发已按“主分支为准”解决（{view.merge_resolved.files.join("、")}）。下一步：跑全部测试，不过就让开发改，之后再请你看一次。</>
        : "任务都实现了，没有合并。下一步：跑全部测试，不过就让开发改。", act("继续：跑测试", onImplement)]
    : status === "待审" ? [<>
        <div>{view.summary.level === "高风险" ? "测试全过了。高风险的需求要你看过“改动”页再合并。" : "测试全过了（或检查配置有改动）。看过“改动”页，点继续就合并进主分支。"}</div>
        {view.merge_resolved && view.merge_resolved.reviewed.length > 0 && <div className="note warn">解决合并冲突时改了这些测试、用例或文档，请在“改动”页看过：{view.merge_resolved.reviewed.join("、")}</div>}
      </>, act("继续：合并", onAccept)]
    : status === "实施中" ? (blocked ? (blocked.blocked.startsWith("需要改架构：") ? [decision(`开发做任务 ${blocked.id} 时认为要先改架构（总体设计只能在架构会话里改）：${view.arch_reason}。怎么办？`, [
        { key: "改架构", label: "改架构：去架构会话", description: "评估里的方案会预填进去；改好后回来点“架构已更新，继续”，把新的总体设计并进来，测试核对后再实现", run: () => toArch(view.arch_reason) },
        { key: "改设计", label: "不改架构，退回设计", description: "取消批准、任务清单作废（已有实现保留），架构师按评估改设计后重走", run: onReopenDesign },
        { key: "换做法", label: "不改架构，换做法", description: assessment && !assessment.error ? "评估里的做法作为意见交给开发" : "先要有架构师的评估", disabled: !assessment || !!assessment.error, run: onDeclineTaskArch },
      ]), <>
        <button className="btn" disabled={!view.arch_updated} onClick={onResumeTaskArch} title={view.arch_updated ? "把新的总体设计并进来，测试核对后再实现" : "架构会话里还没有合并新的改动"}><StateIcon name="play" /> 架构已更新，继续</button>
        {reassess}
      </>] : blocked.blocked.startsWith(DISPUTE) ? [decision(`开发做任务 ${blocked.id} 时认为测试有误：${blocked.blocked.slice(DISPUTE.length)}。怎么办？`, [
        ...fixChoices,
      ], recommended === "改用例" && newRules(assessment!.text) ? <div className="note warn"><b>改用例就是改业务规则，先看新规则再确认：</b><Md text={newRules(assessment!.text)} compact /></div> : null), reassess] : blocked.blocked.startsWith("不改架构就要改设计（架构师）：") ? [`任务 ${blocked.id} 阻塞了：${blocked.blocked}。可以退回设计：取消批准、任务清单作废（已有的实现保留），架构师改设计后重新写用例和测试、批准、拆任务、核对；也可以在下面写意见交给开发或测试。`,
        act("退回设计", onReopenDesign)]
      : [decision(<>任务 {blocked.id} 阻塞了：<Md text={blocked.blocked} compact />怎么解开？</>, fixChoices), reassess]) : ["还有任务没做完，接着做（也可以在右边只做一个）。", act("继续：执行剩下的任务", onImplement)])
    : ["停在这一步，可以接着执行。", act("继续", onAdvance)];

  const sendLabel = command(comment) ? "继续" : unsendable ? "这一步不能发意见" : blocked ? "交给它处理" : doer ? `发给${doer}，接着做` : "让它修改";
  const send = async () => {
    if (!comment.trim() || running) return;
    const go = command(comment);
    if (go) { await sending.submit(go); return; }
    if (!writing) return;
    const text = subject ? `针对${subject}：\n${comment}` : comment;
    await sending.submit(() => blocked ? onUnblock(handler, text) : doer ? onTaskSay(text) : onRevise(role, text));
  };

  return (
    <>
      <Stream version={`${status}/${running}/${entries.length}/${live.text.length}/${live.thinking.length}/${view.error}/${sending.text}`}>
        {goal && <Bubble from="你"><HumanText text={goal} /></Bubble>}
        {/* 旧需求没有执行记录时，仍给出旧流程的复核意见 */}
        {entries.length === 0 && view.review && (
          <details className="chat-fold">
            <summary>开发的复核意见</summary>
            <Md text={view.review} compact />
          </details>
        )}
        <Transcript entries={entries} live={live} running={running} />
        {sending.bubble}
        {view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
        {!running && view.error && !view.leftover_progress && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
        {!running && <Caches found={view.caches} after="点继续接着走" onClear={onClearCaches} />}
        {!running && view.leftover_progress && (
          <div className="note warn">
            <b>内容都已保存，只差系统的一条进度没记上。</b>
            <div>系统上次记录进度时被打断了，所以停在这里。先清掉这条记录，再点下面的“继续”，系统会重新记上。设计、用例、代码都不受影响。</div>
            <details className="chat-fold"><summary>查看停下的原因</summary><pre>{[view.error, ...view.leftover.map((l) => l.slice(3))].filter(Boolean).join("\n")}</pre></details>
            <button className="btn primary" onClick={onDiscardLeftover} title="只清掉没记上的进度"><StateIcon name="refresh" /> 清掉这条进度记录</button>
          </div>
        )}
        {!running && !view.leftover_progress && (view.leftover.length > 0 || view.merging) && (
          <div className="note warn">
            <b>{view.merging ? "上次解决合并冲突时被打断，合并只做了一半。" : `上次执行停下时，有 ${view.leftover.length} 个文件改了但还没保存（提交）。`}</b>
            <ul>
              <li>想留着：点下面的“继续”，由上次那个角色接着做完。</li>
              <li>不想要，或点了继续还是停在这里：点“{view.merging ? "中止合并并丢弃改动" : "丢弃这些改动"}”，回到上次保存的样子。丢掉的找不回来，已保存的内容不受影响。</li>
            </ul>
            {view.leftover.length > 0 && <details className="chat-fold"><summary>查看这 {view.leftover.length} 个文件</summary><pre>{view.leftover.map((l) => l.slice(3)).join("\n")}</pre></details>}
            <button className="btn danger" onClick={() => { void ifConfirmed(`${view.merging ? "中止这次合并，并" : ""}丢弃需求工作区里没提交的改动？\n\n${view.leftover.slice(0, 20).join("\n")}${view.leftover.length > 20 ? `\n……共 ${view.leftover.length} 个` : ""}${view.caches.map((b) => `\n${b.dir}（${b.count} 个文件）`).join("")}\n\n这些改动找不回来；已经提交的内容和主目录都不动。`, () => onDiscardLeftover()); }} title="丢弃没提交的改动" aria-label="丢弃没提交的改动"><StateIcon name="trash" /> {view.merging ? "中止合并并丢弃改动" : "丢弃这些改动"}</button>
          </div>
        )}
        {running ? <Running entries={entries} thread={view.summary.id} onStop={onStop} /> : status === "待确认前置" && view.proposals.length > 0
          ? <SplitEditor key={JSON.stringify(view.proposals)} proposals={view.proposals} onConfirm={onConfirmPrereq} onDecline={onDeclinePrereq} checking={detail.tidying && view.proposals.some((p) => !p.existing)} min={1} confirmLabel={view.proposals.every((p) => p.existing) ? "等这些需求做完" : "先补这些前置"} confirmIcon="layers" declineLabel="不补前置，按现有的写" />
          : status === "待确认拆分" && view.proposals.length > 0
          ? <SplitEditor key={JSON.stringify(view.proposals)} proposals={view.proposals} onConfirm={onConfirmSplit} onDecline={onDeclineSplit} />
          : view.proposals.length > 0 && <ol className="studio-split">{view.proposals.map((p) => <li key={p.name}><b>{p.name}</b>：{p.goal}</li>)}</ol>}
      </Stream>
      {/* 下一步固定在输入框上方，不随对话滚走：说明和主按钮都在这里 */}
      {!running && (
        <div className={`next-bar ${undecided ? "deciding" : ""}`}>
          {/* 撤不撤由架构师建议（整理需求），人在卡片里拍板 */}
          {suggest && <DecisionCard key={`tidy/${suggest.id}/${suggest.verdict}/${suggest.reason}`} who="架构师"
            question={suggest.verdict === "撤掉" ? `这个需求建错了或不再需要，建议撤掉：${suggest.reason}` : `这个需求要你定：${suggest.reason}`}
            recommended={suggest.verdict === "撤掉" ? "撤掉" : undefined}
            choices={[
              { key: "撤掉", label: "撤掉这个需求", description: "主分支上只留占位、编号不再分配；依赖它的需求去掉这项依赖；工作区删掉，分支留着", run: () => void onWithdraw() },
              { key: "保留", label: "保留", description: "这次整理里不再问，之后照常点继续", run: onKeep },
            ]} />}
          {/* 检查被别的需求文档挡住：开发改不了，由系统改掉那些引用（你确认），或先去整理需求 */}
          {!suggest && view.blocked_by.length > 0 && <DecisionCard key={`blocked/${view.blocked_by.map((b) => b.id + b.cases.join()).join()}`} who="系统"
            question={`检查被别的需求文档挡住了：${view.blocked_by.map((b) => `需求 ${b.id}（${b.name}）引用了 ${b.cases.join("、")}`).join("；")}。这些用例在主分支上还没有，开发改不了。`}
            recommended="fix"
            choices={[
              { key: "fix", label: "改掉这些引用", description: `在主分支上把这些需求文档里的编号去掉“C-”（比如 ${view.blocked_by[0].cases[0] ?? "C-功能-029"} → ${(view.blocked_by[0].cases[0] ?? "C-功能-029").slice(2)}），各提交一次，需求本身不动。改完点“继续”，会先把主分支并进来再检查`, run: () => onFixCaseRefs(view.blocked_by.map((b) => b.id)) },
              { key: "tidy", label: "先去整理需求", description: "这些需求里有建错的，先按架构师的建议撤掉（撤掉后主分支上只留占位，也不再挡住检查）", run: onOpenTidy },
            ]} />}
          {!suggest && detail.tidying && <div className="hint"><StateIcon name="spinner" label="判断中" spin /> 架构师正在整理需求，判断这个需求该不该留</div>}
          {/* 先在卡片里定撤不撤，再走主流程：这时不说“点继续” */}
          {!suggest && <div>{say}</div>}
          {button && !suggest && <div className="studio-actions">{button}</div>}
        </div>
      )}
      {writing && subject && <div className="hint studio-subject">意见针对：{subject}</div>}
      {unsendable && <div className="hint studio-subject">这一步不能发意见{sayable ? "，只能说“继续”" : ""}。{changeable && "要改需求，点“改需求”。"}</div>}
      <Composer draft={draft} onSubmit={send}
        placeholder={blocked ? "写下你的决定和意见" : writing && doer ? `说“继续”接着做，或写下要对${doer}说的话（比如重新问你刚才跳过的问题）` : writing && status === "待你决定" ? "在上面逐条定；选项本身不对，可以在这里写意见让架构师重写" : writing ? "说“继续”进入下一步，或写下要改什么（设计找架构师，用例找测试）" : sayable ? "说“继续”进入下一步，或“做任务 编号”只做一个" : running ? "执行中，结束后可以继续说" : status === "待确认拆分" ? "先在上面决定怎么拆" : status === "待确认架构" ? "先在上面决定怎么处理架构" : status === "已拆分" ? "这个需求已经拆分" : status === "已撤掉" ? "这个需求已经撤掉" : changeable ? "要改需求：写下改成什么，点“改需求”" : "拆任务之后不能再改设计和用例"}>
        <label className="hint">给
          <select value={blocked ? handler : doer || role} disabled={!writing} onChange={(e) => (blocked ? setHandler : setRole)(e.target.value)} aria-label="交给谁">
            {(blocked ? ["开发", "测试"] : doer ? [doer] : view.summary.level === "架构" ? ["架构师"] : ["架构师", "测试"]).map((r) => <option key={r}>{r}</option>)}
          </select>
        </label>
        <span className="spacer" />
        {changeable && <button className="btn" disabled={!comment.trim()} onClick={change} title="需求变了：按输入框里写的改，退回设计重走，代码保留"><StateIcon name="pencil" /> 改需求</button>}
        <button className="btn" disabled={!sayable || !comment.trim() || unsendable} onClick={send} title={sendLabel} aria-label={sendLabel}><StateIcon name={command(comment) ? "play" : "send"} /></button>
      </Composer>
    </>
  );
}

/** 架构会话：项目级的基础设施和总体架构只在这里讨论和修改；一个会话一直续用，大了就压缩。 */
/** 已经填进输入框的预填 */
let prefilled = 0;

export function ArchChat({ detail, hasOverall, prefill, entries, live, onStop, onSend, onAccept, onDiscard, onCompact }: {
  detail: ArchDetail;
  /** 项目里已经有总体设计 */
  hasOverall: boolean;
  /** 从需求跳来时预填的话；key 变了就重新填 */
  prefill: { key: number; text: string };
  entries: Entry[];
  live: Live;
  onStop: () => void;
  /** 返回 false 是没发出去 */
  onSend: (message: string) => Promise<boolean>;
  onAccept: () => void;
  onDiscard: () => void;
  onCompact: () => void;
}) {
  const { view, running } = detail;
  const draft = useDraft(`${useContext(ProjectId)}/arch`);
  const message = draft.full;
  const sending = useSending(draft, entries, running, view.messages.length);
  // 填过的不再填：切走再回来时，别用旧的预填盖掉正在写的
  useEffect(() => { if (prefill.key > prefilled) { prefilled = prefill.key; draft.setText(prefill.text); } }, [prefill.key]);
  const send = async () => {
    if (running || draft.empty) return;
    await sending.submit(() => onSend(message));
  };
  return (
    <>
      <Stream version={`${view.messages.length}/${running}/${entries.length}/${live.text.length}/${live.thinking.length}/${view.files.length}/${sending.text}`}>
        <div className="chat-intro hint">
          和架构师讨论项目的语言、版本、框架、基础设施和总体架构，也在这里改。只有这一个会话，之前聊过的选型和原因它都记得；会话太大会自动压缩，也可以手动压缩。它只改总体设计、技术地图和现行设计，改动列给你看，同意后才写进项目。会消耗模型额度。
        </div>
        {entries.length === 0
          ? view.messages.map((m, i) => <Bubble key={i} from={m.from === "人" ? "你" : m.from}>{m.from === "人" ? <HumanText text={m.text} /> : <Md text={m.text} compact />}</Bubble>)
          : <Transcript entries={entries} live={live} running={running} />}
        {sending.bubble}
        {running && <Running entries={entries} thread="arch" onStop={onStop} />}
        {!running && view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
        {!running && view.diff && <Diff text={view.diff} />}
      </Stream>
      {!running && view.files.length > 0 && (
        <div className="next-bar">
          <div><StateIcon name="arch" label="架构师改了这些文件，还没写进项目" /> <StateIcon name="pencil" label="改了，还没写进项目" />：{view.files.join("、")}。看过上面的改动，没问题就写进项目。</div>
          <div className="studio-actions">
            <button className="btn primary" onClick={onAccept} title="看过了，写进项目" aria-label="看过了，写进项目"><StateIcon name="check-circle" /> 写进项目</button>
            <button className="btn" onClick={() => { void ifConfirmed("放弃这次的改动？讨论和会话保留。", () => onDiscard()); }} title="放弃改动" aria-label="放弃改动"><StateIcon name="trash" /> 放弃改动</button>
          </div>
        </div>
      )}
      <div className="hint arch-status">
        <StateIcon name="arch" label="总体设计" />：{hasOverall ? <StateIcon name="check-circle" label="已写进项目" /> : <StateIcon name="circle" label="项目里还没有" />} · {view.files.length > 0 ? <><StateIcon name="pencil" label={`${view.files.length} 个文件的改动等你看（见上面）`} />{view.files.length}</> : <StateIcon name="check" label="没有等你看的改动" />}
      </div>
      <Composer draft={draft} onSubmit={send} placeholder="说说想做什么，或要改什么架构">
        <button className="link" disabled={running || !view.has_session} title="压缩上下文：压缩这个会话的上下文，会话继续沿用" onClick={onCompact} aria-label="压缩上下文"><StateIcon name="compress" /></button>
        <span className="spacer" />
        <button className="btn primary" disabled={running || draft.empty} onClick={send} title="发给架构师" aria-label="发给架构师"><StateIcon name="send" /></button>
      </Composer>
    </>
  );
}

export function VibeChat({ detail, goal, entries, live, onStop, onSend, onPick, onAccept, onClose, onConvert, onClearCaches }: {
  detail: ChatDetail;
  /** 已完成的需求：它的目标，显示在最前面 */
  goal?: string;
  entries: Entry[];
  live: Live;
  onStop: () => void;
  /** 返回 false 是没发出去 */
  onSend: (role: string, message: string) => Promise<boolean>;
  /** 换这个角色的厂商或模型；engine 传空恢复跟随 */
  onPick: (role: string, engine: string, model: string) => void;
  onAccept: () => void;
  onClose: () => void;
  onConvert: (name: string) => void;
  onClearCaches: (dirs: string[]) => void;
}) {
  const { view, running } = detail;
  // 新对话的草稿按它要挂的需求分开存
  const draft = useDraft(`${useContext(ProjectId)}/${view.id || `chat/${view.requirement}`}`);
  const message = draft.full;
  const sending = useSending(draft, entries, running, view.messages.length);
  const [name, setName] = useState("");
  // 接着上次那个角色说，可以换
  const [role, setRole] = useState(view.role);
  const roleName = view.roles.find((r) => r.key === role)?.name ?? "";
  const escalated = view.status === "需升级";
  const pending = view.status === "待审" || escalated;
  /** 已完成的需求在它的流程会话里接着说 */
  const flow = view.id !== "" && view.id === view.requirement;

  // 还没有单元测试命令时不能用对话改：输入框保留但禁用，原因写在上面
  const locked = !view.ready;
  const send = async () => {
    if (locked || running || draft.empty) return;
    await sending.submit(() => onSend(role, message));
  };
  return (
    <>
      <Stream version={`${view.messages.length}/${running}/${entries.length}/${live.text.length}/${live.thinking.length}/${view.status}/${sending.text}`}>
        {locked && (
          <div className="note warn">
            这个项目还没有单元测试命令，现在不能用对话改。先在“总体设计”里按总体设计创建骨架需求，搭好测试框架后就能在这里直接说。
          </div>
        )}
        {goal && <Bubble from="你"><HumanText text={goal} /></Bubble>}
        {!flow && <div className="chat-intro hint">
          {view.read_only
            ? `需求 ${view.requirement} 还在流程里，这里只能问、不能改：看的是它分支上的内容。要改设计、用例或代码，到它的“流程会话”里说。会消耗模型额度。`
            : <>先选说给谁：开发直接改代码、测试和文档，架构师只改设计和文档，测试只改用例和测试。检查通过就合进主分支；改了用例或检查配置时停下给你看。会消耗模型额度。
              {view.protected.length === 0 ? " 还没有登记高风险路径（quality-gates.json 的 protected），现在不会按路径拦截。" : ` 高风险路径：${view.protected.join("、")}。`}</>}
        </div>}
        {entries.length === 0
          ? view.messages.map((m, i) => <Bubble key={i} from={m.from === "人" ? "你" : m.from}>{m.from === "人" ? <HumanText text={m.text} /> : <Md text={m.text} compact />}</Bubble>)
          : <Transcript entries={entries} live={live} running={running} />}
        {sending.bubble}
        {running && <Running entries={entries} thread={view.id} onStop={onStop} />}
        {!running && view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
        {!running && view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
        {!running && <Caches found={view.caches} after="再说一句“继续”就接着做" onClear={onClearCaches} />}
        {!running && view.cleared && view.caches.length === 0 && (
          <div className="note warn">
            缓存已经清掉。<b>写好的改动还没有提交，也没有合并。</b>点“继续”，角色确认后系统会提交、检查，通过了再合并；还想交代别的，就在下面直接说。
            <div><button className="btn primary" onClick={() => void sending.submit(() => onSend(view.role, "继续"), "继续")} title="让它接着做"><StateIcon name="play" /> 继续</button></div>
          </div>
        )}
        {!running && view.diff && <Diff text={view.diff} />}
      </Stream>
      {!running && view.status === "待审" && (
        <div className="next-bar">
          <div>{view.reason}</div>
          <div className="studio-actions"><button className="btn primary" onClick={onAccept} title="看过了，合并" aria-label="看过了，合并"><StateIcon name="merge" /> 合并</button></div>
        </div>
      )}
      {!running && escalated && (
        <div className="next-bar">
          <div style={{ whiteSpace: "pre-wrap" }}>不能直接合并。{view.reason}</div>
          <div className="row">
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="需求名称" aria-label="需求名称" />
            <button className="btn primary" disabled={!name.trim()} onClick={() => onConvert(name)} title="转成需求" aria-label="转成需求"><StateIcon name="forward" /> 转成需求</button>
          </div>
          <div className="hint">转成需求后走设计、用例、拆任务、核对，每步点继续；这里改过的代码不带过去。</div>
        </div>
      )}
      <Composer draft={draft} onSubmit={send} disabled={locked} extra={!locked && <ModelPicker view={view} role={role} disabled={running} onRole={setRole} onPick={(engine, model) => onPick(role, engine, model)} />} placeholder={locked ? "还没有单元测试命令，先在总体设计里建骨架需求" : escalated ? "这条对话要先转成需求或丢弃" : view.read_only ? "想问什么" : `${flow ? "需求已完成。" : ""}${{ architect: "问架构师，或让它改设计和文档", tester: "问测试，或让它改用例和测试" }[role] ?? "说说要改什么，开发直接改"}，检查通过就合并`}>
        {view.id && (pending || !flow) && <button className="link" disabled={running} onClick={onClose} title={pending ? "丢弃并结束" : "结束对话"} aria-label={pending ? "丢弃并结束" : "结束对话"}><StateIcon name="x" /></button>}
        <span className="spacer" />
        <button className="btn primary" disabled={locked || running || escalated || draft.empty} onClick={send} title={`发给${roleName}`} aria-label={`发给${roleName}`}><StateIcon name="send" /></button>
      </Composer>
    </>
  );
}
