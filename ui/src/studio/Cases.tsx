// 用例页：整个项目的用例，按业务功能或按需求看，每条带最近一次运行的结果和时间、挂在它下面的 bug。读主分支。
// 三级运行：一条用例、一个需求、全部。测试命令是项目自己写的一整条，跑一条也是跑一遍全部，只记这一条的结果。
import { useState } from "react";
import { Md, StateIcon } from "../common";
import type { CaseGroup, Cases, ProjectCase } from "./types";

/** 用例的状态图标和颜色：先看运行结果，没有结果时看验证方式。 */
export function caseState(c: { result: string; verify: string }) {
  const icon = c.result === "通过" ? "check-circle" : c.result === "失败" ? "x" : c.verify === "人工" ? "hand" : "bolt";
  const tone = c.result === "通过" ? "done" : c.result === "失败" ? "bad" : c.result === "没有结果" ? "attention" : "";
  const hint = c.result === "没有结果" ? "跑过了，但输出里找不到这条用例的通过或失败（测试没带编号，或测试框架没逐条列出）"
    : c.result ? `上次运行：${c.result}` : c.verify === "人工" ? "人工验证" : "自动验证，还没运行过";
  return { icon, tone, label: `${c.verify}验证 · ${hint}` };
}

/** 一组用例的通过、失败条数 */
export function tally(items: ProjectCase[]) {
  return { passed: items.filter((c) => c.result === "通过").length, failed: items.filter((c) => c.result === "失败").length };
}

/** 左栏“按需求”里一项的前缀（后面是需求编号） */
export const BY_REQUIREMENT = "需求:";

type Scope = { requirement?: string; case?: string };
const when = (at: number) => new Date(at).toLocaleString("zh-CN");

/** group：空是全部；业务功能名；或 BY_REQUIREMENT + 需求编号。 */
export function CasesPage({ cases, group, running, onRun }: { cases: Cases; group: string; running: boolean; onRun: (scope?: Scope) => void }) {
  const requirement = group.startsWith(BY_REQUIREMENT) ? group.slice(BY_REQUIREMENT.length) : "";
  const named = cases.requirements.find((r) => r.id === requirement);
  // 按需求看时，各业务功能里只留属于这个需求的用例
  const shown = requirement
    ? cases.groups.map((g) => ({ ...g, items: g.items.filter((c) => c.requirements.includes(requirement)) })).filter((g) => g.items.length > 0)
    : group ? cases.groups.filter((g) => g.name === group) : cases.groups;
  const all = shown.flatMap((g) => g.items);
  const { passed, failed } = tally(all);
  const auto = all.filter((c) => c.verify === "自动").length;
  const ran = all.filter((c) => c.run_at > 0).length;
  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>{requirement ? `需求 ${requirement} ${named?.name ?? ""}` : group || "全部用例"}</b>
          <span className="hint">
            共 {all.length} 条，自动 {auto} 条，跑过 {ran} 条：通过 {passed}，失败 {failed}
            {cases.run_at ? ` · 最近一次运行 ${when(cases.run_at)}` : " · 还没运行过"}
          </span>
        </div>
        <div className="studio-actions">
          {requirement && <button className="btn primary" disabled={running || auto === 0} onClick={() => onRun({ requirement })} title="在项目主目录跑测试，记下这个需求的用例的结果（不改文件）">
            {running ? <StateIcon name="spinner" label="正在运行" spin /> : <StateIcon name="play" label="运行这个需求的测试" />} 运行这个需求的测试
          </button>}
          <button className={`btn ${requirement ? "" : "primary"}`} disabled={running} onClick={() => onRun()} title="在项目主目录跑测试，记下全部用例的结果（不改文件）">
            {running && !requirement ? <StateIcon name="spinner" label="正在运行" spin /> : <StateIcon name="play" label="运行全部测试" />} 运行全部测试
          </button>
        </div>
      </div>
      <div className="center-body">
        {cases.error && <div className="note bad">用例格式有误，读不出来：{cases.error}</div>}
        {cases.run_error && <div className="note warn">上次运行全部测试没跑成：{cases.run_error}</div>}
        {!cases.error && all.length === 0 && <div className="hint">主分支上还没有用例。需求走完设计、写好用例并批准后，用例会合进主分支，这里就能看到。</div>}
        {shown.map((g) => <Group key={g.name} group={g} titled={!group || !!requirement} running={running} onRun={(id) => onRun({ case: id })} />)}
        <div className="hint">这里读的是主分支；还没批准的用例在对应的需求里看，需求里“运行测试”的结果也在那里，和这里分开记。测试命令是项目自己写的一整条，单条运行也要跑一遍全部（耗时一样），只记这一条的结果。</div>
      </div>
    </>
  );
}

function Group({ group, titled, running, onRun }: { group: CaseGroup; titled: boolean; running: boolean; onRun: (id: string) => void }) {
  const [open, setOpen] = useState("");
  const { passed, failed } = tally(group.items);
  return (
    <section className="case-group">
      {titled && <h3>{group.name} <span className="hint">{group.items.length} 条 · 通过 {passed}，失败 {failed} · {group.path}</span></h3>}
      {!titled && <div className="hint">{group.path}</div>}
      <table className="md-table case-table">
        <thead><tr><th>结果</th><th>编号</th><th>规则</th><th>类型</th><th>需求</th><th>bug</th><th>最近一次运行</th><th></th></tr></thead>
        <tbody>
          {group.items.map((c) => {
            const s = caseState(c);
            return [
              <tr key={c.id} className="clickable" onClick={() => setOpen(open === c.id ? "" : c.id)} title="点开看规则正文">
                <td><span className={`nav-state ${s.tone}`}><StateIcon name={s.icon} label={s.label} /></span></td>
                <td style={{ whiteSpace: "nowrap" }}>{c.id}</td>
                <td>{c.title}</td>
                <td style={{ whiteSpace: "nowrap" }}>{c.kind} · {c.verify}</td>
                <td>{c.requirements.join("、")}</td>
                <td>{c.bugs.map((b) => <span key={b.id} className="badge" title={b.name}>{b.id} {b.status}</span>)}</td>
                <td className="hint" style={{ whiteSpace: "nowrap" }}>{c.verify === "人工" ? "人工验证" : c.run_at ? when(c.run_at) : "没跑过"}</td>
                <td>{c.verify === "自动" && <button className="link" disabled={running} onClick={(e) => { e.stopPropagation(); onRun(c.id); }} title="运行这条用例（要跑一遍全部测试，只记这一条的结果）" aria-label={`运行 ${c.id}`}><StateIcon name="play" /></button>}</td>
              </tr>,
              open === c.id && <tr key={`${c.id}-body`}><td colSpan={8}><Md text={c.body} compact /></td></tr>,
            ];
          })}
        </tbody>
      </table>
    </section>
  );
}
