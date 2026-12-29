// 业务用例页：产品该有什么表现，按业务功能折叠，能按需求筛选、能搜。每条只显示一个结论和挂在它下面的 bug。读主分支。
// 声明成“集成”的由 AI 像用户一样操作真实的产品来测，和用例不一致就提 bug（见 docs/决策记录/集成测试只由AI驱动.md）。
// 声明成“单元”的由带编号的测试代码验证，跑整套单元测试时顺带记下结果；跑单元测试只在“单元测试”页（UnitTests.tsx）。
import { ifConfirmed } from "../confirm";
import { useEffect, useState } from "react";
import { Md, StateIcon } from "../common";
import { ManifestCard, NewTarget, StartDialog, type AiScope } from "./Integration";
import { OutcomeBar, OutcomeFilter, type Outcome } from "./Outcomes";
import { Checks, duration } from "./Transcript";
import type { AiPreview, BugItem, Cases, LegacyCases, ProjectCase } from "./types";

/** unit：单元测试（程序跑）；ai：集成测试（AI 跑） */
export type Layer = "unit" | "ai";
const AI_HINT = "集成测试：AI 像用户一样操作真实的产品逐条测（浏览器、桌面应用、模拟器或命令行），和用例不一致就提 bug。要花额度，自动模式，不用你审批";

/** 用例的状态图标和颜色：先看结论（单元用例看单元测试，集成用例看 AI），没有结果时看验证方式。 */
export function caseState(c: { result: string; verify: string }) {
  const icon = c.result === "通过" ? "check-circle" : c.result === "失败" ? "x" : c.verify === "人工" ? "hand" : "bolt";
  const tone = c.result === "通过" ? "done" : c.result === "失败" ? "bad" : c.result === "没有结果" || c.result === "判断不了" ? "attention" : "";
  const hint = c.result === "没有结果" ? "跑过了，但输出里找不到这条用例的通过或失败（测试没带编号，或测试框架没逐条列出）"
    : c.result === "判断不了" ? "AI 判断不了，要人看"
    : c.result ? `上次运行：${c.result}` : c.verify === "人工" ? "人工验证" : "自动验证，还没运行过";
  return { icon, tone, label: `${c.verify}验证 · ${hint}` };
}

/** 一组用例的通过、失败条数（按各自的结论） */
export function tally(items: { result: string }[]) {
  return { passed: items.filter((c) => c.result === "通过").length, failed: items.filter((c) => c.result === "失败").length };
}

const when = (at: number) => new Date(at).toLocaleString("zh-CN");
const short = (at: number) => new Date(at).toLocaleString("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });

/** 正在跑的是单元还是集成测试、从什么时候开始；没在跑是 null。共用一个“正在执行”，同时只跑一个。 */
export type Running = { layer: Layer; since: number } | null;

/** 从 since 起过了多少秒，每秒刷新。 */
export function Elapsed({ since }: { since: number }) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return <>{duration(now - since)}</>;
}

/** 一条用例算哪一类 */
const KINDS: Omit<Outcome, "n">[] = [
  { key: "失败", label: "没通过", tone: "bad" },
  { key: "判断不了", label: "要你看", tone: "attention" },
  { key: "通过", label: "通过", tone: "done" },
  { key: "", label: "没测过", tone: "idle" },
];
const kindOf = (c: { result: string }) => (c.result === "失败" || c.result === "通过" || c.result === "" ? c.result : "判断不了");
const NEVER = "没测过";
/** 筛选用的键：空字符串留给“全部” */
const outcomes = (items: { result: string }[]): Outcome[] => KINDS.map((k) => ({ ...k, key: k.key || NEVER, n: items.filter((c) => kindOf(c) === k.key).length }));

