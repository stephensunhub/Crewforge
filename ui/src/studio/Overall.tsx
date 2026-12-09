// 总体设计：项目级的技术栈和总体架构。读 docs/技术设计/总体设计.md，左边按小节列出，中间看某一节。
import { Md } from "../common";
import type { DocFile, Summary } from "./types";

/** 草稿来自哪个需求 */
type From = { requirement: string; name: string };

export const OVERALL_PATH = "docs/技术设计/总体设计.md";

/** section 为空表示全文。 */
export function OverallPage({ file, section, existing, onCreate, draftOf }: { file: DocFile | undefined; section: string; /** 有值表示这是还没并进项目的草稿 */ draftOf?: From; /** 已经建过的“项目初始化”需求 */ existing: Summary | undefined; onCreate: () => void }) {
  if (!file) {
    return (
      <div className="placeholder">
        <h2>还没有总体设计</h2>
        <div className="hint">
          总体设计是项目级的：用什么语言、什么版本、什么框架，整体由哪些部分组成。它通过“项目初始化”这个需求定下来：架构师写选型设计，你批准，搭好最小骨架，做完后写进这里。
        </div>
        {existing
          ? <div className="hint">已经有“项目初始化”需求（{existing.id}，{existing.status}），在左边“需求”里继续。</div>
          : <button className="btn primary" onClick={onCreate}>创建“项目初始化”需求</button>}
      </div>
    );
  }
  const picked = file.map.children.find((c) => c.label === section);
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>{picked ? picked.label : "总体设计"}</b><span className="hint">{draftOf ? `草稿 · ${file.path}` : OVERALL_PATH}</span></div>
      </div>
      <div className="center-body">
        {draftOf && <div className="note warn">草稿：这是需求 {draftOf.requirement} {draftOf.name} 的设计里写的总体设计。你批准、需求做完后，系统才把它写进项目；现在要改，在需求的设计里提意见。</div>}
        <Md text={picked ? picked.detail : file.content} />
        <div className="hint">项目级的，需求阶段不改；需求做完时架构师按落地情况更新。架构图后续由系统按“总体架构”里的组成表生成。</div>
      </div>
    </>
  );
}
