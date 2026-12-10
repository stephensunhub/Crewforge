// 用例页：整个项目的用例，按业务功能或按需求看，每条带两层（单元 / 集成）最近一次运行的结果和时间、挂在它下面的 bug。读主分支。
// 三级运行：一条用例、一个需求、全部；每级都分两层各自跑（见 docs/决策记录/测试分单元和集成两层.md）。
// 单元层跑单元门禁的命令；集成层跑 scripts/e2e，像用户一样操作真实的产品（浏览器、桌面应用、模拟器或真实进程）。
// 测试命令是项目自己写的一整条，跑一条也是跑一遍这一层的全部，只记这一条的结果。
import { useEffect, useState } from "react";
import { Md, StateIcon } from "../common";
import type { AiVerdict, CaseGroup, Cases, LastRun, LayerResult, ProjectCase } from "./types";

export type Layer = "unit" | "integration";
export const LAYER_NAME: Record<Layer, string> = { unit: "单元", integration: "集成" };
const LAYER_HINT: Record<Layer, string> = {
  unit: "单元测试：跑单元门禁的命令，不开真实产品",
  integration: "集成测试：跑 scripts/e2e，像用户一样操作真实的产品（浏览器、桌面应用、模拟器或真实进程）",
};

/** 用例的状态图标和颜色：先看声明那一层的运行结果，没有结果时看验证方式。 */
export function caseState(c: { result: string; verify: string }) {
  const icon = c.result === "通过" ? "check-circle" : c.result === "失败" ? "x" : c.verify === "人工" ? "hand" : "bolt";
  const tone = c.result === "通过" ? "done" : c.result === "失败" ? "bad" : c.result === "没有结果" ? "attention" : "";
  const hint = c.result === "没有结果" ? "跑过了，但输出里找不到这条用例的通过或失败（测试没带编号，或测试框架没逐条列出）"
    : c.result ? `上次运行：${c.result}` : c.verify === "人工" ? "人工验证" : "自动验证，还没运行过";
  return { icon, tone, label: `${c.verify}验证 · ${hint}` };
}

/** 一组用例的通过、失败条数（按各自声明的那一层） */
export function tally(items: { result: string }[]) {
  return { passed: items.filter((c) => c.result === "通过").length, failed: items.filter((c) => c.result === "失败").length };
}

/** 左栏“按需求”里一项的前缀（后面是需求编号） */
export const BY_REQUIREMENT = "需求:";

type Scope = { requirement?: string; case?: string };
const when = (at: number) => new Date(at).toLocaleString("zh-CN");

/** 一层的结果：图标加时间；没跑过写“没跑过”。 */
export function LayerCell({ layer, r }: { layer: Layer; r: LayerResult }) {
  const tone = r.result === "通过" ? "done" : r.result === "失败" ? "bad" : r.result === "没有结果" ? "attention" : "";
  const icon = r.result === "通过" ? "check-circle" : r.result === "失败" ? "x" : r.result === "没有结果" ? "alert" : "circle";
  const label = r.at ? `${LAYER_NAME[layer]}：${r.result}（${when(r.at)}）` : `${LAYER_NAME[layer]}：没跑过`;
  return <span className={`nav-state ${tone}`} title={label} style={{ whiteSpace: "nowrap" }}><StateIcon name={icon} label={label} /> {LAYER_NAME[layer]}{r.at ? ` ${new Date(r.at).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" })}` : " 没跑过"}</span>;
}

/** 正在跑的是哪一层（或 AI 测试）、从什么时候开始；没在跑是 null。共用一个“正在执行”，同时只跑一个。 */
export type Running = { layer: Layer | "ai"; since: number } | null;

/** 从 since 起过了多少秒，每秒刷新。 */
export function Elapsed({ since }: { since: number }) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return <>{Math.max(0, Math.round((now - since) / 1000))} 秒</>;
}

/** 按钮上这一层的状态图标：正在跑转圈，跑过的按概况，没跑过是播放。 */
export function LayerStatus({ layer, running, last }: { layer: Layer; running: Running; last?: LastRun }) {
  if (running && running.layer !== layer) return <StateIcon name={last ? (last.ok ? "check-circle" : "alert") : "play"} label={last ? `上次（${when(last.at)}）：${last.summary}` : `跑${LAYER_NAME[layer]}测试`} />;
  if (running?.layer === layer) return <><StateIcon name="spinner" label={`正在跑${LAYER_NAME[layer]}测试`} spin /> <Elapsed since={running.since} /></>;
  if (!last) return <StateIcon name="play" label={`跑${LAYER_NAME[layer]}测试（还没跑过）`} />;
  return <StateIcon name={last.ok ? "check-circle" : "alert"} label={`上次（${when(last.at)}）：${last.summary}`} />;
}

