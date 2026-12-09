// 规范页：本项目的约定、通用协议、门禁状态。只读。
import { Md } from "../common";
import type { Standards } from "./types";

const TONE: Record<string, string> = { 已接入: "done", 待定: "attention" };

/** 结构自检页的路径 */
export const CHECK = "~check";

/** 结构自检：项目自己的 check_links.py 的结果，和框架副本的版本。 */
function StructurePage({ standards }: { standards: Standards }) {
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
            <tr><td>检查结果</td><td>{!s.ran ? <span className="nav-state attention">没有运行</span> : s.ok ? <span className="nav-state done">通过</span> : <span className="nav-state attention">有 {s.problems.length} 项问题</span>}</td></tr>
          </tbody>
        </table>
        {s.problems.length > 0 && <ul className="check-problems">{s.problems.map((p) => <li key={p}>{p}</li>)}</ul>}
        {s.note && <div className={`note ${s.ran && s.ok ? "ok" : "warn"}`}>{s.note}</div>}
        <div className="hint">检查用例、任务、设计、地图和总体设计之间的引用和格式，只读，不会改任何文件。Crewforge 依赖这些格式才能正确显示；有问题时先改对，再继续做需求。结果是读取这一刻主目录里的文件。框架副本过期时，新版带有更多检查，升级功能还没有做。</div>
      </div>
    </>
  );
}

/** path 为空表示门禁状态。 */
export function StandardsPage({ standards, path }: { standards: Standards; path: string }) {
  if (path === CHECK) return <StructurePage standards={standards} />;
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
            <thead><tr><th>门禁</th><th>状态</th><th>说明</th></tr></thead>
            <tbody>
              {standards.gates.map((g) => (
                <tr key={g.name}>
                  <td>{g.label}</td>
                  <td><span className={`nav-state ${TONE[g.status] ?? ""}`}>{g.status || "没写结论"}</span></td>
                  <td>{g.note}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {standards.skips.length > 0 && (
          <table className="md-table">
            <thead><tr><th>登记的跳过</th><th>原因</th><th>负责人</th><th>到期</th></tr></thead>
            <tbody>
              {standards.skips.map((s) => <tr key={s.path}><td>{s.path}</td><td>{s.reason}</td><td>{s.owner}</td><td>{s.until}</td></tr>)}
            </tbody>
          </table>
        )}
        <div className="hint">这里显示主目录配置里写的状态，不代表检查刚运行过或通过了。“已接入”的由 scripts/ 下的脚本拦，其余靠角色照做和你复核。</div>
      </div>
    </>
  );
}
