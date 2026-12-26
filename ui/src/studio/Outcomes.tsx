// 哪些过了、哪些没过：上面一排能点的数字（点了只看这一类），每组一条按比例上色的短条。业务用例和单元测试共用。
export interface Outcome { key: string; label: string; tone: "done" | "bad" | "attention" | "idle"; n: number }

/** 没有的那类不显示；再点一次取消。 */
export function OutcomeFilter({ all, items, picked, onPick }: { all: number; items: Outcome[]; picked: string; onPick: (key: string) => void }) {
  return (
    <div className="outcomes" role="group" aria-label="按结果筛选">
      <button className={picked ? "" : "on"} aria-pressed={!picked} onClick={() => onPick("")}><b>{all}</b> 全部</button>
      {items.filter((i) => i.n > 0 || i.key === picked).map((i) => (
        <button key={i.key} className={`${i.tone} ${picked === i.key ? "on" : ""}`} aria-pressed={picked === i.key} onClick={() => onPick(picked === i.key ? "" : i.key)}><b>{i.n}</b> {i.label}</button>
      ))}
    </div>
  );
}

export function OutcomeBar({ items }: { items: Outcome[] }) {
  const some = items.filter((i) => i.n > 0);
  const text = some.map((i) => `${i.label} ${i.n}`).join("，");
  return (
    <span className="outcome-bar" title={text}>
      <span className="track" aria-hidden>{some.map((i) => <i key={i.key} className={i.tone} style={{ flexGrow: i.n }} />)}</span>
      <span className="counts">{some.map((i) => <span key={i.key} className={i.tone}>{i.label} {i.n}</span>)}</span>
    </span>
  );
}
