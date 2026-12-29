// 集成测试：整理和确认清单（有哪些端、怎么算启动好了），开测前给你看会测什么、哪些测不了。见 docs/design-integration-test.md。
import { useEffect, useState } from "react";
import { Modal, StateIcon } from "../common";
import type { AiPreview, IntegrationView } from "./types";

export type AiScope = { requirement?: string; case?: string };
const KIND: Record<string, string> = { web: "网页", api: "后端接口", cli: "命令行", mobile: "手机应用", desktop: "桌面应用" };
const HOW: Record<string, string> = { register: "AI 自己注册", login: "你先在浏览器里登录好", secret: "密钥，还不支持" };
const CAN = ["web", "api"];

/** 还没有清单时的说明，或等你确认的草稿。 */
export function ManifestCard({ view, busy, drafting, hasCases, onDraft, onEnable }: { view: IntegrationView; busy: boolean; drafting: boolean; hasCases: boolean; onDraft: (env: string, comment: string) => void; onEnable: () => void }) {
  const [comment, setComment] = useState("");
  const [answers, setAnswers] = useState<Record<string, string>>({});
  if (drafting) return <div className="note"><StateIcon name="spinner" label="正在执行" spin /> 正在工作（架构师和测试各自整理清单并比对，或在整理需求、看门禁，同时只做一件）。</div>;
  const error = view.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>{view.error}</div>;
  const m = view.draft;
  if (!m) return <>
    {error}
    {!view.ready && hasCases && <div className="note">
      <b>先整理一份集成测试清单，AI 才能测。</b>里面写清楚产品有哪些端（网页、后端接口、手机应用……）、怎么算启动好了、用什么账号、每个业务功能在哪个端测。有了它，产品没起来时会直接告诉你，不花钱。架构师和测试各写一份，系统比对，你确认一次。只看不改，会用一点模型额度。
      <div><button className="btn primary" disabled={busy} onClick={() => onDraft("", "")}><StateIcon name="arch" /> 整理集成测试清单</button></div>
    </div>}
  </>;
  const c = view.compared;
  const single = Object.entries(m.cases ?? {}).filter(([k]) => k.startsWith("C-"));
  const env = view.draft_env;
  const missing = m.missing ?? [];
  const answered = missing.filter((q) => answers[q]?.trim()).map((q) => `问：${q}\n答：${answers[q].trim()}`);
  const said = [...answered, comment.trim()].filter(Boolean).join("\n");
  return (
    <div className="ask">
      <div className="ask-head"><b>{env ? `测试环境“${env}”` : "集成测试清单"}{missing.length ? "还差几件事要问你" : "整理好了，请确认"}</b></div>
      {error}
      {missing.length > 0 && <div className="note warn">
        {missing.map((q) => <label key={q} style={{ display: "block", marginBottom: 6 }}>{q}<textarea rows={1} value={answers[q] ?? ""} onChange={(e) => setAnswers((a) => ({ ...a, [q]: e.target.value }))} /></label>)}
        <div className="btns"><button className="btn primary" disabled={busy || !answered.length} onClick={() => onDraft(env, said)}><StateIcon name="refresh" /> 按回答重新整理</button><span className="hint">暂时不知道的可以留空；问题都解决了才能启用。不要在这里写密码。</span></div>
      </div>}
      {!c || c.missing
        ? <div className="note warn">测试没能独立写一份来比对{c?.missing ? `：${c.missing}` : ""}。确认前请自己对照一遍，或重新整理。</div>
        : c.left.length > 0
        ? <div className="note warn"><b>两份核对后还有 {c.left.length} 处不同，请你看一下：</b><ul>{c.left.map((d) => <li key={d}>{d}</li>)}</ul></div>
        : <div className="note ok">架构师和测试各写了一份，系统逐项比对{c.explained ? "有不同，架构师对照文档改过后一致" : "完全一致"}。</div>}
      {c?.explained && <details className="chat-fold" open={c.left.length > 0}><summary>架构师逐条核对的说明</summary><div style={{ whiteSpace: "pre-wrap" }}>{c.explained}</div></details>}
      <table className="md-table case-table"><thead><tr><th>在哪测</th><th>种类</th><th>地址</th><th>账号</th><th>业务功能</th></tr></thead><tbody>
        {m.surfaces.map((s) => (
          <tr key={s.name}>
            <td><b>{s.name}</b></td>
            <td style={{ whiteSpace: "nowrap" }}>{KIND[s.kind] ?? s.kind}{!CAN.includes(s.kind) && <div className="hint">AI 还不会测</div>}</td>
            <td>{s.url}</td>
            <td>{(s.accounts ?? []).map((a) => <div key={a}>{a}<span className="hint">（{HOW[(m.accounts ?? []).find((x) => x.name === a)?.how ?? ""]}）</span></div>)}</td>
            <td>{Object.entries(m.cases ?? {}).filter(([k, on]) => !k.startsWith("C-") && on.includes(s.name)).map(([f]) => f).join("、") || <span className="hint">—</span>}</td>
          </tr>
        ))}
      </tbody></table>
      <ul>
        {m.environments.map((e) => <li key={e.name}><b>{e.name}</b> 算启动好了要：{e.ready.map((r) => <span key={r.name}>{r.name}（<code>{r.http || r.command}</code>）　</span>)}{e.start_note && <div className="hint">启动：{e.start_note}</div>}</li>)}
        {single.map(([k, on]) => <li key={k}><b>{k}</b> 单独指定：{on.join("、")}</li>)}
        {(m.order ?? []).length > 0 && <li>先后：{m.order!.join(" → ")}</li>}
        {(m.guides ?? []).map((g) => <li key={g}>测试说明：<code>{g}</code> <span className="hint">原文交给 AI 测试员，动手前先看</span></li>)}
        {(m.rules ?? []).map((r) => <li key={r}>规矩：{r}</li>)}
        {Object.entries(m.skip ?? {}).map(([k, why]) => <li key={k}>不测 <b>{k}</b>：{why}</li>)}
      </ul>
      <details className="chat-fold"><summary>看清单原文</summary><pre>{JSON.stringify(m, null, 2)}</pre></details>
      {m.remote
        ? <div className="note warn"><b>这是远程环境。</b>确认后，AI 会在这些地址上像用户一样操作（注册、提交等）：{m.surfaces.map((s) => <div key={s.name}><code>{s.url}</code></div>)}请确认它们是测试环境。</div>
        : <div className="hint">确认后，每次开测前系统会在你的电脑上运行上面的检查命令。产品没启动也可以确认。</div>}
      <div className="btns"><button className="btn primary" disabled={busy || missing.length > 0} onClick={onEnable}><StateIcon name="check" /> 确认并启用</button></div>
      <textarea rows={2} value={comment} onChange={(e) => setComment(e.target.value)} placeholder="哪里不对，写在这里让他们重新整理" />
      <div className="btns"><button className="btn" disabled={busy || !comment.trim()} onClick={() => onDraft(env, said)}><StateIcon name="refresh" /> 按意见重新整理</button>{!comment.trim() && <span className="hint">先在上面写意见</span>}{busy && <span className="hint">正在执行别的，等它结束</span>}</div>
    </div>
  );
}

