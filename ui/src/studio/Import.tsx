// 导入普通仓库：只读调查 → 你确认结论和命令 → 跑基线 → 起草接入文档并检查 → 你看差异 → 合并。
// 见 docs/design-import-project.md。
import { ifConfirmed } from "../confirm";
import { useState } from "react";
import { Md, StateIcon } from "../common";
import { Transcript } from "./Transcript";
import { Diff } from "./Work";
import type { ImportCommand, ImportConfirmation, ImportDetail, ImportOutcome, ImportReport, ImportReview, ImportView, Live } from "./types";

const STEPS = [["survey", "只读调查"], ["confirm", "确认结论"], ["baseline", "跑基线"], ["draft", "起草接入"], ["review", "看差异"]] as const;
const KIND: Record<string, string> = { install: "安装依赖", build: "构建", check: "静态检查", test: "测试" };
const STATUS: Record<ImportOutcome["status"], string> = { passed: "通过", failed: "失败", flaky: "时好时坏", timeout: "超时", skipped: "没运行（依赖没装好）" };
const VERDICT: Record<NonNullable<ImportView["verdict"]>, string> = {
  ready: "测试全部通过。接入时单元测试门禁可以直接接上。",
  excludable: "有本来就失败或时好时坏的测试，都认得出是哪些。接入时会在测试命令里排除它们，并登记原因和到期日，由你批准；测试文件不改。",
  no_tests: "没有测试命令。接入后单元测试门禁先标为待定，做第一个需求时再搭测试框架。",
  unusable: "测试没跑起来，或认不出是哪些测试失败。可以改命令再跑；就这样接入的话，单元测试门禁会标为待定，实施需求前要先把测试跑通。",
};
const DEFAULT_MINUTES = 15;
/** 规范标签里“导入记录”这一项的键 */
export const IMPORT_RECORD = "~import";

/** 还没有一致、或没核对成的意见 */
const unresolved = (r: ImportReview) => r.error !== "" || (!r.ok && !r.settled);

