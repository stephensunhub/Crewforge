// 门禁建议：架构师判断每个还没接入的门禁该接入、标不适用还是保持待定；你勾选后交给开发在对话里改（改检查配置会停下给你看）。
// 打开门禁页时还没判断过就自动判断一次；配置改过之后提示重新判断。
import { useEffect, useRef, useState } from "react";
import { StateIcon } from "../common";
import { api } from "./api";
import type { GatesView } from "./types";
import { whileBusy } from "../pending";

const VERDICT_NOTE: Record<string, string> = { 接入: "现在就接入", 不适用: "标为不适用", 保持待定: "现在不用做" };

export function GatesAdvice({ projectId, pending, unitReady, onGoScaffold, onApplied, onError }: {
  projectId: string;
  /** 还有没接入的门禁 */
  pending: boolean;
  /** 单元测试门禁已接入：交给开发在对话里改要先有它（对话模式靠它检查改动） */
  unitReady: boolean;
  /** 单元门禁还没接入时，去“总体设计”建骨架需求（接单元测试本来就是骨架需求的工作） */
  onGoScaffold: () => void;
  /** 交给开发之后（打开对话窗口） */
  onApplied: (chat: string) => void;
  onError: (e: unknown) => void;
}) {
  const [view, setView] = useState<GatesView | null>(null);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const asked = useRef(false);
  const load = () => api.gatesView(projectId).then(setView).catch(onError);
  useEffect(() => {
    void load();
    const off = api.onChanged(() => void load());
    return () => { void off.then((f) => f()); };
  }, [projectId]);
  const at = view?.review.at ?? 0;
  // 新建议出来时，要动手的（接入、不适用）默认勾上
  useEffect(() => { setPicked(new Set(view?.review.items.filter((i) => i.verdict !== "保持待定").map((i) => i.gate) ?? [])); }, [at]);
  // 程序决定时机：还没判断过、又有没接入的门禁，打开就判断一次
  useEffect(() => {
    if (view && !view.running && !view.review.at && !view.review.error && pending && !asked.current) {
      asked.current = true;
      void api.gatesReview(projectId).catch(onError);
    }
  }, [view, pending]);

  if (!view || !pending) return null;
  const { review, running } = view;
  const act = review.items.filter((i) => i.verdict !== "保持待定");
  const chosen = act.filter((i) => picked.has(i.gate)).map((i) => i.gate);
  const toggle = (gate: string) => setPicked((old) => { const next = new Set(old); if (next.has(gate)) next.delete(gate); else next.add(gate); return next; });
  return (
    <div className="ask gates-advice" role="group" aria-label="架构师对门禁的建议">
      <div className="ask-head">
        <b>架构师建议</b>
        <span className="hint">还没接入的门禁要不要做</span>
        <span className="spacer" />
        <button className="link" disabled={running} onClick={() => void whileBusy(() => api.gatesReview(projectId).then(load).catch(onError))} title="让架构师重新判断（只看不改，会消耗模型额度）" aria-label="重新判断">
          <StateIcon name={running ? "spinner" : "refresh"} spin={running} />
        </button>
      </div>
      {running ? <div className="hint"><StateIcon name="spinner" label="判断中" spin /> 架构师正在看门禁配置和项目脚本…</div>
        : review.error ? <div className="note warn">这次没判断成：{review.error}</div>
        : !review.at ? <div className="hint">还没判断过。</div>
        : <>
          {review.stale && <div className="note warn">建议出自 {new Date(review.at).toLocaleString()}，之后门禁配置改过，可能过时了，可以点右上角重新判断。</div>}
          {review.items.length === 0 && <div className="hint">{review.text || "没有给出建议。"}</div>}
          {review.items.map((i) => (
            <label key={i.gate} className="tidy-item">
              {i.verdict === "保持待定" ? <span className="tidy-keep"><StateIcon name="clock" label="保持待定" /></span>
                : <input type="checkbox" checked={picked.has(i.gate)} onChange={() => toggle(i.gate)} aria-label={`${i.label}：${i.verdict}`} />}
              <span>
                <b>{i.label}</b><span className="hint"> · {VERDICT_NOTE[i.verdict] ?? i.verdict}</span>
                <div>{i.reason}</div>
              </span>
            </label>
          ))}
          {act.length > 0 && !unitReady && (
            <div className="btns">
              <button className="btn primary" onClick={onGoScaffold} title="到“总体设计”按总体设计创建骨架需求" aria-label="去建骨架需求">
                <StateIcon name="layers" /> 去建骨架需求
              </button>
              <span className="hint">单元测试门禁还没接入，对话改不了配置。接单元测试是骨架需求的工作：先在“总体设计”里建骨架需求，搭好后再回来把其余的交给开发。</span>
            </div>
          )}
          {act.length > 0 && unitReady && (
            <div className="btns">
              <button className="btn primary" disabled={chosen.length === 0} onClick={() => void whileBusy(() => api.gatesApply(projectId, chosen).then(onApplied).catch(onError))} title="交给开发在对话里改 quality-gates.json；改了检查配置会停下给你看" aria-label="交给开发改">
                <StateIcon name="check" /> 交给开发改（{chosen.length}）
              </button>
              <span className="hint">开发在左边的对话里改，改了检查配置会停下给你看，确认后合并。</span>
            </div>
          )}
        </>}
    </div>
  );
}
