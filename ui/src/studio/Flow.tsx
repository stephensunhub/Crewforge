// 开发流程：主流程图（标出当前需求走到哪一步）+ 每一步会遇到的问题和分支（谁给建议、你做什么）+ 还要你自己处理的情况。
// 流程变了要同步改这里和 docs/design-spec-vibe.md 第 5 节、docs/images/spec-vibe-flow.svg。
import type { View } from "./types";

/** 主流程的步骤：状态 → 显示的名字。和需求页的进度条一致，多了“看改动合并”。 */
const MAIN: { status: string; label: string; who: string }[] = [
  { status: "设计", label: "需求与设计", who: "架构师" },
  { status: "用例", label: "用例+测试", who: "测试" },
  { status: "拆任务", label: "拆任务", who: "架构师" },
  { status: "核对", label: "三方核对", who: "三个角色" },
  { status: "待实施", label: "任务就绪", who: "你点继续" },
  { status: "实施中", label: "实现", who: "开发" },
  { status: "测试", label: "测试", who: "系统" },
  { status: "待审", label: "看改动合并", who: "你" },
  { status: "完成", label: "完成", who: "架构师更新地图" },
];

/** 会遇到的问题和分支。step 是 MAIN 的下标；-1 是任何一步都可能遇到。 */
const BRANCHES: { no: number; step: number; problem: string; advice: string; you: string }[] = [
  { no: 1, step: 0, problem: "需求里有几件能各自上线的事", advice: "架构师列出拆分名单", you: "改名单后确认拆分，或按一个需求写" },
  { no: 2, step: 0, problem: "缺前置：要用的能力别的需求还没做", advice: "架构师列出前置需求（可以指已有的）", you: "确认补前置，这个需求等它们完成；或不补" },
  { no: 3, step: 0, problem: "要先改总体设计", advice: "架构师说明原因", you: "去架构会话改，改好点“架构已更新，继续”；或不改" },
  { no: 14, step: 0, problem: "有要你定的事：业务规则有两种读法、和现状不一致该改哪边（写设计、写用例、拆任务时都可能提出）", advice: "提出的角色逐条给选项和推荐", you: "在卡片里逐条定，确认后角色照着做；没定完不能往下走" },
  { no: 4, step: 1, problem: "测试说要改架构", advice: "架构师评估：改架构 / 改设计", you: "在卡片里确认推荐的" },
  { no: 5, step: 3, problem: "核对有问题", advice: "架构师汇总：交给架构师 / 交给测试 / 不用改", you: "在卡片里确认推荐的，改完自动再核对" },
  { no: 6, step: 5, problem: "开发说要改架构", advice: "架构师评估：改架构 / 退回设计 / 换做法", you: "在卡片里确认推荐的" },
  { no: 7, step: 5, problem: "开发说测试有误（测试一步提出、认不出是哪条用例的，挂在最后一个任务上）", advice: "架构师评估：改测试 / 改用例 / 改实现 / 退回设计；任务做完过、只是环境问题的，重跑测试", you: "在卡片里确认推荐的" },
  { no: 8, step: 5, problem: "任务因为其他原因阻塞（比如开发改了测试；测试一步发现测试被改过的，挂在最后一个任务上）", advice: "架构师评估：改实现 / 改测试 / 改用例 / 退回设计；任务做完过、只差测试的，重跑测试", you: "在卡片里确认推荐的" },
  { no: 9, step: 6, problem: "测试不过", advice: "开发自动改实现，最多 3 次", you: "通常不用管" },
  { no: 10, step: 6, problem: "检查被别的需求文档挡住", advice: "系统：改掉引用；建错的需求去整理", you: "在卡片里确认，再点继续" },
  { no: 11, step: 7, problem: "和主分支有冲突", advice: "开发按“主分支为准”解决，再测一遍", you: "解决后再看一次改动" },
  { no: 12, step: -1, problem: "建错了、不需要的需求", advice: "架构师整理需求（拆分、补前置后，或检查被挡住时自动）", you: "在需求页卡片里确认撤掉或保留" },
  { no: 13, step: -1, problem: "额度到线、登录失效、命令行出错", advice: "系统停下写明原因（登录失效会说怎么办）", you: "处理后点继续" },
];

/** 现在还没有 AI 推荐、要你自己判断的情况。 */
const OPEN = [
  "设计时架构师自己说要改架构（3）：没有评估卡片，去不去架构会话你定。",
  "合并冲突开发解决不了：撤销合并后停下，要你手工处理。",
  "架构师的汇总没做成（5）：没有“重做汇总”，可以直接在卡片里选。",
];

