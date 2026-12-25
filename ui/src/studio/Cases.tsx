// 用例页：整个项目的用例，按业务功能或按需求看，每条带单元测试和集成测试最近一次的结果、挂在它下面的 bug。读主分支。
// 只有两种测试（见 docs/决策记录/集成测试只由AI驱动.md）：
// - 单元测试：程序跑单元门禁的命令。命令是项目自己写的一整条，跑一条也是跑一遍全部，只记这一条的结果。
// - 集成测试：AI 驱动，把选中的用例交给测试角色，像用户一样操作真实的产品逐条测；和用例不一致就提 bug。
// 三级运行：一条用例、一个需求、全部。
import { useEffect, useState } from "react";
import { Md, StateIcon } from "../common";
import { TestProgress } from "./Progress";
import { duration } from "./Transcript";
import type { AiVerdict, BugItem, CaseGroup, Cases, LastRun, LayerResult, LegacyCases, ProjectCase } from "./types";

/** unit：单元测试（程序跑）；ai：集成测试（AI 跑） */
export type Layer = "unit" | "ai";
const LAYER_NAME: Record<Layer, string> = { unit: "单元", ai: "集成" };
const LAYER_HINT: Record<Layer, string> = {
  unit: "单元测试：跑项目整套单元测试，不开真实产品，不花额度；大项目要十几分钟，和需求的测试一起排队",
  ai: "集成测试：AI 像用户一样操作真实的产品逐条测（浏览器、桌面应用、模拟器或命令行），和用例不一致就提 bug。要花额度，自动模式，不用你审批",
};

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

/** 左栏“按需求”里一项的前缀（后面是需求编号） */
export const BY_REQUIREMENT = "需求:";

type Scope = { requirement?: string; case?: string };
const when = (at: number) => new Date(at).toLocaleString("zh-CN");

/** 单元测试的结果：图标加时间；没跑过写“没跑过”。 */
export function UnitCell({ r }: { r: LayerResult }) {
  const layer: Layer = "unit";
  const tone = r.result === "通过" ? "done" : r.result === "失败" ? "bad" : r.result === "没有结果" ? "attention" : "";
  const icon = r.result === "通过" ? "check-circle" : r.result === "失败" ? "x" : r.result === "没有结果" ? "alert" : "circle";
  const label = r.at ? `${LAYER_NAME[layer]}：${r.result}（${when(r.at)}）` : `${LAYER_NAME[layer]}：没跑过`;
  return <span className={`nav-state ${tone}`} title={label} style={{ whiteSpace: "nowrap" }}><StateIcon name={icon} label={label} /> {LAYER_NAME[layer]}{r.at ? ` ${new Date(r.at).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" })}` : " 没跑过"}</span>;
}

/** 正在跑的是单元还是集成测试、从什么时候开始；没在跑是 null。共用一个“正在执行”，同时只跑一个。 */
export type Running = { layer: Layer | "ai"; since: number } | null;

/** 从 since 起过了多少秒，每秒刷新。 */
export function Elapsed({ since }: { since: number }) {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, []);
  return <>{duration(now - since)}</>;
}

/** 按钮上的状态图标：正在跑转圈，跑过的按概况，没跑过是播放。 */
function LayerStatus({ layer, running, last }: { layer: Layer; running: Running; last?: LastRun }) {
  if (running && running.layer !== layer) return <StateIcon name={last ? (last.ok ? "check-circle" : "alert") : "play"} label={last ? `上次（${when(last.at)}）：${last.summary}` : `跑${LAYER_NAME[layer]}测试`} />;
  if (running?.layer === layer) return <><StateIcon name="spinner" label={`正在跑${LAYER_NAME[layer]}测试`} spin /> <Elapsed since={running.since} /></>;
  if (!last) return <StateIcon name={layer === "ai" ? "bot" : "play"} label={`跑${LAYER_NAME[layer]}测试（还没跑过）`} />;
  return <StateIcon name={last.ok ? "check-circle" : "alert"} label={`上次（${when(last.at)}）：${last.summary}`} />;
}

