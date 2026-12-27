// 单元测试页：项目的测试代码。上面跑整套，下面按“模块 → 文件 → 测试”列出，每一级都能单独跑。
// 跑单元测试只在这一页，业务用例页不再有（见 docs/design-test-runner.md 第 3.3 节）。
// 还没有测试清单时，让架构师读现有脚本整理一份，你确认后系统先验证再启用。
import { useMemo, useState } from "react";
import { StateIcon } from "../common";
import { OutcomeBar, OutcomeFilter, type Outcome } from "./Outcomes";
import { TestProgress } from "./Progress";
import type { LastRun, UnitDetail, UnitManifest, UnitPick, UnitTest } from "./types";

const FAILED = "失败";
const time = (at: number) => new Date(at).toLocaleString("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
const took = (ms: number) => (ms < 1000 ? `${ms} 毫秒` : `${(ms / 1000).toFixed(1)} 秒`);
/** 类名不带包名；路径只留文件名 */
const short = (group: string) => (group.includes("/") || /\.(py|[mc]?js|jsx|[mc]?ts|tsx|dart|rb|php)$/.test(group) ? group.split("/").pop() : group.split(".").pop()) || group;

function Mark({ t }: { t: UnitTest }) {
  const tone = t.result === FAILED ? "bad" : !t.result || t.result === "跳过" ? "" : t.stale || t.result === "重跑后通过" ? "attention" : "done";
  const icon = t.result === FAILED ? "x" : !t.result ? "circle" : t.result === "跳过" ? "next" : "check-circle";
  const label = !t.result ? "没跑过" : `${t.inherited ? "沿用主目录的结果：" : ""}${t.result}${t.stale ? "，之后代码改过，没再跑" : ""}`;
  return <span className={`nav-state ${tone}`} title={label}><StateIcon name={icon} label={label} /></span>;
}

const KINDS: (Omit<Outcome, "n"> & { of: (t: UnitTest) => boolean })[] = [
  { key: "failed", label: "没通过", tone: "bad", of: (t) => t.result === FAILED },
  { key: "stale", label: "改过没再跑", tone: "attention", of: (t) => t.stale },
  { key: "flaky", label: "重跑后才通过", tone: "attention", of: (t) => t.result === "重跑后通过" },
  { key: "passed", label: "通过", tone: "done", of: (t) => t.result === "通过" },
  { key: "skipped", label: "跳过", tone: "idle", of: (t) => t.result === "跳过" || t.excluded },
  { key: "never", label: "没跑过", tone: "idle", of: () => true },
];
/** 一条只算一类：从上往下第一个对得上的 */
const kindOf = (t: UnitTest) => KINDS.find((k) => k.of(t))!.key;
const outcomes = (tests: UnitTest[]): Outcome[] => KINDS.map(({ key, label, tone }) => ({ key, label, tone, n: tests.filter((t) => kindOf(t) === key).length }));
/** 一次最多列这么多条，再多就先搜 */
const MOST = 500;

/** 项目自己的整套测试命令：命令、上次的总结果、是不是正在跑 */
export interface Suite { command: string; last: LastRun | null; running: boolean; /** 现在不能跑的原因 */ blocked: string }

export function UnitTests({ detail, workspace, onWorkspace, suite, onRunAll, onStopAll, onRun, onStop, onDraft, onEnable }: {
  detail: UnitDetail;
  /** 看哪里的代码：空是主目录，否则是需求或对话 */
  workspace: string;
  onWorkspace: (workspace: string) => void;
  suite: Suite;
  onRunAll: () => void;
  onStopAll: () => void;
  onRun: (pick: UnitPick) => void;
  onStop: () => void;
  onDraft: (comment: string) => void;
  onEnable: () => void;
}) {
  const { view, running, drafting } = detail;
  const [query, setQuery] = useState("");
  const [kind, setKind] = useState("");
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const flat = useMemo(() => view.suites.flatMap((s) => s.modules.flatMap((m) => m.groups.flatMap((g) => g.tests.map((t) => ({ pick: { suite: s.name, module: m.module, group: g.group, name: t.name }, t }))))), [view.suites]);
  const failed = flat.filter((x) => x.t.result === FAILED);
  const affected = flat.filter((x) => x.t.affected);
  const place = detail.places.find((p) => p.workspace === workspace);
  const word = query.trim().toLowerCase();
  const matched = word ? flat.filter((x) => `${x.pick.group}#${x.pick.name}`.toLowerCase().includes(word)) : flat;
  const listing = !!word || !!kind;
  const hits = listing ? matched.filter((x) => !kind || kindOf(x.t) === kind) : [];
  const busy = running || drafting || suite.running;

  const run = (pick: UnitPick, label: string) => <button className="link" disabled={busy} onClick={(e) => { e.preventDefault(); e.stopPropagation(); onRun(pick); }} title={busy ? "正在执行，等它结束" : label} aria-label={label}><StateIcon name="play" /></button>;
  const row = (pick: UnitPick, t: UnitTest, full: boolean) => (
    <div key={`${pick.group}#${t.name}`} className="unit-row">
      <Mark t={t} />
      <span className="unit-name" title={`${pick.group}#${t.name}`}>{full && <span className="hint">{short(pick.group)} · </span>}{t.name}{t.excluded && <span className="hint">（登记过，跑整个文件时跳过）</span>}
        {t.message && <details className="chat-fold"><summary>{t.result === FAILED ? "为什么没过" : "第一次没过的原因"}</summary><pre>{t.message}</pre></details>}
      </span>
      <span className="hint">{t.at > 0 && `${time(t.at)} · ${took(t.ms)}`}</span>
      {run(pick, `只跑 ${t.name}`)}
    </div>
  );

  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>单元测试</b><span className="hint">{view.ready ? `${flat.length} 条` : "还没有接入，先整理测试清单"}</span></div>
        <div className="studio-actions">
          {view.ready && <input value={query} onChange={(e) => setQuery(e.target.value)} placeholder="搜文件或测试名" aria-label="搜文件或测试名" />}
          {(detail.places.length > 0 || workspace) && <select value={workspace} onChange={(e) => onWorkspace(e.target.value)} aria-label="在哪里跑" title="在哪里跑：主目录，或某个需求自己的工作区">
            <option value="">主目录</option>
            {detail.places.map((p) => <option key={p.workspace} value={p.workspace}>{p.label}</option>)}
            {workspace && !place && <option value={workspace}>{workspace}</option>}
          </select>}
          {suite.command && !workspace && <button className="btn primary" disabled={busy || !!suite.blocked} onClick={onRunAll} title={suite.blocked || (busy ? "正在执行，等它结束" : `跑项目的整套单元测试：${suite.command}。不花额度，大项目要十几分钟`)}><StateIcon name="play" /> 跑整套</button>}
        </div>
      </div>
      <div className="center-body unit-page">
        {workspace && view.ready && <div className="note">现在看的是<b>{place?.label ?? workspace}</b>自己的代码。它没改到的模块沿用主目录的结果，“受影响的”只算它改到的模块和用到这些模块的。{affected.length === 0 && failed.length === 0 && "现在没有要跑的。"}</div>}
        {suite.running && <div className="note"><StateIcon name="spinner" label="正在执行" spin /> 正在跑整套。有别的测试在跑时先排队。<button className="btn danger" style={{ marginLeft: 8 }} onClick={onStopAll} title="停止" aria-label="停止整套单元测试"><StateIcon name="stop" /> 停止</button><TestProgress thread="unit-test" /></div>}
        {!workspace && !suite.running && suite.last && <div className={`note ${suite.last.ok ? "" : "warn"}`} style={{ whiteSpace: "pre-wrap" }}><b>上次整套</b>（{time(suite.last.at)}）：{suite.last.summary}
          {suite.last.detail && <details className="chat-fold"><summary>查看哪里没过</summary><pre>{suite.last.detail}</pre></details>}
        </div>}
        {running && <div className="note"><StateIcon name="spinner" label="正在执行" spin /> {view.ready ? "正在跑。有别的测试在跑时先排队。" : "正在验证清单：列出测试、单独跑一条、再跑一条不存在的看会不会误报。"}<button className="btn danger" style={{ marginLeft: 8 }} onClick={onStop} title="停止" aria-label="停止"><StateIcon name="stop" /> 停止</button><TestProgress thread="unit-pick" /></div>}
        {drafting && <div className="note"><StateIcon name="spinner" label="正在执行" spin /> 正在工作（架构师和测试各自整理清单并比对，或在整理需求、看门禁，同时只做一件）。</div>}
        {!running && view.last && view.ready && (
          <div className={`note ${view.last.ok ? "" : "warn"}`}><b>上次单独跑</b>（{time(view.last.at)}）：{view.last.summary}
            {view.last.detail && <details className="chat-fold"><summary>查看输出</summary><pre>{view.last.detail}</pre></details>}
          </div>
        )}
        {view.script_changed && <div className="note warn">{view.script_changed} 在整理清单之后改过，清单可能不全了。<button className="btn" disabled={busy} onClick={() => onDraft(`${view.script_changed} 改过，请对照现在的内容重新整理。`)}><StateIcon name="refresh" /> 重新整理</button></div>}
        {!busy && view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{view.error}</div>}
        {view.draft ? <Draft draft={view.draft} compared={view.compared} busy={busy} onEnable={onEnable} onDraft={onDraft} />
          : !view.ready && !view.wired ? (
            <div className="note"><b>项目还没有单元测试。</b>在“总体设计”里创建骨架需求，架构师搭好测试框架时会一起写好测试清单，合并后这里直接能用，不用另外整理。</div>
          ) : !view.ready && !drafting && (
            <div className="note">
              <b>还不能单独跑测试。</b>先让架构师和测试各自读一遍现有的测试脚本，整理出要准备什么环境、跳过哪些、每种框架怎么跑；两份由系统逐项比对，防止漏掉。只看不改，会用一点模型额度。你确认后系统会先验证，再写进项目的 unit-tests.json。
              <div><button className="btn primary" disabled={busy} onClick={() => onDraft("")}><StateIcon name="arch" /> 让架构师整理测试清单</button></div>
            </div>
          )}
        {flat.length > 0 && <OutcomeFilter all={matched.length} items={outcomes(matched.map((x) => x.t))} picked={kind} onPick={setKind} />}
        {(failed.length > 0 || affected.length > 0) && <div className="unit-quick">
          {failed.length > 0 && <button className="btn" disabled={busy} onClick={() => onRun({ suite: "", module: "", group: "", name: "", only: "failed" })} title={busy ? "正在执行，等它结束" : "只跑上次没通过的，改完先确认它们过了"}><StateIcon name="play" /> 只跑没通过的 {failed.length} 条</button>}
          {affected.length > 0 && affected.length < flat.length && <button className="btn" disabled={busy} onClick={() => onRun({ suite: "", module: "", group: "", name: "", only: "changed" })} title={busy ? "正在执行，等它结束" : workspace ? "它改到的模块，和用到这些模块的，还没在这里跑过或之后又改过的" : "上次跑过之后，自己或用到的模块改过的，加上还没跑过的。改了公共模块时会比较多"}><StateIcon name="play" /> 只跑受影响的 {affected.length} 条</button>}
        </div>}
        {listing ? <section>
          {hits.length === 0 && <div className="hint">没有找到。</div>}
          {hits.slice(0, MOST).map((x, i) => <div key={`${x.pick.suite}/${x.pick.module}/${x.pick.group}#${x.t.name}`}>
            {(i === 0 || hits[i - 1].pick.group !== x.pick.group || hits[i - 1].pick.module !== x.pick.module) && <div className="unit-file" title={x.pick.group}><b>{short(x.pick.group)}</b><span className="hint">{x.pick.module}</span></div>}
            {row(x.pick, x.t, false)}
          </div>)}
          {hits.length > MOST && <div className="hint">还有 {hits.length - MOST} 条没列出来，搜文件或测试名缩小范围。</div>}
        </section> : <>
          {failed.length > 0 && <section><h3 className="ses-h">没通过的 {failed.length} 条</h3>{failed.map((x) => row(x.pick, x.t, true))}</section>}
          {view.suites.map((s) => (
            <section key={s.name}>
              <h3 className="ses-h">{s.name}{s.framework && <span className="hint"> {s.framework}</span>}</h3>
              {!s.supported && <div className="hint">还不能单独跑，之后支持；现在仍随整套测试一起跑。</div>}
              {s.supported && s.listing && <div className="hint"><StateIcon name="spinner" label="正在更新列表" spin /> {s.modules.length === 0 ? "正在列出测试，可能要先编译。" : "代码改过，正在后台更新列表，先显示上次的。"}</div>}
              {s.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{s.error}</div>}
              {s.modules.map((m) => {
                const id = `${s.name}/${m.module}`;
                return (
                  <details key={id} className="unit-module" open={!!open[id]} onToggle={(e) => { const on = e.currentTarget.open; if (e.target === e.currentTarget) setOpen((o) => ({ ...o, [id]: on })); }}>
                    <summary><b>{m.module || "全部文件"}</b><span className="hint">{m.groups.reduce((n, g) => n + g.tests.length, 0)} 条</span><OutcomeBar items={outcomes(m.groups.flatMap((g) => g.tests))} />{(m.module || s.framework === "vitest") && run({ suite: s.name, module: m.module, group: "", name: "" }, m.module ? `跑整个模块 ${m.module}` : `跑${s.name}的全部测试`)}</summary>
                    {open[id] && m.groups.map((g) => (
                      <details key={g.group} className="unit-group">
                        <summary title={g.group}><span>{short(g.group)}</span><span className="hint">{g.tests.length === 0 ? "测试是继承来的，跑过才列得出" : `${g.tests.length} 条`}</span>{g.tests.length > 0 && <OutcomeBar items={outcomes(g.tests)} />}{run({ suite: s.name, module: m.module, group: g.group, name: "" }, `跑整个文件 ${short(g.group)}`)}</summary>
                        {g.tests.map((t) => row({ suite: s.name, module: m.module, group: g.group, name: t.name }, t, false))}
                      </details>
                    ))}
                  </details>
                );
              })}
            </section>
          ))}
        </>}
        {view.ready && workspace && <div className="hint">跑的是这个工作区现在的代码，含没提交的改动。这里的结果不影响合并：合并前仍会跑整套。</div>}
        {view.ready && !workspace && <div className="hint">跑的是主目录现在的代码，含没提交的改动。“跑整套”用的是项目自己的脚本，跑完会更新 Maven 和 Vitest 测试每一条的结果（Vitest 由系统再跑一遍，只要几秒）；别的框架只有总结果。这里的结果不影响合并：需求合并前仍会跑整套。</div>}
      </div>
    </>
  );
}

