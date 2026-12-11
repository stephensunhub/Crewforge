// 规范页：本项目的约定、通用协议、门禁状态。只读。
import { StateIcon, Md, Th } from "../common";
import { Diff } from "./Work";
import { GatesAdvice } from "./Gates";
import type { Standards, UpgradeView } from "./types";

const TONE: Record<string, string> = { 已接入: "done", 待定: "attention" };

const GATE_ICON: Record<string, string> = { 已接入: "check-circle", 待定: "circle" };

/** 结构自检页的路径 */
export const CHECK = "~check";

/** 结构自检：项目自己的 check_links.py 的结果，和框架副本的版本。 */
function StructurePage({ standards, upgrade, onPrepare, onAccept, onDiscard }: { standards: Standards; upgrade: UpgradeView | null; onPrepare: () => void; onAccept: () => void; onDiscard: () => void }) {
  const s = standards.structure;
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>结构自检</b><span className="hint">agent-playbook/scripts/check_links.py</span></div>
      </div>
      <div className="center-body">
        <table className="md-table">
          <tbody>
            <tr><td>框架副本版本</td><td>{s.version || "未知"}{s.outdated && <span className="nav-state attention"> · 内置的是 {s.builtin}，已过期</span>}</td></tr>
            <tr><td>检查结果</td><td>{!s.ran ? <span className="nav-state attention"><StateIcon name="circle" label="没有运行" /></span> : s.ok ? <span className="nav-state done"><StateIcon name="check-circle" label="通过" /></span> : <span className="nav-state attention">有 {s.problems.length} 项问题</span>}</td></tr>
          </tbody>
        </table>
        {s.problems.length > 0 && <ul className="check-problems">{s.problems.map((p) => <li key={p}>{p}</li>)}</ul>}
        {s.note && <div className={`note ${s.ran && s.ok ? "ok" : "warn"}`}>{s.note}</div>}
        {upgrade && upgrade.files.length > 0 ? (
          <section className="chat-card">
            <b title="升级框架副本，还没写进项目"><StateIcon name="upload" label="升级框架副本" /> {upgrade.builtin} <StateIcon name="pencil" label={`改了 ${upgrade.files.length} 个文件，还没写进项目`} />{upgrade.files.length}</b>
            <div className="hint">{upgrade.files.join("、")}</div>
            {upgrade.notes.map((n) => <div key={n} className="note warn">{n}</div>)}
            {upgrade.problems.length > 0 && (
              <div className="note warn">升级后的结构检查发现这些问题（项目里原来就有，不影响合并，合并后自己改）：
                <ul className="check-problems">{upgrade.problems.map((p) => <li key={p}>{p}</li>)}</ul>
              </div>
            )}
            <Diff text={upgrade.diff} />
          </section>
        ) : upgrade?.outdated ? (
          <section className="chat-card">
            <b>框架副本有新版 {upgrade.builtin}（项目里是 {upgrade.version || "未知"}）</b>
            <div className="hint">升级会在单独的分支上换好新版：换掉 agent-playbook/ 下的文件、改接入记录里的版本、在入口文档里补新约定、让 scripts/check 带上链接检查（旧的项目本地检查脚本会换成框架里的）。改动列给你看，同意后才合并；不经过模型。</div>
          </section>
        ) : null}
        <div className="hint">检查用例、任务、设计、地图和总体设计之间的引用和格式，只读，不会改任何文件。Crewforge 依赖这些格式才能正确显示；有问题时先改对，再继续做需求。结果是读取这一刻主目录里的文件。</div>
      </div>
      {upgrade && upgrade.files.length > 0 ? (
        <div className="next-bar">
          <div>升级到 {upgrade.builtin} 的改动在上面，看过没问题就写进项目。</div>
          <div className="studio-actions">
            <button className="btn primary" onClick={onAccept} title="看过了，写进项目" aria-label="看过了，写进项目"><StateIcon name="check-circle" /> 写进项目</button>
            <button className="btn" onClick={onDiscard} title="放弃升级" aria-label="放弃升级"><StateIcon name="undo" /> 放弃升级</button>
          </div>
        </div>
      ) : upgrade?.outdated ? (
        <div className="next-bar">
          <div>框架副本有新版 {upgrade.builtin}，可以升级。</div>
          <div className="studio-actions"><button className="btn primary" onClick={onPrepare} title={`准备升级到 ${upgrade.builtin}`} aria-label={`准备升级到 ${upgrade.builtin}`}><StateIcon name="upload" /> 准备升级到 {upgrade.builtin}</button></div>
        </div>
      ) : null}
    </>
  );
}

