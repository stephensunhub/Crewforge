// 中间栏：需求（按阶段分页签，操作固定在底部）和对话（消息流加输入框）。
import { useState, type ReactNode } from "react";
import { Md } from "../common";
import { MindMap, ViewToggle } from "./Docs";
import type { ChatDetail, Detail, Doc, MapNode } from "./types";

export const STEPS = ["设计", "复核", "用例", "待批准", "拆任务", "待实施", "实施中", "完成"];
export const STEP_LABEL: Record<string, string> = { 设计: "需求与设计", 复核: "开发复核", 用例: "写用例", 待批准: "你批准", 拆任务: "拆任务", 待实施: "任务就绪", 实施中: "实施", 待审: "等你看改动", 完成: "完成" };

type Tab = "需求" | "设计" | "复核意见" | "用例" | "任务" | "改动";
const TABS: Tab[] = ["需求", "设计", "复核意见", "用例", "任务", "改动"];

export function Diff({ text }: { text: string }) {
  return <pre className="diff">{text.split("\n").map((line, i) => <div key={i} className={line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : line.startsWith("@@") ? "hunk" : ""}>{line || " "}</div>)}</pre>;
}

export function RequirementView({ detail, onAdvance, onApprove, onRevise, onImplement, onAccept, onUnblock }: {
  detail: Detail;
  onAdvance: () => void;
  onApprove: () => void;
  onRevise: (role: string, comment: string) => Promise<void> | void;
  onImplement: () => void;
  onAccept: () => void;
  onUnblock: (role: string, comment: string) => Promise<void> | void;
}) {
  const { view, maps, running, activity } = detail;
  const status = view.summary.status;
  const step = STEPS.indexOf(status === "待审" ? "实施中" : status);
  const blocked = status === "实施中" ? view.tasks.find((t) => t.state === "阻塞") : undefined;
  const [tab, setTab] = useState<Tab>("需求");
  const [mode, setMode] = useState<"text" | "map">("text");
  const [role, setRole] = useState("架构师");
  const [handler, setHandler] = useState("开发");
  const [comment, setComment] = useState("");
  const beforeApproval = step >= 0 && step <= STEPS.indexOf("待批准");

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

  const primary = (label: string, run: () => void) => <button className="btn primary" onClick={run}>{label}</button>;
  const action: [string, ReactNode] = running ? [`执行中…${activity.length > 0 ? ` ${activity[activity.length - 1].slice(0, 60)}` : ""}`, null]
    : status === "待批准" ? ["批准后设计和用例合进主分支，然后拆任务。先看一下“复核意见”。", primary("批准设计和用例", onApprove)]
    : status === "待实施" ? ["按依赖顺序逐个任务：写测试 → 实现 → 检查通过后合并。会消耗模型额度。", primary("开始实施", onImplement)]
    : status === "待审" ? ["检查配置有变化或需求是高风险，看过“改动”页再合并。", primary("看过了，合并并继续", onAccept)]
    : status === "实施中" ? (blocked ? [`任务 ${blocked.id} 阻塞了，写下你的决定。`, null] : ["从当前任务接着做。", primary("继续实施", onImplement)])
    : status === "完成" ? ["全部任务已实现并合进主分支。", null]
    : ["从当前这一步接着执行。", primary("继续", onAdvance)];
  const writing = !running && (blocked !== undefined || beforeApproval);

  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>{view.summary.id} {view.summary.name}</b><span className="hint">{view.summary.level} · 分支 {view.branch}</span></div>
        {list && <ViewToggle mode={mode} onChange={setMode} />}
      </div>
      <div className="tabbar">
        {TABS.map((t) => <button key={t} className={`tab ${t === tab ? "on" : ""}`} onClick={() => setTab(t)}>{t}</button>)}
      </div>
      <div className={`center-body ${list && mode === "map" ? "fill" : ""}`}>{body}</div>
      <div className="dock">
        {view.error && !running && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
        {writing && (
          <textarea value={comment} onChange={(e) => setComment(e.target.value)} placeholder={blocked ? "你的决定和意见" : "写下要改什么：设计找架构师，用例找测试"} />
        )}
        <div className="dock-row">
          {writing && (
            <label className="hint">给
              <select value={blocked ? handler : role} onChange={(e) => (blocked ? setHandler : setRole)(e.target.value)} aria-label="交给谁">
                {(blocked ? ["开发", "测试"] : ["架构师", "测试"]).map((r) => <option key={r}>{r}</option>)}
              </select>
            </label>
          )}
          <span className={running ? "status run" : "hint"}>{action[0]}</span>
          <span className="dock-buttons">
            {writing && (
              <button className={`btn ${blocked ? "primary" : ""}`} disabled={!comment.trim()} onClick={async () => { await (blocked ? onUnblock(handler, comment) : onRevise(role, comment)); setComment(""); }}>
                {blocked ? "交给它处理" : "让它修改"}
              </button>
            )}
            {action[1]}
          </span>
        </div>
      </div>
    </>
  );
}

export function ChatView({ detail, onSend, onAccept, onClose, onConvert }: {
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
  const head = (
    <div className="center-head">
      <div className="center-title"><b>对话</b><span className="hint">小改动直接说，检查通过就合进主分支</span></div>
      {view.id && !running && <button className="btn" onClick={onClose}>{view.status === "待审" || escalated ? "丢弃并结束" : "结束对话"}</button>}
    </div>
  );

  if (!view.ready) {
    return <>{head}<div className="center-body"><div className="hint">这个项目还没接单元测试命令，不能用对话改。先提一个需求，实施时系统会让开发搭好。</div></div></>;
  }
  return (
    <>
      {head}
      <div className="center-body chat">
        <div className="hint">
          一个开发会话直接改代码、测试和文档；改了用例或检查配置时停下给你看。会消耗模型额度。
          {view.protected.length === 0 ? " 还没有登记高风险路径（quality-gates.json 的 protected），现在不会按路径拦截。" : ` 高风险路径：${view.protected.join("、")}。`}
        </div>
        {view.messages.map((m, i) => (
          <div key={i} className={`studio-message ${m.from === "人" ? "me" : ""}`}>
            <div className="hint">{m.from === "人" ? "你" : m.from}</div>
            <Md text={m.text} compact />
          </div>
        ))}
        {!running && view.waivers.map((w) => <div key={w} className="note warn">{w}</div>)}
        {!running && view.diff && <Diff text={view.diff} />}
      </div>
      <div className="dock">
        {running && <span className="status run">执行中…{activity.length > 0 && ` ${activity[activity.length - 1].slice(0, 80)}`}</span>}
        {!running && view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{view.error}</div>}
        {!running && view.status === "待审" && (
          <div className="dock-row"><span className="note warn">{view.reason}</span><span className="dock-buttons"><button className="btn primary" onClick={onAccept}>看过了，合并</button></span></div>
        )}
        {escalated ? (!running && <>
          <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>不能直接合并。{view.reason}</div>
          <div className="row">
            <input value={name} onChange={(e) => setName(e.target.value)} placeholder="需求名称" aria-label="需求名称" />
            <button className="btn primary" disabled={!name.trim()} onClick={() => onConvert(name)}>转成需求</button>
          </div>
          <div className="hint">转成需求后会开始执行设计、复核、用例，然后等你批准；这里改过的代码不带过去。</div>
        </>) : (
          <div className="row">
            <textarea value={message} onChange={(e) => setMessage(e.target.value)} placeholder="说说要改什么" />
            <button className="btn primary" disabled={running || !message.trim()} onClick={async () => { await onSend(message); setMessage(""); }}>发给开发</button>
          </div>
        )}
      </div>
    </>
  );
}