export function CasesPage({ cases, env, onEnv, running, drafting, onPreview, onConfirm, onRemove, onRun, onAccept, onDraft, onEnable, onStop, onOpenUnit, onMigrate, onOpenRequirement, onBrowser }: {
  cases: Cases; /** 看哪个环境的结果、在哪测；本机是空 */ env: string; onEnv: (env: string) => void; onConfirm: (env: string) => Promise<unknown>; onRemove: (env: string) => void; running: Running; /** 架构师或测试正在整理清单 */ drafting: boolean;
  onPreview: (scope: AiScope, left: boolean, env: string) => Promise<AiPreview>; onRun: (scope: AiScope, left: boolean, first: boolean) => void;
  /** 你看过了，这条算通过 */ onAccept: (id: string) => void; onDraft: (env: string, comment: string) => void; onEnable: () => void; onStop: () => void; onOpenUnit: () => void;
  /** 在浏览器里打开要登录的网页 */ onBrowser: (url: string) => void; /** 预填一个迁移需求 */ onMigrate: (doc: LegacyCases) => void; onOpenRequirement: (id: string) => void;
}) {
  const [requirement, setRequirement] = useState("");
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState("");
  /** 正在确认要不要开测的范围 */
  const [asking, setAsking] = useState<AiScope | null>(null);
  const [creating, setCreating] = useState(false);
  /** 点开看正文的那一条 */
  const [picked, setPicked] = useState("");
  const [toggled, setToggled] = useState<Record<string, boolean>>({});
  const word = query.trim().toLowerCase();
  const total = cases.groups.flatMap((g) => g.items);
  const matched = cases.groups.map((g) => ({ ...g, items: g.items.filter((c) => (!requirement || c.requirements.includes(requirement)) && (!word || `${c.id} ${c.title}`.toLowerCase().includes(word))) }));
  const all = matched.flatMap((g) => g.items);
  const shown = matched.map((g) => ({ ...g, items: g.items.filter((c) => !kind || (kindOf(c) || NEVER) === kind) })).filter((g) => g.items.length > 0);
  // 没通过的不用找：没筛选时直接列在最上面
  const failed = kind ? [] : all.filter((c) => c.result === "失败");
  // 当时因为没有用例可跑而没跑成的：现在有了就过时了
  const last = cases.ai_last && !/没有要测的用例/.test(cases.ai_last.summary) ? cases.ai_last : null;
  const inScope = total.filter((c) => !requirement || c.requirements.includes(requirement));
  const ready = env ? cases.integration.targets.some((t) => t.name === env) : cases.integration.ready;
  // 本机没有清单、别的环境有：切过去就能测
  const unready = ready ? "" : env || !cases.integration.targets.length ? "先整理集成测试清单" : "本机没有清单，先在右上角换环境";
  const none = inScope.some((c) => c.kind === "集成" && c.verify === "自动") ? unready : "这里没有要 AI 测的用例";
  const busy = running?.layer === "unit" ? "正在跑单元测试，等它结束" : running ? "正在跑集成测试" : "";
  const table = { busy: busy || unready, picked, onPick: setPicked, onAccept, onRun: (id: string) => setAsking({ case: id }), onOpenUnit };
  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>业务用例</b>
          <span className="hint">{all.length === total.length ? `${all.length} 条` : `${all.length} / ${total.length} 条`}</span>
        </div>
        <div className="studio-actions">
          {total.length > 0 && <input value={query} onChange={(e) => setQuery(e.target.value)} placeholder="搜编号或规则" aria-label="搜编号或规则" />}
          {cases.requirements.length > 0 && (
            <select value={requirement} onChange={(e) => setRequirement(e.target.value)} aria-label="按需求筛选">
              <option value="">全部需求</option>
              {cases.requirements.map((r) => <option key={r.id} value={r.id}>{r.id} {r.name}</option>)}
            </select>
          )}
          {total.some((c) => c.kind === "集成") && <select value={env} onChange={(e) => e.target.value === "+" ? setCreating(true) : onEnv(e.target.value)} aria-label="测试环境" title="在哪个环境测，下面看的是它的结果">
            <option value="">环境：本机</option>
            {cases.integration.targets.map((t) => <option key={t.name} value={t.name}>环境：{t.name}</option>)}
            <option value="+">＋ 新建环境…</option>
          </select>}
          {env && <button className="btn" disabled={!!busy} title={`删掉环境“${env}”的清单`} onClick={() => void ifConfirmed(`删掉测试环境“${env}”？\n\n删的是它的清单（会提交），测过的结果和 bug 留着。`, () => { onRemove(env); onEnv(""); })}><StateIcon name="x" /> 删掉环境</button>}
          <button className="btn primary" disabled={!!busy || !!none} onClick={() => setAsking(requirement ? { requirement } : {})} title={busy || none || AI_HINT}>
            <StateIcon name="bot" /> {requirement ? "让 AI 测这个需求" : "让 AI 测全部"}
          </button>
        </div>
      </div>
      <div className="center-body">
        {cases.error && <div className="note bad">用例格式有误，读不出来：{cases.error}</div>}
        {running?.layer === "ai" && <div className="note">AI 正在测{cases.ai_batch && <b>{cases.ai_batch}</b>}，已用 <Elapsed since={running.since} />。测完一批就能看到这一批的结果。自动模式：不用你审批，危险操作（推送、提权等）会被直接拦下。和用例不一致的会提成 bug。<button className="btn danger" style={{ marginLeft: 8 }} onClick={onStop} title="停止 AI 测试：正在测的这一批不记，前面测完的都在" aria-label="停止 AI 测试"><StateIcon name="stop" /> 停止</button></div>}
        {!running && last && total.length > 0 && <div className={`note ${last.ok ? "" : "warn"}`} style={{ whiteSpace: "pre-wrap" }}>上次 AI 测试（{short(last.at)}）：{last.summary}{last.cost_usd != null ? `，约 $${last.cost_usd.toFixed(2)}` : ""}{last.detail && <details className="chat-fold"><summary>详细</summary><pre>{last.detail}</pre></details>}</div>}
        {!cases.error && total.length === 0 && <div className="note">
          <b>还没有业务用例。</b>业务用例写的是产品该有什么表现，在 docs/用例/ 下。做需求时测试角色会写，合并后出现在这里。{cases.legacy.length > 0 && "项目里已有的用例文档可以从下面迁过来。"}
          <br />项目的测试代码不在这里，在<button className="link" onClick={onOpenUnit}>单元测试</button>。
        </div>}
        {!running && <ManifestCard view={cases.integration} busy={!!busy} drafting={drafting} hasCases={total.some((c) => c.kind === "集成")} onDraft={onDraft} onEnable={onEnable} />}
        {!requirement && !word && cases.legacy.length > 0 && <Legacy docs={cases.legacy} onMigrate={onMigrate} onOpen={onOpenRequirement} />}
        {all.length > 0 && <OutcomeFilter all={all.length} items={outcomes(all)} picked={kind} onPick={setKind} />}
        {total.length > 0 && shown.length === 0 && <div className="hint">没有找到。</div>}
        {failed.length > 0 && <section className="case-failed"><h3 className="ses-h">没通过的 {failed.length} 条</h3><CaseTable items={failed} {...table} /></section>}
        {shown.map((g) => {
          // 筛选后直接展开；没筛选时只有一组才展开，其余先看每条的编号和颜色
          const open = toggled[g.name] ?? (!!word || !!requirement || !!kind || shown.length === 1);
          const toggle = (to: boolean) => setToggled((t) => ({ ...t, [g.name]: to }));
          return (
            <section key={g.name} className="case-group">
              <button className="case-head" aria-expanded={open} onClick={() => toggle(!open)} title={g.path}>
                <b>{g.name}</b><span className="hint">{g.items.length} 条</span><OutcomeBar items={outcomes(g.items)} />
              </button>
              {open ? <CaseTable items={g.items} {...table} /> : (
                <div className="case-cells">{g.items.map((c) => {
                  const k = KINDS.find((x) => x.key === kindOf(c))!;
                  return <button key={c.id} className={k.tone} title={`${c.id} ${c.title}\n${k.label}`} aria-label={`${c.id} ${k.label}`} onClick={() => { toggle(true); setPicked(c.id); }}>{c.id.split("-").pop()}</button>;
                })}</div>
              )}
            </section>
          );
        })}
        {total.length > 0 && <div className="hint" style={{ marginTop: 12 }}>这里读主分支；还没合并的用例在对应的需求里看。</div>}
      </div>
      {creating && <NewTarget onClose={() => setCreating(false)} onCreate={(name, about) => { setCreating(false); onDraft(name, about); }} />}
      {asking && <StartDialog what={asking.case ?? (asking.requirement ? `需求 ${asking.requirement}` : "全部")} scope={asking} view={cases.integration} env={env} onEnv={onEnv} onConfirm={onConfirm} onPreview={onPreview} onStart={(left, first) => { onRun(asking, left, first); setAsking(null); }} onClose={() => setAsking(null)} onBrowser={(url) => { setAsking(null); onBrowser(url); }} />}
    </>
  );
}