export function ImportPage({ detail, live, onConfirm, onSurvey, onBaseline, onAdopt, onAccept, onStop, onAbandon }: {
  detail: ImportDetail;
  live: Live;
  onConfirm: (confirmation: ImportConfirmation) => void;
  /** 重新调查，带上意见 */
  onSurvey: (comment: string) => void;
  /** 停下后按确认过的命令再跑一次 */
  onBaseline: () => void;
  /** 起草接入文档，或带上意见接着改 */
  onAdopt: (comment: string) => void;
  /** 看过差异，合进主分支 */
  onAccept: () => void;
  onStop: () => void;
  onAbandon: () => void;
}) {
  const { view, running, entries } = detail;
  const { state } = view;
  /** 基线跑过之后改命令或结论再来 */
  const [editing, setEditing] = useState(false);
  const [comment, setComment] = useState("");
  // 基线跑完、还没点接入时，停在“起草接入”这一步前面
  const at = STEPS.findIndex(([key]) => key === (state.step === "done" ? "draft" : state.step));
  const adopting = state.step === "draft" || state.step === "review";
  const missing = [...new Set(state.outcomes.flatMap((o) => o.missing))];
  /** 有没解决的意见时再确认一次：合并不会自动处理它们 */
  const accept = () => {
    const open = state.reviews.filter(unresolved);
    const list = open.map((r) => `· ${r.role}：${r.error ? "没核对成" : "仍有分歧"}`).join("\n");
    if (open.length === 0) onAccept();
    else void ifConfirmed(`还有没解决的核对意见，确定这样合并？\n\n${list}\n\n合并不会处理它们。想先改，就取消后写意见点“按意见修改”。合并后可以在“规范”标签的“导入记录”里回看。`, onAccept);
  };
  const confirming = !running && (state.step === "confirm" || editing);

  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>导入项目</b><span className="hint">合并之前不改主目录和主分支的文件</span></div>
        <div className="studio-actions">
          {running
            ? <button className="btn danger" onClick={onStop}><StateIcon name="stop" /> 停止</button>
            : <button className="btn danger" onClick={onAbandon} title="删掉这次导入建的工作区、分支和报告，仓库文件不动"><StateIcon name="trash" /> 放弃导入</button>}
        </div>
      </div>
      <ol className="progress">{STEPS.map(([key, label], i) => <li key={key} className={i < at ? "done" : i === at ? "now" : ""}><i />{label}</li>)}</ol>
      <div className="center-body import-page">
        {state.error && !running && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>停下了：{state.error}</div>}
        {view.moved && !running && <div className="note warn">调查之后主分支又有了新提交，报告和基线看的还是当时的内容。改动大的话重新调查一次。</div>}

        {state.step === "survey" && (running
          ? <div className="hint"><StateIcon name="spinner" label="执行中" spin /> 架构师正在只读调查，做完会停下等你确认。</div>
          : <div className="btns"><button className="btn primary" onClick={() => onSurvey("")}><StateIcon name="play" /> {state.error ? "重新调查" : "开始调查"}</button></div>)}

        {state.step === "baseline" && (running
          ? <div className="hint"><StateIcon name="spinner" label="执行中" spin /> 正在运行你确认过的命令，测试会跑两次。</div>
          : !editing && <div className="btns">
            <button className="btn primary" onClick={onBaseline}><StateIcon name="play" /> 再跑一次</button>
            <button className="btn" onClick={() => setEditing(true)}><StateIcon name="pencil" /> 改命令或结论</button>
          </div>)}

        {state.step === "draft" && running && <div className="hint"><StateIcon name="spinner" label="执行中" spin /> 架构师正在起草接入文档。写完后系统在全新的检出里装依赖、跑测试，再由开发和测试各自独立核对，然后停下等你看。</div>}
        {state.step === "draft" && state.reviews.length > 0 && <Reviews view={view} />}
        {state.step === "review" && <>
          {running ? <div className="hint"><StateIcon name="spinner" label="执行中" spin /> 正在合并。主分支有新提交时会先重新检查。</div>
            : <div className="note ok">起草好了，检查和测试都通过。内容对不对请你看，尤其是标了“推断”的地方和下面没有一致的意见。</div>}
          <Reviews view={view} />
          {state.summary && <div className="import-summary"><Md text={state.summary} compact /></div>}
        </>}
        {adopting && !running && !editing && <>
          <label className="import-corrections">
            <span>{state.step === "review" ? "要改的地方写在这里" : "有要改的地方写在这里；没有就直接重新检查"}</span>
            <textarea value={comment} onChange={(e) => setComment(e.target.value)} />
          </label>
          <div className="btns">
            {state.step === "review" && <button className="btn primary" onClick={accept}><StateIcon name="merge" /> 同意，合进主分支</button>}
            <button className={`btn ${state.step === "draft" ? "primary" : ""}`} disabled={state.step === "review" && !comment.trim()} onClick={() => onAdopt(comment)}><StateIcon name="pencil" /> {state.step === "review" || comment.trim() ? "按意见修改" : "重新检查"}</button>
            {state.step === "review" && state.reviews.some((r) => r.error) && <button className="btn" onClick={() => onAdopt("")} title="只让没核对成的角色再核对一次"><StateIcon name="refresh" /> 重新核对</button>}
          </div>
        </>}
        {adopting && <Changes changes={view.changes} />}

        {(state.step === "baseline" || state.step === "done") && <Outcomes outcomes={state.outcomes} touched={state.touched} />}
        {state.step === "done" && view.verdict && <>
          <div className={`note ${view.verdict === "ready" ? "ok" : "warn"}`}>{VERDICT[view.verdict]}</div>
          {missing.length > 0 && <div className="note warn">有的失败是因为这台电脑缺 {missing.join("、")}，不是项目的问题。建议先准备好，再点“改命令或结论再跑”；直接接入的话，这些测试会被排除。</div>}
          {view.same_model.length > 0 && <SameModel view={view} />}
          {!editing && !running && <div className="btns">
            <button className="btn primary" onClick={() => onAdopt("")} title="系统放入框架文件，架构师起草文档并接好检查，开发和测试独立核对（消耗模型额度）；都在 import 分支上，你同意后才合并"><StateIcon name="forward" /> 起草接入文档</button>
            <button className="btn" onClick={() => setEditing(true)}><StateIcon name="pencil" /> 改命令或结论再跑</button>
          </div>}
        </>}
        {adopting && <details className="chat-fold"><summary>接入前的基线</summary><div className="import-log"><Outcomes outcomes={state.outcomes} touched={state.touched} /></div></details>}

        {state.step !== "survey" && <Report report={state.report} checklist={view.checklist} open={confirming} />}
        {confirming && <Confirm view={view} onConfirm={(c) => { setEditing(false); onConfirm(c); }} onSurvey={onSurvey} />}
        {!confirming && state.step !== "survey" && state.step !== "confirm" && <Confirmed view={view} />}

        {entries.length > 0 && (state.step === "survey" || (state.step === "draft" && running)
          ? <div className="import-log"><Transcript entries={entries} live={live} running={running} /></div>
          : <details className="chat-fold"><summary>执行过程</summary><div className="import-log"><Transcript entries={entries} live={live} running={false} /></div></details>)}
      </div>
    </>
  );
}