/** AI 测试的判断：图标加时间，悬停看现象。 */
function AiCell({ v }: { v: AiVerdict }) {
  if (!v.at) return <span className="hint">没测过</span>;
  const tone = v.result === "通过" ? "done" : v.result === "失败" ? "bad" : "attention";
  const icon = v.result === "通过" ? "check-circle" : v.result === "失败" ? "x" : "alert";
  const label = `AI：${v.result}（${when(v.at)}，只作参考）${v.note ? `：${v.note}` : ""}`;
  return <span className={`nav-state ${tone}`} title={label}><StateIcon name={icon} label={label} /> {v.result}</span>;
}

/** 两个按钮：跑单元、跑集成。 */
function RunButtons({ running, lastRuns, onRun, what }: { running: Running; lastRuns: LastRun[]; onRun: (layer: Layer) => void; what: string }) {
  return <>
    {(["unit", "integration"] as Layer[]).map((layer) => {
      const last = lastRuns.find((r) => r.layer === layer);
      return (
        <button key={layer} className={`btn ${layer === "unit" ? "primary" : ""}`} disabled={!!running} onClick={() => onRun(layer)}
          title={`${LAYER_HINT[layer]}。记下${what}的结果（不改文件）${last ? `。上次（${when(last.at)}）：${last.summary}` : ""}`}>
          <LayerStatus layer={layer} running={running} last={last} /> {what}：跑{LAYER_NAME[layer]}
        </button>
      );
    })}
  </>;
}

/** group：空是全部；业务功能名；或 BY_REQUIREMENT + 需求编号。 */
export function CasesPage({ cases, group, running, onRun }: { cases: Cases; group: string; running: Running; onRun: (layer: Layer | "ai", scope?: Scope) => void }) {
  const requirement = group.startsWith(BY_REQUIREMENT) ? group.slice(BY_REQUIREMENT.length) : "";
  const named = cases.requirements.find((r) => r.id === requirement);
  // 按需求看时，各业务功能里只留属于这个需求的用例
  const shown = requirement
    ? cases.groups.map((g) => ({ ...g, items: g.items.filter((c) => c.requirements.includes(requirement)) })).filter((g) => g.items.length > 0)
    : group ? cases.groups.filter((g) => g.name === group) : cases.groups;
  const all = shown.flatMap((g) => g.items);
  const { passed, failed } = tally(all);
  const auto = all.filter((c) => c.verify === "自动");
  const count = (kind: string) => auto.filter((c) => c.kind === kind).length;
  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>{requirement ? `需求 ${requirement} ${named?.name ?? ""}` : group || "全部用例"}</b>
          <span className="hint">
            共 {all.length} 条，自动 {auto.length} 条（单元 {count("单元")}，集成 {count("集成")}）；按声明的那一层：通过 {passed}，失败 {failed}
            {cases.run_at ? ` · 最近一次运行 ${when(cases.run_at)}` : " · 还没运行过"}
          </span>
        </div>
        <div className="studio-actions">
          {requirement
            ? <RunButtons running={running} lastRuns={cases.last_runs} onRun={(layer) => onRun(layer, { requirement })} what="这个需求" />
            : <RunButtons running={running} lastRuns={cases.last_runs} onRun={(layer) => onRun(layer)} what="全部" />}
          <button className="btn" disabled={!!running} onClick={() => onRun("ai", requirement ? { requirement } : undefined)}
            title={`把${requirement ? "这个需求" : "全部"}的用例交给测试角色，由 AI 像用户一样操作产品、跑单元测试来判断（只作参考，要花额度；命令第一次会问你）${cases.ai_last ? `。上次（${when(cases.ai_last.at)}）：${cases.ai_last.summary}` : ""}`}>
            {running?.layer === "ai" ? <><StateIcon name="spinner" label="AI 正在测" spin /> <Elapsed since={running.since} /></> : <StateIcon name="bot" label="让 AI 测" />} {requirement ? "这个需求" : "全部"}：让 AI 测
          </button>
        </div>
      </div>
      <div className="center-body">
        {cases.error && <div className="note bad">用例格式有误，读不出来：{cases.error}</div>}
        {running && running.layer === "ai" && <div className="note">AI 正在测，已用 <Elapsed since={running.since} />。它要启动产品、逐条操作，可能要几分钟；它第一次执行某条命令时会来问你（“待你处理”），可以选“以后都允许”。</div>}
        {running && running.layer !== "ai" && <div className="note">正在跑{LAYER_NAME[running.layer]}测试，已用 <Elapsed since={running.since} />。{running.layer === "integration" ? "集成测试要启动真实的产品（这个项目是浏览器），通常要一两分钟。" : ""}跑完这里会显示结果。</div>}
        {!running && cases.ai_last && (
          <div className={`note ${cases.ai_last.ok ? "" : "warn"}`}>AI 测试（{when(cases.ai_last.at)}，只作参考）：{cases.ai_last.summary}{cases.ai_last.cost_usd != null ? `，约 $${cases.ai_last.cost_usd.toFixed(2)}` : ""}</div>
        )}
        {!running && cases.last_runs.length > 0 && (
          <div className="hint">最近一次：{cases.last_runs.map((r) => `${LAYER_NAME[r.layer as Layer]}（${when(r.at)}）${r.summary}`).join("；")}</div>
        )}
        {cases.run_errors.map((e) => <div key={e} className="note warn" style={{ whiteSpace: "pre-wrap" }}>{e}</div>)}
        {!cases.error && all.length === 0 && <div className="hint">主分支上还没有用例。需求走完设计、写好用例并批准后，用例会合进主分支，这里就能看到。</div>}
        {shown.map((g) => <Group key={g.name} group={g} titled={!group || !!requirement} running={running} onRun={(layer, id) => onRun(layer, { case: id })} />)}
        <div className="hint">
          单元测试跑单元门禁的命令；集成测试跑 scripts/e2e，像用户一样操作真实的产品。每条用例的图标看它声明的那一层。
          这里读主分支；还没批准的用例在对应的需求里看，结果也分开记。测试命令是项目自己写的一整条，单条运行也要跑一遍这一层的全部（耗时一样），只记这一条的结果。
        </div>
      </div>
    </>
  );
}

