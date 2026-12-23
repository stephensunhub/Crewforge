// 总体设计：项目级的技术栈和总体架构。读 docs/技术设计/总体设计.md，左边按小节列出，中间看某一节。
import { Md, StateIcon } from "../common";
import type { DocFile, Summary } from "./types";

export const OVERALL_PATH = "docs/技术设计/总体设计.md";

/** section 为空表示全文。 */
export function OverallPage({ file, section, scaffold, needsScaffold, onScaffold, draft, onAccept }: { file: DocFile | undefined; section: string; /** 已经建过的骨架需求 */ scaffold: Summary | undefined; /** 工程本来就有的项目不用搭 */ needsScaffold: boolean; onScaffold: () => void; /** 这是架构师写的、等你批准的草稿，还没写进项目 */ draft: boolean; onAccept: () => void }) {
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
        <div className="center-title"><b>{picked ? picked.label : "总体设计"}</b><span className="hint">{draft ? `草稿 · ${OVERALL_PATH}` : OVERALL_PATH}</span></div>
      </div>
      <div className="center-body">
        {draft && (
          <div className="note warn">
            <b><StateIcon name="pencil" label="草稿" />：</b>这是架构师写的，还没写进项目，主分支上现在没有总体设计。看过没问题就写进项目；要改的话在右边的架构会话里说。
          </div>
        )}
        <Md text={picked ? picked.detail : file.content} />
        <div className="hint">项目级的，需求不能改；要改架构，在右边的架构会话里和架构师说。架构图后续由系统按“总体架构”里的组成表生成。</div>
        {!draft && scaffold && <div className="hint">下一步：搭项目骨架——已经有骨架需求 {scaffold.id}（{scaffold.status}），在左边“需求”里继续。</div>}
      </div>
      {draft && (
        <div className="next-bar">
          <div>架构师写的总体设计还是草稿，看过没问题就写进项目。</div>
          <div className="studio-actions"><button className="btn primary" onClick={onAccept} title="看过了，写进项目" aria-label="看过了，写进项目"><StateIcon name="check-circle" /> 写进项目</button></div>
        </div>
      )}
      {!draft && !scaffold && needsScaffold && (
        <div className="next-bar">
          <div><b>下一步：搭项目骨架</b><div className="hint">按总体设计建一个需求：由架构师写设计、拆任务并亲自搭工程、配置、脚本和测试门禁（不经开发和测试）；每步点继续，做完后看过改动才合并。</div></div>
          <div className="studio-actions"><button className="btn primary" onClick={onScaffold} title="按总体设计创建骨架需求" aria-label="按总体设计创建骨架需求"><StateIcon name="layers" /> 创建骨架需求</button></div>
        </div>
      )}
    </>
  );
}
