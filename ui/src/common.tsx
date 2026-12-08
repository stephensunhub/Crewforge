import { type ReactNode } from "react";

/** 审批卡片里展示被请求的操作。命令按原样显示（保留换行），不要当成一行 JSON 字符串让人去读转义。 */
export function formatApprovalInput(tool: string, input: Record<string, unknown> | undefined): string {
  if (!input) return "";
  if (tool === "Bash" && typeof input.command === "string") {
    const d = typeof input.description === "string" && input.description ? `# ${input.description}\n` : "";
    return `${d}${input.command}`;
  }
  if (typeof input.file_path === "string") {
    const body = typeof input.content === "string" ? `\n---\n${input.content}` : typeof input.new_string === "string" ? `\n--- 替换为 ---\n${input.new_string}` : "";
    return `${input.file_path}${body}`;
  }
  return JSON.stringify(input, null, 2);
}

export function Modal({ title, onClose, children, width = 520 }: { title: string; onClose: () => void; children: ReactNode; width?: number }) {
  return (
    <div className="modal-back" onClick={onClose}>
      <div className="modal" style={{ width: `min(${width}px, 92vw)` }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <b>{title}</b>
          <button className="btn" onClick={onClose}>关闭</button>
        </div>
        <div className="modal-body">{children}</div>
      </div>
    </div>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <label className="field">
      <span>{label}</span>
      {children}
      {hint && <span className="hint">{hint}</span>}
    </label>
  );
}

/** 很小的 Markdown 渲染：标题、有序/无序列表、代码块、引用、表格、分隔线、粗体/斜体和行内代码；不引入依赖，也不执行任何 HTML。
 *  compact：用在聊天气泡里，间距更紧、标题不放大。 */
export function Md({ text, compact }: { text: string; compact?: boolean }) {
  const inline = (s: string) => s.split(/(`[^`]+`|\*\*[^*]+\*\*|(?<![*\w])\*[^*\s][^*]*\*(?![*\w]))/g).map((p, i) =>
    p.startsWith("`") && p.endsWith("`") && p.length > 2 ? <code key={i}>{p.slice(1, -1)}</code>
      : p.startsWith("**") && p.endsWith("**") && p.length > 4 ? <b key={i}>{p.slice(2, -2)}</b>
      : p.length > 2 && p.startsWith("*") && p.endsWith("*") && !p.startsWith("**") ? <i key={i}>{p.slice(1, -1)}</i>
      : <span key={i}>{p}</span>);
  const out: React.ReactElement[] = [];
  const lines = text.split("\n");
  const gap = compact ? 2 : 6;
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    if (l.startsWith("```")) {
      const buf: string[] = [];
      for (i++; i < lines.length && !lines[i].startsWith("```"); i++) buf.push(lines[i]);
      out.push(<pre key={i} className="md-code">{buf.join("\n")}</pre>);
    } else if (/^#{1,4} /.test(l)) {
      const n = l.match(/^#+/)![0].length;
      const Tag = (`h${Math.min(n + 1, 5)}`) as "h2";
      out.push(<Tag key={i} style={{ margin: compact ? "6px 0 2px" : "14px 0 6px", fontSize: compact ? "1em" : undefined }}>{inline(l.replace(/^#+ /, ""))}</Tag>);
    } else if (/^\s*[-*] /.test(l)) {
      out.push(<div key={i} style={{ paddingLeft: 16 + (l.match(/^\s*/)![0].length) * 4, textIndent: -12 }}>• {inline(l.replace(/^\s*[-*] /, ""))}</div>);
    } else if (/^\s*\d+[.)] /.test(l)) {
      const m = l.match(/^(\s*)(\d+[.)]) (.*)$/)!;
      out.push(<div key={i} style={{ paddingLeft: 20 + m[1].length * 4, textIndent: -18 }}>{m[2]} {inline(m[3])}</div>);
    } else if (l.startsWith("> ")) {
      out.push(<div key={i} className="hint" style={{ borderLeft: "3px solid var(--line)", paddingLeft: 10, margin: `${gap}px 0` }}>{inline(l.slice(2))}</div>);
    } else if (/^\s*(-{3,}|\*{3,})\s*$/.test(l)) {
      out.push(<hr key={i} style={{ border: 0, borderTop: "1px solid var(--line)", margin: `${gap + 2}px 0` }} />);
    } else if (l.includes("|") && /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/.test(lines[i + 1] ?? "")) {
      const cells = (r: string) => r.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
      const head = cells(l);
      const rows: string[][] = [];
      for (i += 2; i < lines.length && lines[i].includes("|"); i++) rows.push(cells(lines[i]));
      i--;
      out.push(<table key={i} className="md-table"><thead><tr>{head.map((c, k) => <th key={k}>{inline(c)}</th>)}</tr></thead><tbody>{rows.map((r, k) => <tr key={k}>{r.map((c, q) => <td key={q}>{inline(c)}</td>)}</tr>)}</tbody></table>);
    } else if (l.trim() === "") {
      out.push(<div key={i} style={{ height: gap }} />);
    } else {
      out.push(<div key={i}>{inline(l)}</div>);
    }
  }
  return <div className="md">{out}</div>;
}
