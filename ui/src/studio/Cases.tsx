// 用例页：整个项目的用例，按业务功能分组，带上次“运行全部测试”的结果和挂在用例下的 bug。只读，读主分支。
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

/** group 为空时显示全部业务功能。 */
export function CasesPage({ cases, group, running, onRun }: { cases: Cases; group: string; running: boolean; onRun: () => void }) {
  const shown = group ? cases.groups.filter((g) => g.name === group) : cases.groups;
  const all = cases.groups.flatMap((g) => g.items);
  const { passed, failed } = tally(all);
  const auto = all.filter((c) => c.verify === "自动").length;
  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>{group || "全部用例"}</b>
          <span className="hint">
            共 {all.length} 条，自动 {auto} 条
            {cases.run_at ? ` · 上次运行 ${new Date(cases.run_at).toLocaleString("zh-CN")}：通过 ${passed}，失败 ${failed}` : " · 还没运行过全部测试"}
          </span>
        </div>
        <div className="studio-actions">
          <button className="btn primary" disabled={running || auto === 0} onClick={onRun} title="在项目主目录运行全部测试，看每条用例的结果（不改文件）">
            {running ? <StateIcon name="spinner" label="正在运行" spin /> : <StateIcon name="play" label="运行全部测试" />} 运行全部测试
          </button>
        </div>
      </div>
      <div className="center-body">
        {cases.error && <div className="note bad">用例格式有误，读不出来：{cases.error}</div>}
        {cases.run_error && <div className="note warn">上次运行全部测试没跑成：{cases.run_error}</div>}
        {!cases.error && all.length === 0 && <div className="hint">主分支上还没有用例。需求走完设计、写好用例并批准后，用例会合进主分支，这里就能看到。</div>}
        {shown.map((g) => <Group key={g.name} group={g} titled={!group} />)}
        <div className="hint">这里读的是主分支；还没批准的用例在对应的需求里看。需求里“运行测试”的结果在需求里看，和这里分开记。</div>
      </div>
    </>
  );
}

function Group({ group, titled }: { group: CaseGroup; titled: boolean }) {
  const [open, setOpen] = useState("");
  const { passed, failed } = tally(group.items);
  return (
    <section className="case-group">
      {titled && <h3>{group.name} <span className="hint">{group.items.length} 条 · 通过 {passed}，失败 {failed} · {group.path}</span></h3>}
      {!titled && <div className="hint">{group.path}</div>}
      <table className="md-table case-table">
        <thead><tr><th>结果</th><th>编号</th><th>规则</th><th>类型</th><th>需求</th><th>bug</th></tr></thead>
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
              </tr>,
              open === c.id && <tr key={`${c.id}-body`}><td colSpan={6}><Md text={c.body} compact /></td></tr>,
            ];
          })}
        </tbody>
      </table>
    </section>
  );
}