/** 预填给迁移需求的内容。 */
export function migration(d: LegacyCases) {
  // 原编号正好是 C-功能-001 这种写法时不写出来：需求里不能引用主分支上还没有的用例
  const range = [d.first, d.last].some((id) => id.startsWith("C-")) ? "" : d.count > 1 ? `（${d.first} 到 ${d.last}）` : `（${d.first}）`;
  return {
    name: `迁移用例：${d.name}`,
    goal: `把 ${d.path} 里的 ${d.count} 条用例${range}迁到 docs/用例/${d.name}.md，按 Crewforge 的用例格式写。\n`
      + "- 原编号写在每条用例的正文里；前置、步骤、预期、清理，和文件开头的公共前置、规则说明都保留。\n"
      + "- 要像用户一样操作产品来验证的写“集成”，用测试代码验证的写“单元”。\n"
      + "- 只迁移，不改规则；和代码不一致的列出来由我定。\n"
      + "- 迁完后旧文件只留一句说明和指向新位置的链接。不改业务代码和测试代码。",
  };
}

/** 导入的项目里还没迁过来的用例文档。按文件名和编号找的，只是建议。 */
function Legacy({ docs, onMigrate, onOpen }: { docs: LegacyCases[]; onMigrate: (d: LegacyCases) => void; onOpen: (id: string) => void }) {
  return (
    <section className="case-group">
      <h3>还没迁过来的用例文档 <span className="hint">{docs.length} 份，共 {docs.reduce((n, d) => n + d.count, 0)} 条</span></h3>
      <div className="hint">建议一次迁一份，方便逐份核对。点“迁移”只会填好一个新需求，你看过再提交。这里按文件名和编号找，可能有漏的，漏掉的可以自己提需求。</div>
      <table className="md-table case-table">
        <thead><tr><th>文档</th><th>条数</th><th>原编号</th><th></th></tr></thead>
        <tbody>{docs.map((d) => (
          <tr key={d.path}>
            <td><b>{d.name}</b><div className="hint">{d.path}</div></td>
            <td>{d.count}</td>
            <td>{d.count > 1 ? `${d.first} 到 ${d.last}` : d.first}</td>
            <td style={{ whiteSpace: "nowrap" }}>{d.requirement
              ? <button className="link" onClick={() => onOpen(d.requirement)}><StateIcon name="forward" /> 需求 {d.requirement} 正在迁</button>
              : <button className="btn" onClick={() => onMigrate(d)} title="填好一个迁移需求，你看过再提交"><StateIcon name="forward" /> 迁移</button>}</td>
          </tr>
        ))}</tbody>
      </table>
    </section>
  );
}

