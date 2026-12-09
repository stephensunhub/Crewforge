// 中间看需求的内容；右边是对话窗口：Spec（围绕一个需求）和 Vibe（小改动）。
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Md } from "../common";
import { MindMap, ViewToggle } from "./Docs";
import { Transcript } from "./Transcript";
import type { ChatDetail, Detail, Doc, Entry, Live, MapNode } from "./types";

export const STEPS = ["设计", "复核", "用例", "待批准", "拆任务", "待实施", "实施中", "完成"];
export const STEP_LABEL: Record<string, string> = { 设计: "需求与设计", 复核: "开发复核", 用例: "写用例", 待批准: "你批准", 拆任务: "拆任务", 待实施: "任务就绪", 实施中: "实施", 待审: "等你看改动", 完成: "完成" };

type Tab = "需求" | "设计" | "复核意见" | "用例" | "任务" | "改动";
const TABS: Tab[] = ["需求", "设计", "复核意见", "用例", "任务", "改动"];

export function Diff({ text }: { text: string }) {
  return <pre className="diff">{text.split("\n").map((line, i) => <div key={i} className={line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : line.startsWith("@@") ? "hunk" : ""}>{line || " "}</div>)}</pre>;
}

function Progress({ status }: { status: string }) {
  const step = STEPS.indexOf(status === "待审" ? "实施中" : status);
  return (
    <ol className="progress" aria-label="进度">
      {STEPS.map((s, i) => (
        <li key={s} className={i < step || status === "完成" ? "done" : i === step ? "now" : ""} aria-current={i === step ? "step" : undefined}>
          <i aria-hidden="true" />{STEP_LABEL[status === "待审" && s === "实施中" ? "待审" : s]}
        </li>
      ))}
    </ol>
  );
}

