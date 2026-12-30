// 会话页：项目里所有 agent 会话（需求、任务、对话、架构会话里的每一个），活跃的在最上面，能跳到关联的需求。
import { StateIcon } from "../common";
import { useLayoutEffect, useRef } from "react";
import { PurposeIcon, Transcript } from "./Transcript";
import type { AgentSession, Entry, Live } from "./types";

export const ago = (at: number) => {
  const s = Math.max(0, Math.round((Date.now() - at) / 1000));
  if (s < 60) return "刚刚";
  if (s < 3600) return `${Math.floor(s / 60)} 分钟前`;
  if (s < 86400) return `${Math.floor(s / 3600)} 小时前`;
  return `${Math.floor(s / 86400)} 天前`;
};
const money = (usd: number) => (usd > 0 ? `$${usd.toFixed(2)}` : "");

/** 这个会话做过哪些事（去重，按出现顺序）。 */
const purposes = (s: AgentSession) => [...new Set(s.runs.map((r) => r.purpose))].map((p) => <PurposeIcon key={p} purpose={p} />);

/** 会话的名字：它在做什么。 */
export function sessionTitle(s: AgentSession): string {
  if (s.kind === "架构") return "架构会话（项目唯一）";
  if (s.kind === "AI 测试") return "AI 集成测试";
  if (s.kind === "整理") return "只读判断";
  if (s.kind === "导入") return "导入项目";
  if (s.kind === "准备") return "旧的“项目准备”（已取消）";
  if (s.kind === "对话") return `对话 ${s.target}${s.bug ? ` · 修 ${s.bug}` : ""}`;
  const name = s.requirement_name ? ` ${s.requirement_name}` : "";
  return s.kind === "任务" ? `任务 ${s.target}${name}` : `需求 ${s.requirement}${name}`;
}

/** 这个会话是哪种模式：对话是 Vibe，需求和任务是 Spec；架构会话和旧的另算 */
function ModeTag({ kind }: { kind: string }) {
  const [icon, name] = kind === "对话" ? ["bolt", "Vibe"] : kind === "架构" ? ["arch", "架构"] : kind === "需求" || kind === "任务" ? ["spec", "Spec"] : kind === "AI 测试" ? ["flask", "测试"] : ["doc", "其他"];
  return <span className={`badge mode-tag mode-${name === "Vibe" ? "vibe" : name === "Spec" ? "spec" : "other"}`}><StateIcon name={icon} /> {name}</span>;
}

/** 左边的列表。 */
export function SessionList({ sessions, picked, onPick }: { sessions: AgentSession[]; picked: string; onPick: (id: string) => void }) {
  if (sessions.length === 0) return <div className="hint nav-empty">还没有会话。角色第一次执行时会出现在这里。</div>;
  const row = (s: AgentSession) => (
    <button key={s.id} className={`nav-item ses-row ${picked === s.id ? "on" : ""}`} onClick={() => onPick(s.id)} title={s.id}>
      <span className={`ses-dot ${s.active ? "live" : ""}`} aria-label={s.active ? "活跃" : "空闲"} />
      <span className="ses-main">
        <span className="scope-name"><b className={`who ${s.role}`}>{s.role_name}</b> {sessionTitle(s)}</span>
        <span className="hint"><ModeTag kind={s.kind} /> {purposes(s)}</span>
        <span className="hint">{s.active ? <StateIcon name="spinner" label="执行中" spin /> : ago(s.last_at)}{s.changed.length > 0 ? <> · <StateIcon name="pencil" label={`改了 ${s.changed.length} 个文件`} />{s.changed.length}</> : s.read_only ? <> · <StateIcon name="lock" label="只读" /></> : ""}{money(s.cost_usd) && ` · ${money(s.cost_usd)}`}</span>
      </span>
    </button>
  );
  const active = sessions.filter((s) => s.active);
  const rest = sessions.filter((s) => !s.active);
  return (
    <>
      {active.length > 0 && <details className="nav-group" open><summary><StateIcon name="bolt" label="活跃" /><span className="nav-state done">{active.length}</span></summary>{active.map(row)}</details>}
      <details className="nav-group" open><summary>{active.length > 0 ? "其他会话" : "全部会话"}<span className="nav-state">{rest.length}</span></summary>{rest.map(row)}</details>
    </>
  );
}

