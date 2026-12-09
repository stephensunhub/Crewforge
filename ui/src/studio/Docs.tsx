// 文档页：同一批 Markdown 的两种看法——文本和导图。导图可展开收起，点节点看原文。
import { useMemo, useState } from "react";
import { Md, StateIcon } from "../common";
import type { Docs, MapNode } from "./types";

const ROW = 34;
const COLUMN = 200;
const HEIGHT = 26;
const WIDEST = 176;

interface Placed { id: string; node: MapNode; depth: number; y: number; width: number; open: boolean }
/** 第一层各分支用不同颜色，往下沿用。 */
const tone = (n: Placed) => (n.depth === 0 ? "d0" : `d${Math.min(n.depth, 2)} b${Number(n.id.split(".")[1]) % 5}`);

/** 汉字按一个字号宽，其余按 0.6 个。 */
const textWidth = (s: string) => [...s].reduce((w, c) => w + (c.charCodeAt(0) < 128 ? 7.2 : 12), 0);
const fit = (s: string, max: number) => {
  if (textWidth(s) <= max) return s;
  let out = "";
  for (const c of s) { if (textWidth(out + c) > max - 12) break; out += c; }
  return `${out}…`;
};

/** 默认展开到第三层；toggled 里记着被人点过、和默认相反的节点。 */
function layout(root: MapNode, toggled: Set<string>) {
  const nodes: Placed[] = [];
  const links: [Placed, Placed][] = [];
  let row = 0;
  const place = (node: MapNode, id: string, depth: number): Placed => {
    const open = node.children.length > 0 && (depth < 2) !== toggled.has(id);
    const label = textWidth(node.label) + (node.note ? 14 : 0) + 20;
    const placed: Placed = { id, node, depth, y: 0, width: Math.min(WIDEST, Math.max(48, label)), open };
    nodes.push(placed);
    if (open) {
      const children = node.children.map((child, i) => place(child, `${id}.${i}`, depth + 1));
      children.forEach((child) => links.push([placed, child]));
      placed.y = (children[0].y + children[children.length - 1].y) / 2;
    } else {
      placed.y = row++ * ROW;
    }
    return placed;
  };
  place(root, "0", 0);
  const depth = Math.max(...nodes.map((n) => n.depth));
  return { nodes, links, width: depth * COLUMN + WIDEST + 30, height: Math.max(1, row) * ROW + 8 };
}

export function MindMap({ root }: { root: MapNode }) {
  const [toggled, setToggled] = useState<Set<string>>(new Set());
  const [picked, setPicked] = useState("");
  const { nodes, links, width, height } = useMemo(() => layout(root, toggled), [root, toggled]);
  const detail = nodes.find((n) => n.id === picked)?.node;
  const toggle = (id: string) => setToggled((old) => { const next = new Set(old); if (!next.delete(id)) next.add(id); return next; });
  const left = (n: Placed) => n.depth * COLUMN + 4;

  return (
    <div className="mind">
      <div className="mind-canvas">
        <svg width={width} height={height} role="tree" aria-label={`${root.label} 的导图`}>
          {links.map(([from, to]) => {
            const x1 = left(from) + from.width, y1 = from.y + HEIGHT / 2 + 4, x2 = left(to), y2 = to.y + HEIGHT / 2 + 4;
            return <path key={to.id} className={`mind-link ${tone(to).split(" ")[1] ?? ""}`} d={`M${x1} ${y1} C${x1 + 24} ${y1} ${x2 - 24} ${y2} ${x2} ${y2}`} />;
          })}
          {nodes.map((n) => (
            <g key={n.id} role="treeitem" aria-expanded={n.node.children.length > 0 ? n.open : undefined} className={`mind-node ${tone(n)} ${n.id === picked ? "on" : ""} ${n.node.note ? "warn" : ""}`}>
              <g tabIndex={0} onClick={() => setPicked(n.id)} onKeyDown={(e) => { if (e.key === "Enter") setPicked(n.id); if (e.key === " ") { e.preventDefault(); toggle(n.id); } }} onDoubleClick={() => toggle(n.id)}>
                <title>{n.node.note ? `${n.node.label}（${n.node.note}）` : n.node.label}</title>
                <rect x={left(n)} y={n.y + 4} width={n.width} height={HEIGHT} rx={6} />
                <text x={left(n) + 10} y={n.y + HEIGHT / 2 + 8}>{n.node.note ? "! " : ""}{fit(n.node.label, n.width - 18 - (n.node.note ? 14 : 0))}</text>
              </g>
              {n.node.children.length > 0 && (
                <g className="mind-fold" onClick={() => toggle(n.id)}>
                  <title>{n.open ? "收起" : `展开 ${n.node.children.length} 项`}</title>
                  <circle cx={left(n) + n.width + 9} cy={n.y + HEIGHT / 2 + 4} r={7} />
                  <text x={left(n) + n.width + 9} y={n.y + HEIGHT / 2 + 8} textAnchor="middle">{n.open ? "−" : "+"}</text>
                </g>
              )}
            </g>
          ))}
        </svg>
      </div>
      {detail && (
        <section className="mind-detail">
          <div className="mind-detail-head"><b>{detail.label}</b><button className="link" onClick={() => setPicked("")} title="关闭" aria-label="关闭"><StateIcon name="x" /></button></div>
          {detail.note && <div className="note warn">{detail.note}</div>}
          {detail.detail ? <Md text={detail.detail} /> : <div className="hint">这个节点没有对应的正文。</div>}
        </section>
      )}
    </div>
  );
}

export function ViewToggle({ mode, onChange, labels = ["文本", "导图"] }: { mode: "text" | "map"; onChange: (mode: "text" | "map") => void; labels?: [string, string] }) {
  return (
    <div className="seg" role="group" aria-label="查看方式">
      <button className={mode === "text" ? "on" : ""} aria-pressed={mode === "text"} onClick={() => onChange("text")}>{labels[0]}</button>
      <button className={mode === "map" ? "on" : ""} aria-pressed={mode === "map"} onClick={() => onChange("map")}>{labels[1]}</button>
    </div>
  );
}

/** path 为空表示整个项目。 */
export function DocsPage({ docs, path }: { docs: Docs; path: string }) {
  const [mode, setMode] = useState<"text" | "map">("text");
  const file = docs.files.find((f) => f.path === path);

  if (path && !file) return <div className="center-body"><div className="hint">这篇文档不在主分支上了。</div></div>;
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>{file ? file.map.label : "整个项目"}</b><span className="hint">{file ? file.path : "业务、技术、需求连成一张图"}</span></div>
        {file && <ViewToggle mode={mode} onChange={setMode} />}
      </div>
      <div className={`center-body ${!file || mode === "map" ? "fill" : ""}`}>
        {!file ? (docs.project.children.length === 0
          ? <div className="hint">还没有内容。提一个需求，设计、用例和地图写出来后这里就有图了。</div>
          : <MindMap root={docs.project} />)
          : mode === "map" ? <MindMap key={file.path} root={file.map} />
          : <Md text={file.content} />}
        <div className="hint">这里读的是主分支；还没批准的设计和用例在对应的需求里看。</div>
      </div>
    </>
  );
}