/** 当前需求卡在哪个分支上（编号）；不在分支上是 0。 */
function branchOf(view: View): number {
  const blocked = view.tasks.find((t) => t.state === "阻塞");
  switch (view.summary.status) {
    case "待你决定": return 14;
    case "待确认拆分": return 1;
    case "待确认前置": case "等前置": return 2;
    case "待确认架构": return view.arch_by === "测试" ? 4 : 3;
    case "核对有问题": return 5;
    case "实施中": return !blocked ? 0 : blocked.blocked.startsWith("需要改架构：") ? 6 : blocked.blocked.startsWith("开发认为测试有误：") ? 7 : blocked.blocked.startsWith("不改架构就要改设计") ? 6 : 8;
    default: return view.blocked_by.length > 0 ? 10 : 0;
  }
}

/** 当前需求在主流程的哪一步；不在主流程上（拆分、撤掉）是 -1。 */
function stepOfView(view: View): number {
  const s = view.summary.status;
  const mapped = s === "待确认拆分" || s === "待确认前置" || s === "等前置" || s === "待确认架构" || s === "待你决定" ? "设计" : s === "核对有问题" ? "核对" : s;
  return MAIN.findIndex((m) => m.status === mapped);
}

const W = 96, H = 46, GAP = 22, PAD = 10;

/** 规范里的“开发流程”页（中间区域）。 */
export function FlowGuide({ view }: { /** 当前选中的需求；没有是 null */ view: View | null }) {
  const now = view ? stepOfView(view) : -1;
  const branch = view ? branchOf(view) : 0;
  const width = PAD * 2 + MAIN.length * W + (MAIN.length - 1) * GAP;
  const height = PAD * 2 + H + 30;
  const x = (i: number) => PAD + i * (W + GAP);
  return (
    <>
    <div className="center-head">
      <div className="center-title">
        <b>开发流程</b>
        <span className="hint">
          {view ? <>需求 {view.summary.id} {view.summary.name}：{now >= 0 ? `在“${MAIN[now].label}”` : `“${view.summary.status}”，不在主流程上`}{branch > 0 && `，卡在分支 ${branch}`}</> : "在“需求”里选一个需求，这里会标出它走到哪一步"}
        </span>
      </div>
    </div>
    <div className="center-body flow-guide">
      <div className="hint">每一步做完都停下，等你点“继续”（点继续就是认可上一步）。AI 给建议、要你拍板的地方用卡片，推荐的默认选中。小改动走右边的 Vibe 对话，超出小事范围会转成需求。</div>
      <svg className="flow-svg" viewBox={`0 0 ${width} ${height}`} style={{ aspectRatio: `${width} / ${height}` }} role="img" aria-label="主流程">
        <defs>
          <marker id="flow-arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto"><path d="M0 0L8 4L0 8z" fill="var(--text-3, #888)" /></marker>
        </defs>
        {MAIN.map((m, i) => {
          const state = view && view.summary.status === "完成" ? "done" : i < now ? "done" : i === now ? "now" : "todo";
          const marks = BRANCHES.filter((b) => b.step === i);
          return (
            <g key={m.status} className={`flow-node ${state}`}>
              {i > 0 && <line x1={x(i) - GAP + 2} y1={PAD + H / 2} x2={x(i) - 3} y2={PAD + H / 2} className="flow-edge" markerEnd="url(#flow-arrow)" />}
              <rect x={x(i)} y={PAD} width={W} height={H} rx={8} />
              <text x={x(i) + W / 2} y={PAD + 19} textAnchor="middle" className="flow-label">{m.label}</text>
              <text x={x(i) + W / 2} y={PAD + 36} textAnchor="middle" className="flow-who">{m.who}</text>
              {marks.length > 0 && <text x={x(i) + W / 2} y={PAD + H + 20} textAnchor="middle" className={`flow-branch ${marks.some((b) => b.no === branch) ? "hit" : ""}`}>分支 {marks.map((b) => b.no).join("、")}</text>}
            </g>
          );
        })}
      </svg>
      <table className="flow-table">
        <thead><tr><th>#</th><th>在哪一步</th><th>会遇到的问题</th><th>谁给建议</th><th>你做什么</th></tr></thead>
        <tbody>
          {BRANCHES.map((b) => (
            <tr key={b.no} className={b.no === branch ? "hit" : ""}>
              <td>{b.no}</td>
              <td>{b.step < 0 ? "任何一步" : MAIN[b.step].label}</td>
              <td>{b.problem}</td>
              <td>{b.advice}</td>
              <td>{b.you}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="flow-open">
        <b>要你自己判断的情况</b>（还没有 AI 推荐）
        <ul>{OPEN.map((o) => <li key={o}>{o}</li>)}</ul>
      </div>
    </div>
    </>
  );
}