/** 这条用例靠什么得出结论 */
const HOW = (c: ProjectCase) => (c.verify === "人工" ? "你来看" : c.kind === "单元" ? "单元测试" : c.surfaces.length > 0 ? `AI 测：${c.surfaces.join("、")}` : "AI 操作产品");

function CaseTable({ items, busy, picked, onPick, onAccept, onRun, onOpenUnit }: { items: ProjectCase[]; /** 现在不能跑的原因 */ busy: string; picked: string; onPick: (id: string) => void; onAccept: (id: string) => void; onRun: (id: string) => void; onOpenUnit: () => void }) {
  return (
      <table className="md-table case-table">
        <thead><tr><th>编号</th><th>规则</th><th>怎么验证</th><th style={{ whiteSpace: "nowrap" }}>需求</th><th>结果</th><th></th></tr></thead>
        <tbody>
          {items.map((c) => {
            const s = caseState(c);
            const at = c.kind === "单元" ? c.unit.at : c.ai.at;
            return [
              <tr key={c.id} className="clickable" onClick={() => onPick(picked === c.id ? "" : c.id)} title="点开看规则正文">
                <td style={{ whiteSpace: "nowrap" }}>{c.id}</td>
                <td>{c.title}{c.bugs.map((b) => <span key={b.id} className="badge" title={b.name}>{b.id} {b.status}</span>)}</td>
                <td>{HOW(c)}</td>
                <td>{c.requirements.map((r) => <div key={r}>{r}</div>)}</td>
                <td style={{ whiteSpace: "nowrap" }}>{c.result
                  ? <span className={`nav-state ${s.tone}`} title={s.label}><StateIcon name={s.icon} label={s.label} /> {c.result}{c.kind !== "单元" && c.ai.human && "（你认可的）"}{at > 0 && ` ${short(at)}`}</span>
                  : <span className="hint">{c.verify === "人工" ? "—" : "没测过"}</span>}
                  {c.kind === "集成" && (c.result === "判断不了" || (c.result === "失败" && !c.bugs.some((b) => b.status !== "已关闭")) || (c.verify === "人工" && !c.result)) && <div><button className="link" onClick={(e) => { e.stopPropagation(); void ifConfirmed(`${c.id} 算通过？\n\n${c.ai.note || "还没测过，按你自己看过的算。"}\n\n请先确认上面没核对的部分没有问题。之后 AI 再测这条，以新的结果为准。`, () => onAccept(c.id)); }}>我看过了，算通过</button></div>}</td>
                <td style={{ whiteSpace: "nowrap" }}>{c.verify === "人工" ? null : c.kind === "单元"
                  ? <button className="link" onClick={(e) => { e.stopPropagation(); onOpenUnit(); }} title="由带编号的测试代码验证：在“单元测试”里跑整套，会顺带更新这里" aria-label={`${c.id}：去单元测试`}><StateIcon name="forward" /></button>
                  : <button className="link" disabled={!!busy} onClick={(e) => { e.stopPropagation(); onRun(c.id); }} title={busy || `只测这一条。${AI_HINT}`} aria-label={`让 AI 测 ${c.id}`}><StateIcon name="play" /></button>}</td>
              </tr>,
              picked === c.id && <tr key={`${c.id}-body`}><td colSpan={6}><Md text={c.body} compact />{c.ai.checks.length > 0 ? <><div className="hint">AI 逐项核对（{when(c.ai.at)}）：</div><Checks checks={c.ai.checks} /></> : c.ai.note && <div className="hint">{c.ai.human ? "你认可的" : "AI 看到的"}（{when(c.ai.at)}）：{c.ai.note}</div>}</td></tr>,
            ];
          })}
        </tbody>
      </table>
  );
}