/** 新建一个本机以外的测试环境：起个名字、说说知道的，其余让 AI 查文档、查不到的来问。 */
export function NewTarget({ onCreate, onClose }: { onCreate: (name: string, about: string) => void; onClose: () => void }) {
  const [name, setName] = useState("");
  const [about, setAbout] = useState("");
  const bad = /[/\\.:]/.test(name) || name.trim() === "本机";
  return (
    <Modal title="新建测试环境" onClose={onClose} width={520}>
      <div className="ai-start">
        <label>名字<input value={name} maxLength={20} onChange={(e) => setName(e.target.value)} placeholder="测试服务器" autoFocus /></label>
        {bad && <div className="hint">不能是“本机”，不能带 / \ . :</div>}
        <label>知道的先写上（可以不写）<textarea rows={4} value={about} onChange={(e) => setAbout(e.target.value)} placeholder="网址、账号怎么来、哪些不能做……不要写密码" /></label>
        <div className="hint">架构师和测试会读项目文档各整理一份，查不到的会列出来问你。现在只支持网页端。会用一点模型额度。</div>
        <div className="btns"><button className="btn primary" disabled={!name.trim() || bad} onClick={() => onCreate(name.trim(), about)}><StateIcon name="arch" /> 开始整理</button></div>
      </div>
    </Modal>
  );
}