function Group({ group, titled, running, onRun }: { group: CaseGroup; titled: boolean; running: Running; onRun: (layer: Layer | "ai", id: string) => void }) {
  const [open, setOpen] = useState("");
  const { passed, failed } = tally(group.items);
  return (
    <section className="case-group">
      {titled && <h3>{group.name} <span className="hint">{group.items.length} 条 · 通过 {passed}，失败 {failed} · {group.path}</span></h3>}
      {!titled && <div className="hint">{group.path}</div>}
      <table className="md-table case-table">
        <thead><tr><th></th><th>编号</th><th>规则</th><th>声明</th><th>需求</th><th>bug</th><th>单元</th><th>集成</th><th title="AI 测试的判断，只作参考">AI</th></tr></thead>
        <tbody>
          {group.items.map((c: ProjectCase) => {
            const s = caseState(c);
            const run = (layer: Layer) => c.verify === "自动" && (
              <button className="link" disabled={!!running} onClick={(e) => { e.stopPropagation(); onRun(layer, c.id); }} title={`${LAYER_HINT[layer]}。要跑一遍这一层的全部测试，只记这一条的结果`} aria-label={`跑 ${c.id} 的${LAYER_NAME[layer]}测试`}><StateIcon name="play" /></button>
            );
            return [
              <tr key={c.id} className="clickable" onClick={() => setOpen(open === c.id ? "" : c.id)} title="点开看规则正文">
                <td><span className={`nav-state ${s.tone}`}><StateIcon name={s.icon} label={s.label} /></span></td>
                <td style={{ whiteSpace: "nowrap" }}>{c.id}</td>
                <td>{c.title}</td>
                <td style={{ whiteSpace: "nowrap" }}>{c.kind} · {c.verify}</td>
                <td>{c.requirements.join("、")}</td>
                <td>{c.bugs.map((b) => <span key={b.id} className="badge" title={b.name}>{b.id} {b.status}</span>)}</td>
                {(["unit", "integration"] as Layer[]).map((layer) => (
                  <td key={layer} style={{ whiteSpace: "nowrap" }}>{c.verify === "人工" ? <span className="hint">人工验证</span> : <>{run(layer)} <LayerCell layer={layer} r={c[layer]} /></>}</td>
                ))}
                <td style={{ whiteSpace: "nowrap" }}>
                  <button className="link" disabled={!!running} onClick={(e) => { e.stopPropagation(); onRun("ai", c.id); }} title="让 AI 测这一条（只作参考，要花额度）" aria-label={`让 AI 测 ${c.id}`}><StateIcon name="bot" /></button>{" "}
                  <AiCell v={c.ai} />
                </td>
              </tr>,
              open === c.id && <tr key={`${c.id}-body`}><td colSpan={9}><Md text={c.body} compact />{c.ai.note && <div className="hint">AI 看到的（{when(c.ai.at)}）：{c.ai.note}</div>}</td></tr>,
            ];
          })}
        </tbody>
      </table>
    </section>
  );
}
