// 测试跑到哪了：跑着的时候每两秒取一次，说明在跑哪个模块、跑完多少条、上次用了多久。
import { createContext, useContext, useEffect, useState } from "react";
import { api } from "./api";
import { duration } from "./Transcript";
import type { Progress } from "./types";

/** 当前项目；取进度要用 */
export const ProjectId = createContext("");

/** 这么久没有新输出就说出来，好判断是不是卡住了 */
const QUIET_MS = 30_000;

/** `thread`：正在跑的是哪个需求，或单元测试页、用例页的编号。 */
export function TestProgress({ thread }: { thread: string }) {
  const projectId = useContext(ProjectId);
  const [p, setP] = useState<Progress | null>(null);
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    let gone = false;
    const load = () => api.progress(projectId).then((all) => { if (!gone) { setP(all[thread] ?? null); setNow(Date.now()); } }, () => { /* 只是看进度，取不到下次再取 */ });
    load();
    const timer = window.setInterval(load, 2000);
    return () => { gone = true; window.clearInterval(timer); };
  }, [projectId, thread]);
  if (!p) return null;
  return <ProgressView p={p} now={now} />;
}

export function ProgressView({ p, now }: { p: Progress; now: number }) {
  const total = p.expected >= p.done && p.expected > 0 ? p.expected : p.last && p.last.done > 0 && p.done <= p.last.done ? p.last.done : 0;
  const where = [p.phase, p.module, p.current].filter(Boolean).join(" › ");
  const quiet = now - p.heard;
  return (
    <div className="test-progress">
      {total > 0 && <div className="bar" role="progressbar" aria-label="测试进度" aria-valuemin={0} aria-valuemax={total} aria-valuenow={p.done}><i style={{ width: `${(p.done / total) * 100}%` }} /></div>}
      <div>
        <b>{p.done > 0 ? `已跑完 ${p.done.toLocaleString()} 条` : p.lines > 0 ? "还没有测试跑完" : "还没有输出"}</b>
        {total > 0 && `，${p.expected > 0 ? "" : "上次"}共 ${total.toLocaleString()} 条`}
        {p.failed > 0 && <b className="bad">，失败 {p.failed} 条</b>}
        <span className="hint">　已用 {duration(now - p.started)}{p.last && `，上次用了 ${duration(p.last.ms)}`}</span>
      </div>
      {where && <div className="hint where" title={where}>正在跑：{where}</div>}
      {p.done === 0 && p.lines > 0 && <div className="hint">已有 {p.lines.toLocaleString()} 行输出（多半在编译或装依赖）</div>}
      {quiet > QUIET_MS && <div className="hint">{duration(quiet)}没有新输出。有的步骤做完才一起输出。</div>}
    </div>
  );
}
