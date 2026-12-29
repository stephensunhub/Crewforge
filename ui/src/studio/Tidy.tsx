// 整理需求：架构师判断每个没结束的需求该撤掉、保留还是要你定，你勾选后一次撤掉。架构师只给建议，不会自己撤。
// 只能撤架构师建议撤掉或要你定的需求，没有手动撤掉的入口：撤不撤由架构师建议、人拍板。
import { ifConfirmed } from "../confirm";
import { useEffect, useState } from "react";
import { StateIcon } from "../common";
import { api } from "./api";
import type { TidyItem, TidyView } from "./types";
import { whileBusy } from "../pending";

const GROUPS: { verdict: TidyItem["verdict"]; title: string; hint: string }[] = [
  { verdict: "撤掉", title: "建议撤掉", hint: "目标不是要交付的东西（多半是别人回复里的理由），或和别的需求重复。默认勾上。" },
  { verdict: "要你定", title: "要你定", hint: "要你做业务上的选择，理由里写了选什么、推荐哪个。要撤就勾上；要留就在需求页的卡片里选“保留”。" },
  { verdict: "保留", title: "建议保留", hint: "有要交付的业务目标，或你决定保留的。" },
];

export function TidyPage({ projectId, onOpen, onError }: { projectId: string; onOpen: (id: string) => void; onError: (e: unknown) => void }) {
  const [view, setView] = useState<TidyView | null>(null);
  /** 勾选了要撤的；每次出新建议时按“撤掉”的默认勾上 */
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [busy, setBusy] = useState(false);

  const load = () => api.tidyView(projectId).then(setView).catch(onError);
  useEffect(() => {
    void load();
    const off = api.onChanged(() => void load());
    return () => { void off.then((f) => f()); };
  }, [projectId]);
  const at = view?.review.at ?? 0;
  useEffect(() => { setPicked(new Set(view?.review.items.filter((i) => i.verdict === "撤掉").map((i) => i.id) ?? [])); }, [at]);

  if (!view) return <div className="center-body hint"><StateIcon name="spinner" label="加载中" spin /></div>;
  const { review, running } = view;
  const items = review.items;
  const chosen = items.filter((i) => picked.has(i.id)).map((i) => i.id);
  const toggle = (id: string) => setPicked((old) => { const next = new Set(old); if (next.has(id)) next.delete(id); else next.add(id); return next; });
  const start = () => whileBusy(() => api.tidy(projectId).then(load).catch(onError));
  const apply = () => ifConfirmed(`撤掉这 ${chosen.length} 个需求？\n\n${chosen.map((id) => { const i = items.find((x) => x.id === id)!; return `· ${id} ${i.name}`; }).join("\n")}\n\n主分支上只留占位，编号不再分配；它们的工作区删掉，分支留着。`, async () => {
    setBusy(true);
    try { await api.tidyApply(projectId, chosen); } catch (e) { onError(e); }
    setBusy(false);
    void load();
  }, "撤掉");

  return (
    <>
      <div className="center-head">
        <div className="center-title">
          <b>整理需求</b>
          <span className="hint">架构师看所有没结束的需求，判断哪些该撤掉；只给建议，撤不撤由你确认</span>
        </div>
        <button className="btn primary" disabled={running || busy} onClick={start} title="让架构师判断（只看不改，会消耗模型额度）" aria-label="让架构师判断">
          <StateIcon name={running ? "spinner" : "search"} spin={running} /> {review.at ? "重新判断" : "让架构师判断"}
        </button>
      </div>
      <div className="center-body">
        {running && <div className="note"><StateIcon name="spinner" label="判断中" spin /> 架构师正在看各个需求和它们的分支…{view.activity.length > 0 && <div className="hint">{view.activity[view.activity.length - 1]}</div>}</div>}
        {!running && review.error && <div className="note bad" style={{ whiteSpace: "pre-wrap" }}>这次没判断成：{review.error}</div>}
        {!running && !review.at && <div className="hint">还没整理过。需求多了、或拆分和补前置建出了你看不懂的需求时，点上面的按钮让架构师判断。</div>}
        {!running && review.at > 0 && !review.error && items.length === 0 && <div className="hint">没有没结束的需求。</div>}
        {!running && items.length > 0 && <>
          {review.at > 0 && <div className="hint">建议出自 {new Date(review.at).toLocaleString()}；之后撤掉、完成的需求不再列出。</div>}
          {GROUPS.map((g) => {
            const list = items.filter((i) => i.verdict === g.verdict);
            if (list.length === 0) return null;
            return (
              <section key={g.verdict} className="studio-doc tidy-group">
                <h3>{g.title}（{list.length}）</h3>
                <div className="hint">{g.hint}</div>
                {list.map((i) => (
                  <label key={i.id} className="tidy-item">
                    {/* 建议保留的不能勾：撤不撤由架构师建议 */}
                    {i.verdict === "保留" ? <span className="tidy-keep"><StateIcon name="check" label="保留" /></span>
                      : <input type="checkbox" checked={picked.has(i.id)} onChange={() => toggle(i.id)} aria-label={`撤掉需求 ${i.id}`} />}
                    <span>
                      <button className="link" onClick={(e) => { e.preventDefault(); onOpen(i.id); }} title="打开这个需求">{i.id} {i.name}</button>
                      <span className="hint"> · {i.status}</span>
                      <div>{i.reason}</div>
                    </span>
                  </label>
                ))}
              </section>
            );
          })}
          <div className="studio-actions">
            <button className="btn danger" disabled={chosen.length === 0 || busy} onClick={apply} title="撤掉勾选的需求" aria-label="撤掉勾选的需求">
              <StateIcon name={busy ? "spinner" : "trash"} spin={busy} /> 撤掉勾选的（{chosen.length}）
            </button>
          </div>
          {review.text && <details className="chat-fold"><summary>架构师的原话</summary><pre style={{ whiteSpace: "pre-wrap" }}>{review.text}</pre></details>}
        </>}
      </div>
    </>
  );
}