export function RequirementView({ detail }: { detail: Detail }) {
  const { view, maps } = detail;
  const status = view.summary.status;
  const [tab, setTab] = useState<Tab>("需求");
  const [mode, setMode] = useState<"text" | "map">("text");

  const lists: Partial<Record<Tab, [Doc[], string]>> = {
    需求: [[view.requirement], ""],
    设计: [view.designs, "还没有技术设计。"],
    用例: [view.cases, "还没有用例。"],
  };
  const list = lists[tab];
  const tabMap = (docs: Doc[]): MapNode => (docs.length === 1 && maps[docs[0].path]
    ? maps[docs[0].path]
    : { label: tab, detail: "", note: "", children: docs.map((d) => maps[d.path]).filter(Boolean) });

  let body: ReactNode;
  if (list) {
    const [docs, empty] = list;
    body = docs.length === 0 ? <div className="hint">{empty}</div>
      : mode === "map" ? <MindMap key={tab} root={tabMap(docs)} />
      : docs.map((d) => (
        <section key={d.path} className="studio-doc">
          <div className="hint">{d.path}</div>
          <Md text={d.content} />
        </section>
      ));
  } else if (tab === "复核意见") {
    body = view.review ? <Md text={view.review} /> : <div className="hint">开发还没复核。</div>;
  } else if (tab === "任务") {
    body = view.tasks.length === 0 ? <div className="hint">批准之后由架构师拆任务。</div> : view.tasks.map((t) => (
      <div key={t.id} className="studio-task">
        <span className="badge">{t.phase || t.state}</span> <b>{t.id}</b> {t.title}
        {t.blocked && <div className="note bad">{t.blocked}</div>}
        <div className="hint">{t.cases.length > 0 && `用例 ${t.cases.join("、")}`}{t.depends.length > 0 && ` · 依赖 ${t.depends.join("、")}`}</div>
      </div>
    ));
  } else {
    body = view.diff ? <>
      {view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
      <Diff text={view.diff} />
    </> : <div className="hint">只有需要你看过才能合并时，这里才有内容。</div>;
  }

  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>{view.summary.id} {view.summary.name}</b><span className="hint">{view.summary.level} · 分支 {view.branch}</span></div>
        {list && <ViewToggle mode={mode} onChange={setMode} />}
      </div>
      <Progress status={status} />
      <div className="tabbar">
        {TABS.map((t) => <button key={t} className={`tab ${t === tab ? "on" : ""}`} onClick={() => setTab(t)}>{t}</button>)}
      </div>
      <div className={`center-body ${list && mode === "map" ? "fill" : ""}`}>{body}</div>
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

function Running({ onStop }: { onStop: () => void }) {
  return (
    <div className="running">
      <span className="status run">执行中…</span>
      <button className="btn danger" onClick={onStop}>停止</button>
    </div>
  );
}

function Bubble({ from, children }: { from: string; children: ReactNode }) {
  return (
    <div className={`studio-message ${from === "你" ? "me" : ""}`}>
      <div className="hint">{from}</div>
      {children}
    </div>
  );
}

/** 输入框：Cmd+Enter 发送。 */
function Composer({ value, onChange, placeholder, onSubmit, children }: { value: string; onChange: (v: string) => void; placeholder: string; onSubmit: () => void; children: ReactNode }) {
  return (
    <div className="composer">
      <textarea value={value} onChange={(e) => onChange(e.target.value)} placeholder={placeholder} aria-label={placeholder}
        onKeyDown={(e) => { if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) { e.preventDefault(); onSubmit(); } }} />
      <div className="composer-row">{children}</div>
    </div>
  );
}

/** 需求名放进文件名，去掉不能用的字符。 */
const nameFrom = (goal: string) => goal.split("\n")[0].replace(/[\\/:*?"<>|#\s]+/g, "").slice(0, 16);

export function NewRequirement({ onCreate }: { onCreate: (name: string, level: string, goal: string) => Promise<void> | void }) {
  const [goal, setGoal] = useState("");
  const [name, setName] = useState("");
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
          <div className="hint">说一句要做什么。架构师写设计、开发复核、测试写用例，然后停下等你批准。会消耗模型额度。</div>
          <div className="hint">小改动用上面的 Vibe，不用建需求。</div>
        </div>
      </Stream>
      <Composer value={goal} onChange={setGoal} placeholder="例如：支付后 7 天内可以全额退款" onSubmit={submit}>
        <input value={name} onChange={(e) => setName(e.target.value)} placeholder={nameFrom(goal) || "名称（可不填）"} aria-label="需求名称" />
        <select value={level} onChange={(e) => setLevel(e.target.value)} aria-label="级别"><option>M</option><option>L</option><option>高风险</option></select>
        <button className="btn primary" disabled={!goal.trim() || busy} onClick={submit}>开始</button>
      </Composer>
    </>
  );
}

const section = (content: string, title: string) => content.split(/^## /m).find((s) => s.startsWith(title))?.slice(title.length).trim() ?? "";

export function SpecChat({ detail, entries, live, onStop, onAdvance, onApprove, onRevise, onImplement, onAccept, onUnblock }: {
  detail: Detail;
  entries: Entry[];
  live: Live;
  onStop: () => void;
  onAdvance: () => void;
  onApprove: () => void;
  onRevise: (role: string, comment: string) => Promise<void> | void;
  onImplement: () => void;
  onAccept: () => void;
  onUnblock: (role: string, comment: string) => Promise<void> | void;
}) {
  const { view, running } = detail;
  const status = view.summary.status;
  const step = STEPS.indexOf(status === "待审" ? "实施中" : status);
  const blocked = status === "实施中" ? view.tasks.find((t) => t.state === "阻塞") : undefined;
  const [role, setRole] = useState("架构师");
  const [handler, setHandler] = useState("开发");
  const [comment, setComment] = useState("");
  const writing = !running && (blocked !== undefined || (step >= 0 && step <= STEPS.indexOf("待批准")));
  const goal = section(view.requirement.content, "目标");

  const act = (label: string, run: () => void) => <button className="btn primary" onClick={run}>{label}</button>;
  const [say, button]: [string, ReactNode] = status === "待批准" ? ["设计和用例好了。批准后合进主分支，然后拆任务。", act("批准设计和用例", onApprove)]
    : status === "待实施" ? ["任务清单就绪。按依赖顺序逐个做：写测试 → 实现 → 检查通过后合并。", act("开始实施", onImplement)]
    : status === "待审" ? ["改了检查配置，或需求是高风险。看过中间的“改动”页再合并。", act("看过了，合并并继续", onAccept)]
    : status === "实施中" ? (blocked ? [`任务 ${blocked.id} 阻塞了：${blocked.blocked}`, null] : ["从当前任务接着做。", act("继续实施", onImplement)])
    : status === "完成" ? ["全部任务已实现并合进主分支。", null]
    : ["停在这一步，可以接着执行。", act("继续", onAdvance)];

  const send = async () => {
    if (!comment.trim() || !writing) return;
    await (blocked ? onUnblock(handler, comment) : onRevise(role, comment));
    setComment("");
  };

  return (
    <>
      <Stream version={`${status}/${running}/${entries.length}/${live.text.length}/${live.thinking.length}/${view.error}`}>
        {goal && <Bubble from="你"><Md text={goal} compact /></Bubble>}
        {/* 旧需求没有执行记录时，仍给出复核意见 */}
        {entries.length === 0 && view.review && (
          <details className="chat-fold">
            <summary>开发的复核意见</summary>
            <Md text={view.review} compact />
          </details>
        )}
        <Transcript entries={entries} live={live} running={running} />
        {view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
        {!running && view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
        {running ? <Running onStop={onStop} /> : (
          <div className="chat-card">
            <div>{say}</div>
            {button && <div className="studio-actions">{button}</div>}
          </div>
        )}
      </Stream>
      <Composer value={comment} onChange={setComment} onSubmit={send}
        placeholder={blocked ? "写下你的决定和意见" : writing ? "写下要改什么：设计找架构师，用例找测试" : running ? "执行中，结束后可以继续说" : "批准之后这里不能再改设计和用例"}>
        <label className="hint">给
          <select value={blocked ? handler : role} disabled={!writing} onChange={(e) => (blocked ? setHandler : setRole)(e.target.value)} aria-label="交给谁">
            {(blocked ? ["开发", "测试"] : ["架构师", "测试"]).map((r) => <option key={r}>{r}</option>)}
          </select>
        </label>
        <span className="spacer" />
        <button className="btn" disabled={!writing || !comment.trim()} onClick={send}>{blocked ? "交给它处理" : "让它修改"}</button>
      </Composer>
    </>
  );
}

export function VibeChat({ detail, entries, live, onStop, onSend, onAccept, onClose, onConvert }: {
  detail: ChatDetail;
  entries: Entry[];
  live: Live;
  onStop: () => void;
  onSend: (message: string) => Promise<void> | void;
  onAccept: () => void;
  onClose: () => void;
  onConvert: (name: string) => void;
}) {
  const { view, running } = detail;
  const [message, setMessage] = useState("");
  const [name, setName] = useState("");
  const escalated = view.status === "需升级";

  if (!view.ready) {
    return <Stream version="no-gate"><div className="chat-intro hint">这个项目还没接单元测试命令，不能用对话改。先提一个需求，实施时系统会让开发搭好。</div></Stream>;
  }
  const send = async () => {
    if (running || !message.trim()) return;
    await onSend(message);
    setMessage("");
  };
  return (
    <>
      <Stream version={`${view.messages.length}/${running}/${entries.length}/${live.text.length}/${live.thinking.length}/${view.status}`}>
        <div className="chat-intro hint">
          一个开发会话直接改代码、测试和文档，检查通过就合进主分支；改了用例或检查配置时停下给你看。会消耗模型额度。
          {view.protected.length === 0 ? " 还没有登记高风险路径（quality-gates.json 的 protected），现在不会按路径拦截。" : ` 高风险路径：${view.protected.join("、")}。`}
        </div>
        {entries.length === 0
          ? view.messages.map((m, i) => <Bubble key={i} from={m.from === "人" ? "你" : m.from}><Md text={m.text} compact /></Bubble>)
          : <Transcript entries={entries} live={live} running={running} />}
        {running && <Running onStop={onStop} />}
        {!running && view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
        {!running && view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
        {!running && view.status === "待审" && (
          <div className="chat-card">
            <div>{view.reason}</div>
            <div className="studio-actions"><button className="btn primary" onClick={onAccept}>看过了，合并</button></div>
          </div>
        )}
        {!running && escalated && (
          <div className="chat-card">
            <div style={{ whiteSpace: "pre-wrap" }}>不能直接合并。{view.reason}</div>
            <div className="row">
              <input value={name} onChange={(e) => setName(e.target.value)} placeholder="需求名称" aria-label="需求名称" />
              <button className="btn primary" disabled={!name.trim()} onClick={() => onConvert(name)}>转成需求</button>
            </div>
            <div className="hint">转成需求后走设计、用例、批准；这里改过的代码不带过去。</div>
          </div>
        )}
        {!running && view.diff && <Diff text={view.diff} />}
      </Stream>
      <Composer value={message} onChange={setMessage} onSubmit={send} placeholder={escalated ? "这个对话要先转成需求或丢弃" : "说说要改什么"}>
        {view.id && <button className="link" disabled={running} onClick={onClose}>{view.status === "待审" || escalated ? "丢弃并结束" : "结束对话"}</button>}
        <span className="spacer" />
        <button className="btn primary" disabled={running || escalated || !message.trim()} onClick={send}>发给开发</button>
      </Composer>
    </>
  );
}
