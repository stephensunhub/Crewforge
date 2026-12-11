// 模型用 AskUserQuestion 提问：显示成输入框上方的选项按钮，点选后把答案带回去。
import { StateIcon } from "../common";
import { useState, type ReactNode } from "react";
import type { Approval } from "./types";

interface Option { label: string; description?: string }
interface Ask { question: string; header?: string; options: Option[]; multiSelect?: boolean }

export function QuestionCard({ approval, project, onAnswer, onSkip }: { approval: Approval; project: string; onAnswer: (answers: Record<string, string>) => void; onSkip: () => void }) {
  const asks = (Array.isArray(approval.input.questions) ? approval.input.questions : []) as Ask[];
  const [picked, setPicked] = useState<Record<number, string[]>>({});
  const [other, setOther] = useState<Record<number, string>>({});
  const answerOf = (i: number) => {
    const typed = (other[i] ?? "").trim();
    const chosen = picked[i] ?? [];
    return asks[i].multiSelect ? [...chosen, ...(typed ? [typed] : [])].join(", ") : typed || chosen[0] || "";
  };
  const ready = asks.length > 0 && asks.every((_, i) => answerOf(i) !== "");
  const choose = (i: number, label: string) => {
    if (asks[i].multiSelect) {
      setPicked((old) => ({ ...old, [i]: (old[i] ?? []).includes(label) ? (old[i] ?? []).filter((l) => l !== label) : [...(old[i] ?? []), label] }));
    } else {
      // 单选：点选项就清掉自己写的
      setPicked((old) => ({ ...old, [i]: [label] }));
      setOther((old) => ({ ...old, [i]: "" }));
    }
  };
  return (
    <div className="ask" role="group" aria-label="提问">
      <div className="ask-head"><b>{approval.role}想问你</b><span className="hint">{project}</span></div>
      {asks.map((q, i) => (
        <div key={i} className="ask-q">
          <div>{q.header && <span className="badge">{q.header}</span>} {q.question}{q.multiSelect && <span className="hint"> <StateIcon name="check" label="可多选" /></span>}</div>
          <div className="ask-options">
            {q.options.map((o) => {
              const on = (picked[i] ?? []).includes(o.label);
              return (
                <button key={o.label} className={`ask-option ${on ? "on" : ""}`} aria-pressed={on} onClick={() => choose(i, o.label)} title={o.description}>
                  <span>{o.label}</span>
                  {o.description && <span className="hint">{o.description}</span>}
                </button>
              );
            })}
          </div>
          <input value={other[i] ?? ""} onChange={(e) => { const value = e.target.value; setOther((old) => ({ ...old, [i]: value })); if (!q.multiSelect && value) setPicked((old) => ({ ...old, [i]: [] })); }} placeholder="或者写你自己的回答" aria-label={`${q.question} 的其他回答`} />
        </div>
      ))}
      <div className="btns">
        <button className="btn primary" disabled={!ready} onClick={() => onAnswer(Object.fromEntries(asks.map((q, i) => [q.question, answerOf(i)])))} title="提交回答" aria-label="提交回答"><StateIcon name="check" /></button>
        <button className="btn" onClick={onSkip} title="跳过" aria-label="跳过"><StateIcon name="next" /></button>
      </div>
    </div>
  );
}

/** AI 给出建议、要人拍板的一个选项。 */
export interface Choice { key: string; label: string; description?: string; disabled?: boolean; run: () => void }

/** AI 驱动的决定：和模型提问一样的卡片。推荐的排第一、标“（推荐）”并默认选中，人点确认就照做；主流程的“继续”不用它。 */
export function DecisionCard({ who, question, detail, choices, recommended, footnote }: {
  /** 谁给的建议，如“架构师” */
  who: string;
  question: ReactNode;
  /** 建议的依据（评估全文等） */
  detail?: ReactNode;
  choices: Choice[];
  /** 推荐的选项 key；没有推荐是空 */
  recommended?: string;
  /** 卡片下面的补充说明（比如还能在输入框写自己的意见） */
  footnote?: string;
}) {
  const ordered = [...choices].sort((a, b) => Number(b.key === recommended) - Number(a.key === recommended));
  const usable = (key?: string) => ordered.find((c) => c.key === key && !c.disabled);
  const [picked, setPicked] = useState(usable(recommended)?.key ?? "");
  const chosen = usable(picked);
  return (
    <div className="ask" role="group" aria-label={`${who}的建议`}>
      <div className="ask-head"><b>{who}建议</b></div>
      <div className="ask-q">
        <div>{question}</div>
        {detail}
        <div className="ask-options">
          {ordered.map((c) => (
            <button key={c.key} className={`ask-option ${picked === c.key ? "on" : ""}`} aria-pressed={picked === c.key} disabled={c.disabled} onClick={() => setPicked(c.key)} title={c.description}>
              <span>{c.label}{c.key === recommended ? "（推荐）" : ""}</span>
              {c.description && <span className="hint">{c.description}</span>}
            </button>
          ))}
        </div>
        {footnote && <div className="hint">{footnote}</div>}
      </div>
      <div className="btns">
        <button className="btn primary" disabled={!chosen} onClick={() => chosen?.run()} title={chosen ? `确认：${chosen.label}` : "先选一项"} aria-label="确认"><StateIcon name="check" /> 确认</button>
      </div>
    </div>
  );
}