/** 对话窗口：选中的会话说过的话（只看，要接着说点右上角的按钮）；会话号、每一轮执行这些收在上面，点开看。entries 是 null 表示还在读。 */
export function SessionPage({ session, entries, live, onJump, onResume }: { session: AgentSession | undefined; entries: Entry[] | null; live: Live; onJump: (s: AgentSession) => void; /** 接着某个对话聊 */ onResume: (chat: string) => void }) {
  // 打开时停在最新的一句；正在执行时，人没往上翻就跟着往下走
  const body = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  useLayoutEffect(() => {
    if (follow.current && body.current) body.current.scrollTop = body.current.scrollHeight;
  }, [entries?.length, live.text.length, live.thinking.length]);
  if (!session) return <div className="placeholder"><h2>选一个会话</h2><div className="hint">左边是项目里所有 agent 会话，活跃的在最上面。</div></div>;
  const jump = session.kind === "架构" ? "去总体设计" : session.kind === "对话" ? "继续这个对话" : session.requirement ? "去流程会话" : "";
  const runs = [...session.runs].reverse();
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b><ModeTag kind={session.kind} /> {session.role_name} · {sessionTitle(session)}</b><span className="hint">{session.active ? "正在执行" : `最近活动 ${ago(session.last_at)}`}</span></div>
        {jump && <div className="studio-actions"><button className="btn primary" onClick={() => (session.kind === "对话" ? onResume(session.target) : onJump(session))} title={jump} aria-label={jump}><StateIcon name="next" /> {jump}</button></div>}
      </div>
      <div className="center-body" ref={body} onScroll={(e) => { const el = e.currentTarget; follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40; }}>
        <details className="chat-fold">
        <summary>会话信息和每一轮（{session.runs.length} 轮）</summary>
        <table className="md-table">
          <tbody>
            <tr><td title="会话号"><StateIcon name="tag" label="会话号" /></td><td><code>{session.id}</code></td></tr>
            <tr><td title="引擎"><StateIcon name="gear" label="引擎" /></td><td>{session.engine}{session.model && ` · ${session.model}`}{session.read_only && <> · <StateIcon name="lock" label="只读" /></>}</td></tr>
            {session.kind === "准备" && <tr><td title="说明"><StateIcon name="doc" label="说明" /></td><td>这是已经取消的旧“项目准备”功能留下的会话，不对应任何需求。现在选型和总体架构都在“总体设计”里的架构会话中做。</td></tr>}
            {session.requirement && <tr><td title="关联的需求"><StateIcon name="spec" label="关联的需求" /></td><td>{session.requirement} {session.requirement_name}（{session.requirement_status || "状态未知"}）</td></tr>}
            <tr><td title="执行了"><StateIcon name="refresh" label="执行了" /></td><td>{session.runs.length} 轮{money(session.cost_usd) && ` · 费用约 ${money(session.cost_usd)}`}</td></tr>
            <tr><td title="改过的文件"><StateIcon name="pencil" label="改过的文件" /></td><td>{session.changed.length === 0 ? "没有改过文件" : session.changed.join("、")}</td></tr>
            {session.engine === "claude" && <tr><td title="在终端里接着说"><StateIcon name="terminal" label="在终端里接着说" /></td><td><code>claude --resume {session.id}</code>（要先进到这个会话的工作区；需求里的“接管”按钮会自动做）</td></tr>}
          </tbody>
        </table>
        <h3 className="ses-h">每一轮</h3>
        <ol className="ses-runs">
          {runs.map((r, i) => (
            <li key={`${r.at}-${i}`}>
              <div><b><PurposeIcon purpose={r.purpose} /></b> <span className="hint">{ago(r.at)}{r.resumed ? <> · <StateIcon name="refresh" label="续用会话" /></> : <> · <StateIcon name="plus" label="新会话" /></>}{r.duration_ms > 0 && ` · ${Math.round(r.duration_ms / 1000)} s`}{money(r.cost_usd) && ` · ${money(r.cost_usd)}`}</span>
                {!r.finished ? <span className="nav-state attention"> <StateIcon name="alert" label="没有结束" /></span> : r.failed ? <span className="nav-state bad"> <StateIcon name="x" label="失败" /></span> : <span className="nav-state done"> <StateIcon name="check-circle" label="完成" /></span>}</div>
              {r.instruction && <div className="hint">{r.instruction}</div>}
              {r.failed && r.error && <div className="note bad">{r.error}</div>}
              {r.changed.length > 0 && <div className="hint">改了：{r.changed.join("、")}</div>}
            </li>
          ))}
        </ol>
        </details>
        {entries === null ? <div className="hint"><StateIcon name="spinner" label="加载中" spin /></div>
          : entries.length === 0 && !session.active ? <div className="hint">这个会话没有留下对话内容。</div>
          : <Transcript entries={entries} live={live} running={session.active} />}
      </div>
    </>
  );
}