/** 集成测试（AI）的判断：图标加时间，悬停看现象。 */
function AiCell({ v }: { v: AiVerdict }) {
  if (!v.at) return <span className="hint">没测过</span>;
  const tone = v.result === "通过" ? "done" : v.result === "失败" ? "bad" : "attention";
  const icon = v.result === "通过" ? "check-circle" : v.result === "失败" ? "x" : "alert";
  const label = `集成（AI）：${v.result}（${when(v.at)}）${v.note ? `：${v.note}` : ""}`;
  return <span className={`nav-state ${tone}`} title={label}><StateIcon name={icon} label={label} /> {v.result}</span>;
}

/** 两个按钮：跑单元测试（程序）、跑集成测试（AI）。 */
function RunButtons({ running, last, none, onRun, what }: { /** 不能跑的原因（没有这一类自动验证的用例）；能跑是空 */ none: Record<Layer, string>; running: Running; last: Record<Layer, LastRun | null>; onRun: (layer: Layer) => void; what: string }) {
  return <>
    {(["unit", "ai"] as Layer[]).map((layer) => {
      const l = last[layer];
      return (
        <button key={layer} className={`btn ${layer === "unit" ? "primary" : ""}`} disabled={!!running || !!none[layer]} onClick={() => onRun(layer)}
          title={none[layer] ? none[layer] : `${LAYER_HINT[layer]}。记下${what}的结果${l ? `。上次（${when(l.at)}）：${l.summary}` : ""}`}>
          <LayerStatus layer={layer} running={running} last={none[layer] ? undefined : l ?? undefined} /> {what}：跑{LAYER_NAME[layer]}测试
        </button>
      );
    })}
  </>;
}

