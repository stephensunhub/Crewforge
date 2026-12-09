// 总体设计：项目级的技术栈和总体架构。读 docs/技术设计/总体设计.md，左边按小节列出，中间看某一节。
import { Md } from "../common";
import type { DocFile } from "./types";

export const OVERALL_PATH = "docs/技术设计/总体设计.md";

/** section 为空表示全文。 */
export function OverallPage({ file, section }: { file: DocFile | undefined; section: string }) {
  if (!file) {
    return (
      <div className="placeholder">
        <h2>还没有总体设计</h2>
        <div className="hint">
          总体设计是项目级的：用什么语言、什么版本、什么框架，整体由哪些部分组成。它只能在右边的架构会话里定：和架构师讨论，它写出来后你看过改动、同意，才写进项目。之后要改架构也从这里进。
        </div>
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
        <div className="hint">项目级的，需求不能改；要改架构，在右边的架构会话里和架构师说。架构图后续由系统按“总体架构”里的组成表生成。</div>
      </div>
    </>
  );
}
