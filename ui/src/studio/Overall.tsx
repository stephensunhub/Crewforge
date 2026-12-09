// 总体设计：项目级的技术栈和总体架构。读 docs/技术设计/总体设计.md，左边按小节列出，中间看某一节。
import { Md } from "../common";
import type { DocFile } from "./types";

export const OVERALL_PATH = "docs/技术设计/总体设计.md";

/** section 为空表示全文。 */
export function OverallPage({ file, section, onPrepare }: { file: DocFile | undefined; section: string; onPrepare: () => void }) {
  if (!file) {
    return (
      <div className="placeholder">
        <h2>还没有总体设计</h2>
        <div className="hint">总体设计是项目级的：用什么语言、什么版本、什么框架，以及整体由哪些部分组成。在右边“准备”里和架构师讨论，确认后写进这里。</div>
        <button className="btn primary" onClick={onPrepare}>开始项目准备</button>
      </div>
    );
  }
  const picked = file.map.children.find((c) => c.label === section);
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>{picked ? picked.label : "总体设计"}</b><span className="hint">{OVERALL_PATH}</span></div>
      </div>
      <div className="center-body">
        <Md text={picked ? picked.detail : file.content} />
        <div className="hint">项目级的，需求阶段不改；需求做完时架构师按落地情况更新。架构图后续由系统按“总体架构”里的组成表生成。</div>
      </div>
    </>
  );
}