/** 导入完成后回看。只读。 */
export function ImportRecord({ view }: { view: ImportView }) {
  const { state } = view;
  return (
    <>
      <div className="center-head"><div className="center-title"><b>导入记录</b><span className="hint">导入时的情况，之后的改动不会反映在这里</span></div></div>
      <div className="center-body import-page">
        <Reviews view={view} done />
        {state.summary && <details className="chat-fold"><summary>架构师起草时的说明</summary><div className="import-report"><Md text={state.summary} compact /></div></details>}
        <details className="chat-fold"><summary>接入前的基线</summary><div className="import-log"><Outcomes outcomes={state.outcomes} touched={state.touched} /></div></details>
        <Confirmed view={view} />
        <Report report={state.report} checklist={view.checklist} open={false} />
      </div>
    </>
  );
}

function Lines({ title, items }: { title: string; items: string[] }) {
  return items.length === 0 ? null : <div><b>{title}</b><ul>{items.map((x, i) => <li key={i}>{x}</li>)}</ul></div>;
}

function Report({ report, checklist, open }: { report: ImportReport; checklist: [number, string][]; open: boolean }) {
  const nameOf = new Map(checklist);
  return (
    <details className="chat-fold" open={open}>
      <summary>调查报告</summary>
      <div className="import-report">
        <p>{report.summary}</p>
        <Lines title="已验证" items={report.verified} />
        <Lines title="推断（没有直接证据，请留意）" items={report.inferred} />
        <Lines title="未知" items={report.unknown} />
        <Lines title="高风险的地方" items={report.risks} />
        <Lines title="已有的 AI 配置、hook、CI 和检查" items={report.tooling} />
        <div><b>怎么启动</b><p>{report.start || "未知"}</p></div>
        <div><b>调查范围</b><p>看了：{report.covered}</p><p>没看：{report.skipped}</p></div>
        <details>
          <summary>已有文档（{report.docs.length} 行）</summary>
          <table><thead><tr><th>文档</th><th>类别</th><th>可信度</th><th>依据</th><th>处理</th></tr></thead>
            <tbody>{report.docs.map((d) => <tr key={d.path}><td>{d.path}</td><td>{d.category}</td><td>{d.trust}</td><td>{d.basis}</td><td>{d.action}</td></tr>)}</tbody></table>
        </details>
        <details>
          <summary>接入清单（{report.checklist.length} 项）</summary>
          <table><thead><tr><th>项目</th><th>状态</th><th>结论</th></tr></thead>
            <tbody>{report.checklist.map((c) => <tr key={c.no}><td>{c.no}. {nameOf.get(c.no)}</td><td>{c.status}</td><td>{c.note}</td></tr>)}</tbody></table>
        </details>
      </div>
    </details>
  );
}