/** group：空是全部；业务功能名；或 BY_REQUIREMENT + 需求编号。 */
export function CasesPage({ cases, group, running, onRun, onStop, onStopUnit, onMigrate, onOpenRequirement }: { cases: Cases; group: string; running: Running; /** 预填一个迁移需求 */ onMigrate: (doc: LegacyCases) => void; onOpenRequirement: (id: string) => void; onRun: (layer: Layer, scope?: Scope) => void; onStop: () => void; onStopUnit: () => void }) {
  const requirement = group.startsWith(BY_REQUIREMENT) ? group.slice(BY_REQUIREMENT.length) : "";
  const named = cases.requirements.find((r) => r.id === requirement);
  // 按需求看时，各业务功能里只留属于这个需求的用例
  const shown = requirement
    ? cases.groups.map((g) => ({ ...g, items: g.items.filter((c) => c.requirements.includes(requirement)) })).filter((g) => g.items.length > 0)
    : group ? cases.groups.filter((g) => g.name === group) : cases.groups;
  const all = shown.flatMap((g) => g.items);
  const { passed, failed } = tally(all);
  const auto = all.filter((c) => c.verify === "自动");
  const count = (kind: string) => all.filter((c) => c.kind === kind).length;
  // 当时因为没有用例可跑而没跑成的：现在有了就过时了，还没有的按钮上写着原因，都不用再提
  const current = (l: LastRun | null) => (l && /没有要(测|跑单元测试)的用例/.test(l.summary) ? null : l);
  const last = { unit: current(cases.unit_last), ai: current(cases.ai_last) };
  const runnable = (kind: string) => auto.some((c) => c.kind === kind);
  const none: Record<Layer, string> = {
    // 看全部时跑的是项目整套单元测试，不要求有带编号的用例
    unit: requirement ? (runnable("单元") ? "" : "这个需求没有“单元”用例；项目整套单元测试在“全部用例”里跑")
      : cases.unit_command || runnable("单元") ? "" : "项目还没有接入单元测试命令（“规范”标签的“门禁状态”）",
    ai: runnable("集成") ? "" : all.length === 0 ? "这里还没有用例，没有可以跑的" : "这里没有要 AI 测的“集成”用例",
  };
  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>{requirement ? `需求 ${requirement} ${named?.name ?? ""}` : group || "全部用例"}</b>
          <span className="hint">
            共 {all.length} 条（单元 {count("单元")}，集成 {count("集成")}，自动验证 {auto.length}）；通过 {passed}，失败 {failed}
          </span>
        </div>
        <div className="studio-actions">
          <RunButtons none={none} running={running} last={last} onRun={(layer) => onRun(layer, requirement ? { requirement } : undefined)} what={requirement ? "这个需求" : "全部"} />
        </div>
      </div>
      <div className="center-body">
        {cases.error && <div className="note bad">用例格式有误，读不出来：{cases.error}</div>}
        {running?.layer === "ai" && <div className="note">AI 正在跑集成测试，已用 <Elapsed since={running.since} />。它要启动产品、逐条操作，可能要几分钟。自动模式：不用你审批，危险操作（推送、提权等）会被直接拦下。和用例不一致的会提成 bug。<button className="btn danger" style={{ marginLeft: 8 }} onClick={onStop} title="停止 AI 测试：这次不记结果，测试用的工作区还原" aria-label="停止 AI 测试"><StateIcon name="stop" /> 停止</button></div>}
        {running?.layer === "unit" && <div className="note">正在跑项目整套单元测试。有别的测试在跑时先排队。跑完这里会显示结果。<button className="btn danger" style={{ marginLeft: 8 }} onClick={onStopUnit} title="停止单元测试" aria-label="停止单元测试"><StateIcon name="stop" /> 停止</button><TestProgress thread="unit-test" /></div>}
        {!running && (["unit", "ai"] as Layer[]).map((layer) => {
          const l = last[layer];
          return l && (all.length > 0 || layer === "unit") && <div key={layer} className={`note ${l.ok ? "" : "warn"}`} style={{ whiteSpace: "pre-wrap" }}>{LAYER_NAME[layer]}测试（{when(l.at)}）：{l.summary}{l.cost_usd != null ? `，约 $${l.cost_usd.toFixed(2)}` : ""}{l.detail && <details className="chat-fold"><summary>查看哪里没过</summary><pre>{l.detail}</pre></details>}</div>;
        })}
        {!cases.error && all.length === 0 && <div className="note">
          <b>还没有业务用例。</b>这里只列 docs/用例/ 下带编号的业务规则，不列测试代码。
          {cases.unit_command
            ? <>项目自己的单元测试已经接入，每个需求合并前都会运行 <code>{cases.unit_command}</code>；它们没有用例编号，所以不逐条显示；点上面的“跑单元测试”可以随时再跑一遍整套。</>
            : <>单元测试也还没接入，可以在“规范”标签的“门禁状态”里看。</>}
          <br />做需求时测试角色会写用例，合并后出现在这里。{cases.legacy.length > 0 && "项目里已有的用例文档可以从下面迁过来。"}
        </div>}
        {!group && cases.legacy.length > 0 && <Legacy docs={cases.legacy} onMigrate={onMigrate} onOpen={onOpenRequirement} />}
        {shown.map((g) => <Group key={g.name} group={g} titled={!group || !!requirement} running={running} onRun={(layer, id) => onRun(layer, { case: id })} />)}
        <div className="hint">
          单元测试由程序跑单元门禁的命令；集成测试由 AI 像用户一样操作真实的产品，和用例不一致就提 bug（在“bug”里点修复交给开发）。每条用例的图标看它的结论：单元用例看单元测试，集成用例看 AI。
          这里读主分支；还没批准的用例在对应的需求里看。单元测试命令是项目自己写的一整条，单条运行也要跑一遍全部（耗时一样），只记这一条的结果。
        </div>
      </div>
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

function Group({ group, titled, running, onRun }: { group: CaseGroup; titled: boolean; running: Running; onRun: (layer: Layer, id: string) => void }) {
  const [open, setOpen] = useState("");
  const { passed, failed } = tally(group.items);
  return (
    <section className="case-group">
      {titled && <h3>{group.name} <span className="hint">{group.items.length} 条 · 通过 {passed}，失败 {failed} · {group.path}</span></h3>}
      {!titled && <div className="hint">{group.path}</div>}
      <table className="md-table case-table">
        <thead><tr><th></th><th>编号</th><th>规则</th><th>声明</th><th>需求</th><th>bug</th><th title="程序跑的单元测试">单元</th><th title="AI 跑的集成测试">集成（AI）</th></tr></thead>
        <tbody>
          {group.items.map((c: ProjectCase) => {
            const s = caseState(c);
            const run = (layer: Layer) => (
              <button className="link" disabled={!!running} onClick={(e) => { e.stopPropagation(); onRun(layer, c.id); }} title={`${LAYER_HINT[layer]}。${layer === "unit" ? "要跑一遍全部单元测试，只记这一条的结果" : "只测这一条"}`} aria-label={`跑 ${c.id} 的${LAYER_NAME[layer]}测试`}><StateIcon name={layer === "ai" ? "bot" : "play"} /></button>
            );
            return [
              <tr key={c.id} className="clickable" onClick={() => setOpen(open === c.id ? "" : c.id)} title="点开看规则正文">
                <td><span className={`nav-state ${s.tone}`}><StateIcon name={s.icon} label={s.label} /></span></td>
                <td style={{ whiteSpace: "nowrap" }}>{c.id}</td>
                <td>{c.title}</td>
                <td style={{ whiteSpace: "nowrap" }}>{c.kind} · {c.verify}</td>
                <td>{c.requirements.join("、")}</td>
                <td>{c.bugs.map((b) => <span key={b.id} className="badge" title={b.name}>{b.id} {b.status}</span>)}</td>
                <td style={{ whiteSpace: "nowrap" }}>{c.kind !== "单元" ? <span className="hint">—</span> : c.verify === "人工" ? <span className="hint">人工验证</span> : <>{run("unit")} <UnitCell r={c.unit} /></>}</td>
                <td style={{ whiteSpace: "nowrap" }}>{run("ai")} <AiCell v={c.ai} /></td>
              </tr>,
              open === c.id && <tr key={`${c.id}-body`}><td colSpan={8}><Md text={c.body} compact />{c.ai.note && <div className="hint">AI 看到的（{when(c.ai.at)}）：{c.ai.note}</div>}</td></tr>,
            ];
          })}
        </tbody>
      </table>
    </section>
  );
}

const BUG_TONE: Record<string, string> = { 未修复: "bad", 修复中: "", 待验证: "attention", 已关闭: "done" };

/**
 * bug 页：AI 集成测试发现和用例不一致时提的 bug（docs/bug/）。没关闭的在前。
 * 修复：交给开发（对话模式），状态改成修复中；开发的改动合并后是待验证，再跑这条用例的集成测试，通过就自动关闭。
 */
export function BugsPage({ bugs, fixing, onFix, onClose }: { bugs: BugItem[]; fixing: boolean; onFix: (id: string) => void; onClose: (id: string) => void }) {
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
        {bugs.length === 0 && <div className="hint">还没有 bug。在用例页跑集成测试，AI 发现和用例不一致时会在这里提。</div>}
        {bugs.length > 0 && (
          <table className="md-table case-table">
            <thead><tr><th>编号</th><th>名称</th><th>用例</th><th>状态</th><th></th></tr></thead>
            <tbody>
              {bugs.map((b) => [
                <tr key={b.id} className="clickable" onClick={() => setOpen(open === b.id ? "" : b.id)} title="点开看现象和记录">
                  <td style={{ whiteSpace: "nowrap" }}>{b.id}</td>
                  <td>{b.name}</td>
                  <td style={{ whiteSpace: "nowrap" }}>{b.case}</td>
                  <td style={{ whiteSpace: "nowrap" }}><span className={`nav-state ${BUG_TONE[b.status] ?? ""}`}>{b.status}</span></td>
                  <td style={{ whiteSpace: "nowrap" }}>
                    {b.status === "未修复" && (
                      <button className="btn primary" disabled={fixing} onClick={(e) => { e.stopPropagation(); onFix(b.id); }} title="交给开发修复（对话模式）：开发看现象、找原因、改代码，你在对话里看改动再接受">
                        <StateIcon name="code" /> 修复
                      </button>
                    )}{" "}
                    {b.status !== "已关闭" && (
                      <button className="btn" onClick={(e) => { e.stopPropagation(); onClose(b.id); }} title="不修了或已确认好了：直接关闭">
                        <StateIcon name="check" /> 关闭
                      </button>
                    )}
                  </td>
                </tr>,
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