/** 等你确认的清单：用白话列出会做什么，原文收起来。 */
function Draft({ draft, compared, busy, onEnable, onDraft }: { draft: UnitManifest; compared: UnitDetail["view"]["compared"]; busy: boolean; onEnable: () => void; onDraft: (comment: string) => void }) {
  const [comment, setComment] = useState("");
  const later = (f?: string) => f === "flutter";
  return (
    <div className="ask">
      <div className="ask-head"><b>架构师整理好了测试清单，请确认</b>{draft.from && <span className="hint">整理自 {draft.from.script}</span>}</div>
      {!compared || compared.missing
        ? <div className="note warn">{compared ? `测试没能独立写一份来比对：${compared.missing}` : "这份清单只有架构师整理，没有和测试独立写的比对过。"}确认前请自己对照一遍脚本，或重新整理。<button className="btn" disabled={busy} onClick={() => onDraft("")}><StateIcon name="refresh" /> 重新整理并比对</button></div>
        : compared.left.length > 0
        ? <div className="note warn"><b>测试也独立写了一份，核对后还有 {compared.left.length} 处不同，请你看一下：</b><ul>{compared.left.map((d) => <li key={d}>{d}</li>)}</ul></div>
        : <div className="note ok">测试也独立写了一份，系统逐项比对{compared.explained ? "有不同，架构师对照脚本改过后一致" : "完全一致"}。</div>}
      {compared?.explained && <details className="chat-fold" open={compared.left.length > 0}><summary>架构师逐条核对的说明</summary><div style={{ whiteSpace: "pre-wrap" }}>{compared.explained}</div></details>}
      <ul>
        {(draft.env ?? []).map((e) => <li key={e.name}>每次运行前取 <b>{e.name}</b>：<code>{e.command}</code>{e.secret && "（密码，不会写进任何记录）"}</li>)}
        {draft.suites.map((s) => (
          <li key={s.name}><b>{s.name}</b>：{s.framework || (s.one ?? []).join(" ")}，目录 {s.dir}{later(s.framework) && "（先登记，之后才能单独跑）"}
            <ul>
              {(s.prepare ?? []).map((p) => <li key={p}>先运行 <code>{p}</code></li>)}
              {(s.exclude ?? []).map((x) => <li key={x}>跳过 <code>{x}</code></li>)}
              {Object.entries(s.retry ?? {}).map(([k, n]) => <li key={k}><code>{k}</code> 失败时最多重跑 {n} 次，会标明</li>)}
              {(s.only_when_changed ?? []).length > 0 && <li>只在改到 {s.only_when_changed!.join("、")} 时跑</li>}
            </ul>
          </li>
        ))}
        {(draft.checks ?? []).map((c) => <li key={c.name}>不是测试的检查：{c.name}（<code>{c.command}</code>）</li>)}
      </ul>
      <details className="chat-fold"><summary>看清单原文</summary><pre>{JSON.stringify(draft, null, 2)}</pre></details>
      <div className="hint">确认后系统会真的运行上面的命令来验证，通过了才写进项目并提交。没通过不会改你的项目。</div>
      <div className="btns"><button className="btn primary" disabled={busy} onClick={onEnable}><StateIcon name="check" /> 确认：验证并启用</button></div>
      <div className="row"><input value={comment} onChange={(e) => setComment(e.target.value)} placeholder="哪里不对，让架构师改" aria-label="给架构师的意见" /><button className="btn" disabled={busy || !comment.trim()} onClick={() => { onDraft(comment); setComment(""); }}><StateIcon name="send" /> 让架构师改</button></div>
    </div>
  );
}