/** path 为空表示门禁状态。 */
export function StandardsPage({ standards, path, upgrade, projectId, onPrepare, onAccept, onDiscard, onGatesApplied, onGoScaffold, onError }: { standards: Standards; path: string; upgrade: UpgradeView | null; projectId: string; onPrepare: () => void; onAccept: () => void; onDiscard: () => void; /** 门禁建议交给开发后 */ onGatesApplied: () => void; /** 去“总体设计”建骨架需求 */ onGoScaffold: () => void; onError: (e: unknown) => void }) {
  if (path === CHECK) return <StructurePage standards={standards} upgrade={upgrade} onPrepare={onPrepare} onAccept={onAccept} onDiscard={onDiscard} />;
  if (path) {
    const doc = standards.docs.find((d) => d.path === path);
    if (!doc) return <div className="center-body"><div className="hint">这个文件不在项目主目录里了。</div></div>;
    return (
      <>
        <div className="center-head">
          <div className="center-title"><b>{doc.path.split("/").pop()!.replace(/\.md$/, "")}</b><span className="hint">{doc.path}</span></div>
        </div>
        <div className="center-body">
          <Md text={doc.content} />
          {doc.group === "通用协议" && <div className="hint">框架副本{standards.version && `（版本 ${standards.version}）`}。项目与它不同的地方写在 AGENTS.md。</div>}
        </div>
      </>
    );
  }
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>门禁状态</b><span className="hint">quality-gates.json</span></div>
      </div>
      <div className="center-body">
        {standards.problem ? <div className="note warn">{standards.problem}</div> : (
          <table className="md-table">
            <thead><tr><Th icon="shield" label="门禁" /><Th icon="check-circle" label="状态" /><Th icon="doc" label="说明" /></tr></thead>
            <tbody>
              {standards.gates.map((g) => (
                <tr key={g.name}>
                  <td>{g.label}</td>
                  <td><span className={`nav-state ${TONE[g.status] ?? ""}`}>{GATE_ICON[g.status] ? <StateIcon name={GATE_ICON[g.status]} label={g.status} /> : g.status || <StateIcon name="circle" label="没写结论" />}</span></td>
                  <td>{g.note}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {standards.skips.length > 0 && (
          <table className="md-table">
            <thead><tr><Th icon="next" label="登记的跳过" /><Th icon="chat" label="原因" /><Th icon="person" label="负责人" /><Th icon="calendar" label="到期" /></tr></thead>
            <tbody>
              {standards.skips.map((s) => <tr key={s.path}><td>{s.path}</td><td>{s.reason}</td><td>{s.owner}</td><td>{s.until}</td></tr>)}
            </tbody>
          </table>
        )}
        {!standards.problem && <GatesAdvice projectId={projectId} pending={standards.gates.some((g) => g.status !== "已接入")} unitReady={standards.gates.some((g) => g.name === "unit" && g.status === "已接入")} onGoScaffold={onGoScaffold} onApplied={onGatesApplied} onError={onError} />}
        <div className="hint">这里显示主目录配置里写的状态，不代表检查刚运行过或通过了。“已接入”的由 scripts/ 下的脚本拦，其余靠角色照做和你复核。</div>
      </div>
    </>
  );
}