function Confirm({ view, onConfirm, onSurvey }: { view: ImportView; onConfirm: (c: ImportConfirmation) => void; onSurvey: (comment: string) => void }) {
  const { state } = view;
  const { questions } = state.report;
  const first = state.step === "confirm";
  // 第一次确认时默认选推荐的；再点一次取消，保持未知
  const [answers, setAnswers] = useState<Record<string, string>>(() => first ? Object.fromEntries(questions.map((q) => [q.question, q.options[0].label])) : state.answers);
  const [commands, setCommands] = useState<ImportCommand[]>(state.commands);
  const [minutes, setMinutes] = useState(state.timeout_minutes || DEFAULT_MINUTES);
  const [corrections, setCorrections] = useState(state.corrections);
  const change = (i: number, patch: Partial<ImportCommand>) => setCommands((old) => old.map((c, n) => (n === i ? { ...c, ...patch } : c)));
  const ready = commands.every((c) => c.command.trim() !== "") && minutes >= 1 && minutes <= 180;

  return (
    <>
      {questions.length > 0 && (
        <div className="ask import-ask" role="group" aria-label="架构师的问题">
          <div className="ask-head"><b>架构师想问你</b><span className="hint">再点一次可以取消；没回答的按“未知”记下</span></div>
          {questions.map((q) => {
            const picked = answers[q.question] ?? "";
            const own = q.options.some((o) => o.label === picked) ? "" : picked;
            const set = (value: string) => setAnswers((old) => ({ ...old, [q.question]: value }));
            return (
              <div key={q.question} className="ask-q">
                <div>{q.question}{q.basis && <div className="hint">{q.basis}</div>}</div>
                <div className="ask-options">
                  {q.options.map((o, i) => (
                    <button key={o.label} className={`ask-option ${picked === o.label ? "on" : ""}`} aria-pressed={picked === o.label} onClick={() => set(picked === o.label ? "" : o.label)}>
                      <span>{o.label}{i === 0 ? "（推荐）" : ""}</span>
                      {o.description && <span className="hint">{o.description}</span>}
                    </button>
                  ))}
                </div>
                <input value={own} onChange={(e) => set(e.target.value)} placeholder="或者写你自己的回答" aria-label={`${q.question} 的其他回答`} />
              </div>
            );
          })}
        </div>
      )}
      <div className="ask import-ask" role="group" aria-label="要运行的命令">
        <div className="ask-head"><b>基线要运行的命令</b></div>
        <div className="note warn">这些命令会直接在你的电脑上执行这个仓库的代码，不在沙箱里。确认来源可信再运行，不要的删掉。</div>
        {commands.map((c, i) => (
          <div key={i} className="import-command">
            <select value={c.kind} onChange={(e) => change(i, { kind: e.target.value })} aria-label="类型">{Object.entries(KIND).map(([k, label]) => <option key={k} value={k}>{label}</option>)}</select>
            <input value={c.command} onChange={(e) => change(i, { command: e.target.value })} aria-label="命令" spellCheck={false} />
            <button className="icon-btn" onClick={() => setCommands((old) => old.filter((_, n) => n !== i))} title="不运行这条" aria-label="不运行这条"><StateIcon name="x" /></button>
            {c.basis && <span className="hint">依据：{c.basis}</span>}
          </div>
        ))}
        {commands.length === 0 && <div className="hint">没有要运行的命令，单元测试门禁会标为待定。</div>}
        <div className="row">
          <button className="link" onClick={() => setCommands((old) => [...old, { kind: "test", command: "", basis: "" }])}><StateIcon name="plus" /> 加一条</button>
          <span className="spacer" />
          <label className="hint">每条最多运行 <input type="number" min={1} max={180} value={minutes} onChange={(e) => setMinutes(Math.floor(Number(e.target.value)))} style={{ width: 64 }} /> 分钟</label>
        </div>
      </div>
      <label className="import-corrections">
        <span>报告里有不对的地方写在这里</span>
        <textarea value={corrections} onChange={(e) => setCorrections(e.target.value)} placeholder="会随确认一起记下，起草文档时以你写的为准；偏差大就让架构师重新调查" />
      </label>
      <div className="btns">
        <button className="btn primary" disabled={!ready} onClick={() => onConfirm({ commands, answers, corrections, timeout_minutes: minutes })}><StateIcon name="check" /> {commands.length > 0 ? "确认，运行这些命令" : "确认"}</button>
        <button className="btn" disabled={!corrections.trim()} onClick={() => onSurvey(corrections)} title="带上你写的意见，让架构师重新调查（消耗模型额度）"><StateIcon name="refresh" /> 按意见重新调查</button>
      </div>
    </>
  );
}

function Confirmed({ view }: { view: ImportView }) {
  const { report, answers, corrections } = view.state;
  if (report.questions.length === 0 && !corrections) return null;
  return (
    <details className="chat-fold">
      <summary>你的回答</summary>
      <div className="import-report">
        <ul>{report.questions.map((q) => <li key={q.question}>{q.question} → <b>{answers[q.question] ?? "未知"}</b></li>)}</ul>
        {corrections && <p style={{ whiteSpace: "pre-wrap" }}>更正：{corrections}</p>}
      </div>
    </details>
  );
}