/** 开测前确认：先查产品起没起来（不花钱），再说会测几批。 */
export function StartDialog({ what, scope, view, env, onEnv, onPreview, onConfirm, onStart, onClose, onBrowser }: { what: string; scope: AiScope; view: IntegrationView; /** 在哪个环境测，本机是空 */ env: string; onEnv: (env: string) => void; onPreview: (scope: AiScope, left: boolean, env: string) => Promise<AiPreview>; /** 认可这个环境的远程域名 */ onConfirm: (env: string) => Promise<unknown>; onStart: (left: boolean, first: boolean) => void; onClose: () => void; /** 在浏览器里打开要登录的网页 */ onBrowser: (url: string) => void }) {
  const choices = [...(view.ready ? [{ name: "", label: "本机", urls: [] as string[] }] : []), ...view.targets.map((t) => ({ name: t.name, label: t.name, urls: t.urls }))];
  const [left, setLeft] = useState(false);
  const [round, setRound] = useState(0);
  const [found, setFound] = useState<AiPreview | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    let gone = false;
    setFound(null); setError("");
    onPreview(scope, left, env).then((p) => { if (!gone) setFound(p); }, (e) => { if (!gone) setError(String(e)); });
    return () => { gone = true; };
  }, [left, round, env]);
  const total = found?.batches.reduce((n, b) => n + b.count, 0) ?? 0;
  const several = (found?.batches.length ?? 0) > 1;
  return (
    <Modal title={`让 AI 测${what}`} onClose={onClose} width={620}>
      <div className="ai-start">
      {view.targets.length > 0 && <fieldset><legend>测哪个环境</legend>{choices.map((c) => <label key={c.name} style={{ display: "flex", gap: 6 }}><input type="radio" name="env" checked={env === c.name} onChange={() => onEnv(c.name)} /> {c.label} <span className="hint">{c.urls.join("　")}</span></label>)}</fieldset>}
      {env && <div className="note">测的是“{env}”上<b>现在部署的版本</b>。系统查不到它的版本，也不会部署；版本旧的话，失败不一定说明当前代码有问题。</div>}
      {!scope.case && <label className="hint" style={{ display: "flex", gap: 6, alignItems: "center" }}><input type="checkbox" checked={left} onChange={(e) => setLeft(e.target.checked)} /> 只测没测过的和没通过的</label>}
      {!found && !error && <div className="note"><StateIcon name="spinner" label="正在检查" spin /> 正在检查产品起没起来，不花钱。</div>}
      {error && <div className="note warn" style={{ whiteSpace: "pre-wrap" }}>{error}</div>}
      {found && found.unconfirmed.length > 0 && <div className="note warn"><b>这个环境要访问的域名还没在这台电脑上确认过：</b>{found.unconfirmed.map((h) => <div key={h}><code>{h}</code></div>)}确认它们是测试环境，AI 会在上面注册和操作。<div className="btns"><button className="btn primary" onClick={() => void onConfirm(env).then(() => setRound((n) => n + 1), (e) => setError(String(e)))}><StateIcon name="check" /> 确认这些域名</button></div></div>}
      {found && total === 0 && found.unconfirmed.length === 0 && <div className="note warn"><b>现在一条都测不了。</b>没有调用模型，用例原来的结果不变。</div>}
      {found && total > 0 && <>
        <div>会测 <b>{total}</b> 条，分 <b>{found.batches.length}</b> 批，测完一批记一批，中途停下不丢结果。</div>
        <ul className="ai-batches">{found.batches.map((b, i) => <li key={i}>{b.feature} <span className="hint">{b.count} 条 · {b.surfaces.join("、")}</span></li>)}</ul>
        {found.logins.length > 0 && <div className="note warn"><b>开始前请先在浏览器里登录好（登录过的不用再登）：</b><ul>{found.logins.map((l) => <li key={`${l.url} ${l.account}`}>{l.surface}的{l.account} <button className="link" onClick={() => onBrowser(l.url)}>打开 {l.url}</button></li>)}</ul>AI 直接用登录状态，看不到密码。没登录的话，要用它的用例会写“判断不了”。</div>}
      </>}
      {(found?.blocked ?? []).map((b) => (
        <div key={b.reason} className="note warn">
          <b>{b.count} 条测不了：</b>{b.reason}
          {b.start.length > 0 && <div>启动产品（在终端里、项目主目录下，按顺序运行）：{b.start.map((c) => <pre key={c}>{c}</pre>)}{b.note && <span className="hint">{b.note}</span>}</div>}
        </div>
      ))}
      {several && <div className="hint">花多少钱要看用例有多少步骤，现在估不准。建议先测第一批，看看花费再测其余的。</div>}
      <div className="btns">
        {several && <button className="btn primary" onClick={() => onStart(left, true)}><StateIcon name="play" /> 先测第一批（{found!.batches[0].count} 条）</button>}
        {total > 0 && <button className={`btn ${several ? "" : "primary"}`} onClick={() => onStart(left, false)}><StateIcon name="play" /> {several ? "全部测" : "开始测"}</button>}
        {(found || error) && <button className="btn" onClick={() => setRound((n) => n + 1)}><StateIcon name="refresh" /> 再查一遍</button>}
      </div>
      </div>
    </Modal>
  );
}