/** 修复中的实际修到哪了 */
const FIX_STATE: Record<string, { label: string; tone: string }> = {
  working: { label: "开发正在改", tone: "" },
  changed: { label: "开发改了，还没合并", tone: "attention" },
  unchanged: { label: "开发看过，没有改代码", tone: "attention" },
  stopped: { label: "开发停下了", tone: "bad" },
  requirement: { label: "转成需求在修", tone: "" },
};
const BUG_TONE: Record<string, string> = { 未修复: "bad", 修复中: "", 待验证: "attention", 已关闭: "done" };

/**
 * bug 页：AI 集成测试发现和用例不一致时提的 bug（docs/bug/）。没关闭的在前。
 * 修复：交给开发（对话模式），状态改成修复中；开发的改动合并后是待验证，再跑这条用例的集成测试，通过就自动关闭。
 */
export function BugsPage({ bugs, fixing, onFix, onReopen, onOpenChat, onOpenRequirement, onClose }: { bugs: BugItem[]; fixing: boolean; onFix: (id: string) => void; /** 退回未修复 */ onReopen: (id: string) => void; /** 去修它的那个对话 */ onOpenChat: () => void; onOpenRequirement: (id: string) => void; onClose: (id: string) => void }) {
  const [open, setOpen] = useState("");
  const left = bugs.filter((b) => b.status !== "已关闭").length;
  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>bug</b>
          <span className="hint">共 {bugs.length} 个，没关闭的 {left} 个</span>
        </div>
      </div>
      <div className="center-body">
        {fixing && <div className="note">开发正在对话模式里干活（修 bug 或别的对话），这时不能再交一个；做完接受或关闭后再点。</div>}
        {bugs.length === 0 && <div className="hint">还没有 bug。在“业务用例”里让 AI 测，发现和用例不一致时会在这里提。</div>}
        {bugs.length > 0 && (
          <table className="md-table case-table">
            <thead><tr><th>编号</th><th>名称</th><th>用例</th><th>状态</th><th></th></tr></thead>
            <tbody>
              {bugs.map((b) => [
                <tr key={b.id} className="clickable" onClick={() => setOpen(open === b.id ? "" : b.id)} title="点开看现象和记录">
                  <td style={{ whiteSpace: "nowrap" }}>{b.id}</td>
                  <td>{b.name}</td>
                  <td style={{ whiteSpace: "nowrap" }}>{b.case}{b.env && <div className="hint">{b.env}</div>}</td>
                  <td style={{ whiteSpace: "nowrap" }}>{b.fix && FIX_STATE[b.fix.state]
                    ? <><span className={`nav-state ${FIX_STATE[b.fix.state].tone}`}>{b.fix.state === "working" && <StateIcon name="spinner" label="正在改" spin />} {FIX_STATE[b.fix.state].label}</span>
                      <div><button className="link" onClick={(e) => { e.stopPropagation(); if (b.fix!.requirement) onOpenRequirement(b.fix!.requirement); else onOpenChat(); }}>{b.fix.requirement ? `去需求 ${b.fix.requirement}` : `去对话 ${b.fix.chat} 看`}</button></div></>
                    : <span className={`nav-state ${BUG_TONE[b.status] ?? ""}`}>{b.status}</span>}</td>
                  <td style={{ whiteSpace: "nowrap" }}>
                    {b.status === "未修复" && (
                      <button className="btn primary" disabled={fixing} onClick={(e) => { e.stopPropagation(); onFix(b.id); }} title="交给开发修复（对话模式）：开发看现象、找原因、改代码，你在对话里看改动再接受">
                        <StateIcon name="code" /> 修复
                      </button>
                    )}{" "}
                    {b.fix && ["unchanged", "stopped", "changed"].includes(b.fix.state) && (
                      <button className="btn" disabled={fixing} onClick={(e) => { e.stopPropagation(); onReopen(b.id); }} title="退回未修复：不认同开发的结论，或想重新交一次">
                        <StateIcon name="refresh" /> 退回
                      </button>
                    )}{" "}
                    {b.status !== "已关闭" && (
                      <button className="btn" onClick={(e) => { e.stopPropagation(); onClose(b.id); }} title="不修了或已确认好了：直接关闭">
                        <StateIcon name="check" /> 关闭
                      </button>
                    )}
                  </td>
                </tr>,
                b.fix && b.fix.answer && b.fix.state !== "working" && <tr key={`${b.id}-fix`}><td colSpan={5}><div className={`note ${b.fix.state === "stopped" ? "bad" : "warn"}`}><b>{b.fix.state === "unchanged" ? "开发认为不用改代码，请你决定：认同就关闭，不认同就退回。" : b.fix.state === "stopped" ? "停下的原因：" : "还没合并："}</b>{b.fix.state === "unchanged" ? <details className="chat-fold"><summary>看开发怎么说</summary><Md text={b.fix.answer} compact /></details> : <Md text={b.fix.answer} compact />}</div></td></tr>,
                open === b.id && <tr key={`${b.id}-body`}><td colSpan={5}><div className="hint">{b.path}</div><Md text={b.body} compact /></td></tr>,
              ])}
            </tbody>
          </table>
        )}
        <div className="hint">
          状态：未修复 → 修复中（交给了开发）→ 待验证（开发的改动已合并；关闭对话不合并则回到未修复）→ 已关闭（再跑这条用例的集成测试通过，或你手动关闭）。
          同一条用例再失败，记录追加到它没关闭的 bug 里，不新开。
        </div>
      </div>
    </>
  );
}