function SameModel({ view }: { view: ImportView }) {
  return <div className="note warn">{view.same_model.join("；")}。同一个模型看法容易一样，核对的独立性会打折扣；想更可靠，在“模型”页给它们换成不同的模型{view.state.step === "done" ? "再开始" : ""}。</div>;
}

/** 开发和测试的独立核对。没有一致的排在前面、默认展开，留给你定。 */
function Reviews({ view, done }: { view: ImportView; /** 已经合并，只回看 */ done?: boolean }) {
  const { reviews, response, revised, step } = view.state;
  if (reviews.length === 0) return null;
  const open = unresolved;
  const status = (r: ImportReview) => r.error ? "没核对成" : r.ok ? "没有意见" : r.settled ? "提过意见，改后确认解决" : r.recheck ? "仍有分歧" : "有意见，等架构师处理";
  return (
    <div className="import-reviews">
      <b>开发和测试的独立核对</b>
      <div className="hint">他们先在没有草稿的版本上自己看代码得出结论，再对照文档；互相看不到意见，也没看过架构师的报告和理由。</div>
      {!done && view.same_model.length > 0 && <SameModel view={view} />}
      {revised && step === "review" && <div className="note warn">核对之后又按你的意见改过，改动的部分没有再核对。</div>}
      {[...reviews].sort((a, b) => Number(open(b)) - Number(open(a))).map((r) => (
        <details key={r.role} className="chat-fold" open={open(r)}>
          <summary><StateIcon name={open(r) ? "alert" : "check-circle"} label={status(r)} /> {r.role}：{status(r)}{r.by && <span className="hint"> {r.by}</span>}</summary>
          <div className="import-report">
            {r.error ? <p style={{ whiteSpace: "pre-wrap" }}>{r.error}{!done && "\n可以点“重新核对”再试，也可以就这样由你自己看。"}</p> : <>
              {r.recheck && <div><b>改完后再看一次</b><Md text={r.recheck} compact /></div>}
              <div><b>{r.ok ? "核对结果" : "提出的意见"}</b><Md text={r.text} compact /></div>
              <details><summary>看草稿之前自己得出的结论</summary><Md text={r.own} compact /></details>
            </>}
          </div>
        </details>
      ))}
      {response && <details className="chat-fold" open={reviews.some((r) => open(r) && !r.error)}><summary>架构师的逐条答复（核对的角色没有看到）</summary><div className="import-report"><Md text={response} compact /></div></details>}
    </div>
  );
}

const CHANGE: Record<string, string> = { A: "新增", M: "修改", D: "删除" };

function Changes({ changes }: { changes: ImportView["changes"] }) {
  if (changes.files.length === 0 && changes.framework === 0) return null;
  return (
    <details className="chat-fold" open>
      <summary>接入分支上的改动（{changes.files.length} 个文件，另有框架副本 {changes.framework} 个文件）</summary>
      <div className="import-report">
        <ul>{changes.files.map((f) => <li key={f.path}><span className="hint">{CHANGE[f.status] ?? f.status}</span> {f.path}</li>)}</ul>
        <Diff text={changes.diff} />
      </div>
    </details>
  );
}

function Outcomes({ outcomes, touched }: { outcomes: ImportOutcome[]; touched: string[] }) {
  return (
    <>
      {outcomes.map((o, i) => (
        <details key={i} className="chat-fold" open={o.status !== "passed" && o.status !== "skipped"}>
          <summary>
            <StateIcon name={o.status === "passed" ? "check-circle" : o.status === "skipped" ? "circle" : "alert"} label={STATUS[o.status]} /> {KIND[o.kind] ?? o.kind}：<code>{o.command}</code>
            <span className="hint"> {STATUS[o.status]}{o.exit_code ? `，退出码 ${o.exit_code}` : ""}{o.duration_ms > 0 ? `，${(o.duration_ms / 1000).toFixed(1)} 秒` : ""}</span>
          </summary>
          <div className="import-report">
            <Lines title={`每次都失败（${o.failing.length}）`} items={o.failing} />
            {o.missing.length > 0 && <p>这台电脑缺：{o.missing.join("、")}</p>}
            <Lines title={`时好时坏（${o.flaky.length}）`} items={o.flaky} />
            {o.output && <pre>{o.output}</pre>}
          </div>
        </details>
      ))}
      {touched.length > 0 && <div className="hint">运行命令会改动或产生这些没被忽略的文件（已还原）：{touched.join("、")}</div>}
    </>
  );
}
