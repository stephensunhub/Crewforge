import { createContext, useContext, useState, type ReactNode } from "react";

/** 在应用底部的终端里、当前工作区执行一条命令；没有终端可用（比如没选项目）时是 null，代码块就不显示“运行”。 */
export const RunInTerminal = createContext<((command: string) => void) | null>(null);

/** 当作命令、可以“在终端运行”的代码块语言；没写语言的也算 */
const SHELL_LANGS = ["", "bash", "sh", "zsh", "shell", "console", "terminal"];

async function copyText(text: string) {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    // 拿不到剪贴板接口时退回老办法
    const area = document.createElement("textarea");
    area.value = text;
    document.body.appendChild(area);
    area.select();
    document.execCommand("copy");
    area.remove();
  }
}

/** 代码块：右上角“复制”；命令类的还有“在终端运行”（在应用底部的终端里、当前工作区执行）。 */
function CodeBlock({ code, lang }: { code: string; lang: string }) {
  const run = useContext(RunInTerminal);
  const [copied, setCopied] = useState(false);
  const shell = SHELL_LANGS.includes(lang.toLowerCase()) && code.trim() !== "";
  return (
    <div className="md-code-wrap">
      <pre className="md-code">{code}</pre>
      <div className="md-code-actions">
        <button className="link" onClick={() => void copyText(code).then(() => { setCopied(true); setTimeout(() => setCopied(false), 1500); })} title={copied ? "已复制" : "复制"} aria-label="复制">
          <StateIcon name={copied ? "check" : "copy"} />
        </button>
        {shell && run && <button className="link" onClick={() => run(code)} title="在终端运行：打开底部终端，在当前工作区执行" aria-label="在终端运行"><StateIcon name="play" /></button>}
      </div>
    </div>
  );
}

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

const ICONS: Record<string, ReactNode> = {
  check: <path d="M3.5 8.5l3 3 6-7" />,
  circle: <circle cx="8" cy="8" r="5.5" />,
  "check-circle": <><circle cx="8" cy="8" r="6" /><path d="M5.3 8.3l1.9 1.9 3.5-4" /></>,
  play: <><circle cx="8" cy="8" r="6" /><path d="M6.8 5.6l3.4 2.4-3.4 2.4z" fill="currentColor" /></>,
  alert: <><circle cx="8" cy="8" r="6" /><path d="M8 5v3.4M8 10.6v.1" /></>,
  spinner: <path d="M8 2.5a5.5 5.5 0 1 1-5.5 5.5" />,
  branch: <><circle cx="4.5" cy="3.5" r="1.5" /><circle cx="4.5" cy="12.5" r="1.5" /><circle cx="11.5" cy="5.5" r="1.5" /><path d="M4.5 5v6M11.5 7c0 2.5-3 2-7 4" /></>,
  x: <path d="M4 4l8 8M12 4l-8 8" />,
  bolt: <path d="M9 1.8L3.8 9H8l-1 5.2L12.2 7H8z" />,
  hand: <path d="M5.5 8V3.8a1 1 0 0 1 2 0V7m0-3.2a1 1 0 0 1 2 0V7m0-2.2a1 1 0 0 1 2 0V10c0 2.2-1.5 3.8-3.5 3.8-1.6 0-2.6-.7-3.5-2L3 9.2a1 1 0 0 1 1.6-1.1z" />,
  stop: <rect x="4" y="4" width="8" height="8" rx="1.2" fill="currentColor" />,
  plus: <path d="M8 3.5v9M3.5 8h9" />,
  archive: <path d="M2.5 3h11v3h-11zM3.5 6v7h9V6M6.5 8.5h3" />,
  unarchive: <path d="M2.5 3h11v3h-11zM3.5 6v7h9V6M8 11.5V8M6.5 9.3 8 7.8l1.5 1.5" />,
  trash: <path d="M3 4.5h10M6.5 4.5V3h3v1.5M4.5 4.5l.6 8.5h5.8l.6-8.5M7 7v4M9 7v4" />,
  refresh: <path d="M13 8a5 5 0 1 1-1.6-3.7M13 2.5v3h-3" />,
  send: <path d="M2.5 8l11-5-4 10-2.2-4.2z" />,
  copy: <><rect x="5.5" y="5.5" width="8" height="8" rx="1.5" /><path d="M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2" /></>,
  paperclip: <path d="M11.5 7.5 7.3 11.7a2.6 2.6 0 0 1-3.7-3.7l4.6-4.6a1.75 1.75 0 0 1 2.5 2.5L6.2 10.4a.9.9 0 0 1-1.3-1.3L9 5" />,
  undo: <path d="M5.5 4L3 6.5 5.5 9M3 6.5h6a3.5 3.5 0 0 1 0 7H7" />,
  prev: <path d="M10 3.5 5.5 8l4.5 4.5" />,
  next: <path d="M6 3.5 10.5 8 6 12.5" />,
  collapse: <path d="M4 10l4-4 4 4" />,
  merge: <><circle cx="4.5" cy="3.5" r="1.5" /><circle cx="4.5" cy="12.5" r="1.5" /><circle cx="11.5" cy="8" r="1.5" /><path d="M4.5 5v6M4.5 5c0 2 2 3 5.5 3" /></>,
  arch: <path d="M8 2l6 3-6 3-6-3zM2 8l6 3 6-3M2 11l6 3 6-3" />,
  forward: <path d="M3 8h10M9 4l4 4-4 4" />,
  spec: <path d="M3 4l1.2 1.2L6.5 3M3 10l1.2 1.2L6.5 9M9 4h4.5M9 10h4.5" />,
  asterisk: <path d="M8 2.5v11M3.2 5.2l9.6 5.6M3.2 10.8l9.6-5.6" />,
  bot: <><rect x="3" y="5" width="10" height="7.5" rx="2" /><path d="M8 5V3M6 8.5v.5M10 8.5v.5" /></>,
  list: <path d="M5.5 4h8M5.5 8h8M5.5 12h8M2.5 4h.1M2.5 8h.1M2.5 12h.1" />,
  cube: <path d="M8 2l5 3v6l-5 3-5-3V5zM3 5l5 3 5-3M8 8v6" />,
  person: <><circle cx="8" cy="5.5" r="2.5" /><path d="M3 13.5c.5-2.7 2.5-4 5-4s4.5 1.3 5 4" /></>,
  tag: <path d="M2.5 2.5h5.5l5.5 5.5-5.5 5.5-5.5-5.5zM5.5 5.5h.1" />,
  search: <><circle cx="7" cy="7" r="4" /><path d="M10 10l3.5 3.5" /></>,
  diff: <path d="M5 2.5v6M2 5.5h6M9 11.5h5" />,
  sun: <><circle cx="8" cy="8" r="2.5" /><path d="M8 1.8v1.7M8 12.5v1.7M1.8 8h1.7M12.5 8h1.7M3.6 3.6l1.2 1.2M11.2 11.2l1.2 1.2M12.4 3.6l-1.2 1.2M4.8 11.2l-1.2 1.2" /></>,
  clock: <><circle cx="8" cy="8" r="6" /><path d="M8 4.5V8l2.5 1.5" /></>,
  calendar: <path d="M2.5 4h11v9.5h-11zM2.5 7h11M5.5 2.5V5M10.5 2.5V5" />,
  infinity: <path d="M4.5 5.5a2.5 2.5 0 1 0 0 5c3 0 4-5 7-5a2.5 2.5 0 1 1 0 5c-3 0-4-5-7-5z" />,
  sliders: <path d="M2.5 5h6M11.5 5h2M2.5 11h2M7.5 11h6M10 3.5v3M6 9.5v3" />,
  flask: <path d="M6.5 2.5h3M7 2.5v4L3.5 13a.8.8 0 0 0 .7 1.2h7.6a.8.8 0 0 0 .7-1.2L9 6.5v-4M5 10h6" />,
  code: <path d="M5.5 4L2 8l3.5 4M10.5 4L14 8l-3.5 4M9 3l-2 10" />,
  pencil: <path d="M10.5 3l2.5 2.5L5.5 13H3v-2.5zM9 4.5L11.5 7" />,
  brain: <path d="M8 3v10M8 4.5C8 3.5 7 2.5 5.7 2.8 4.5 3 4 4.2 4.3 5.2 3.2 5.7 3 7.2 3.8 8c-.8.8-.5 2.30.5 2.8-.2 1.5 1 2.7 2.3 2.40.8-.2 1.4-.9 1.4-1.7M8 4.5c0-1 1-2 2.3-1.7 1.20.2 1.7 1.4 1.4 2.4 1.10.5 1.3 2 .5 2.80.8.80.5 2.3-.5 2.80.2 1.5-1 2.7-2.3 2.4-.8-.2-1.4-.9-1.4-1.7" />,
  chat: <path d="M2.5 3h11v7H8.5L5.5 13v-3h-3zM5 6h6M5 8h4" />,
  map: <path d="M2 4l4-1.5 4 1.5 4-1.5v9.5l-4 1.5-4-1.5-4 1.5zM6 2.5v9.5M10 4v9.5" />,
  "level-m": <path d="M5 12V9M8 12V6" />,
  "level-l": <path d="M4 12V9M8 12V6M12 12V3" />,
  lock: <path d="M4 7.5h8v6H4zM5.5 7.5V5.5a2.5 2.5 0 0 1 5 0v2" />,
  coin: <><circle cx="8" cy="8" r="6" /><path d="M9.8 6.2C9.3 5.5 8.7 5.2 8 5.2c-1 0-1.80.6-1.8 1.4 0 .900.8 1.2 1.8 1.40s1.80.5 1.8 1.4c0 .800-.800 1.4-1.8 1.4-.800 0-1.5-.4-1.9-1M8 4v1.2M8 10.8V12" /></>,
  eye: <><path d="M1.5 8S4 3.5 8 3.5 14.5 8 14.5 8 12 12.5 8 12.5 1.5 8 1.5 8z" /><circle cx="8" cy="8" r="1.8" /></>,
  percent: <><path d="M12 4L4 12" /><circle cx="5" cy="5" r="1.3" /><circle cx="11" cy="11" r="1.3" /></>,
  flag: <path d="M4 14V2.5M4 3h8l-1.5 2.5L12 8H4" />,
  avg: <path d="M3 6c1-1 2-1 3 0s2 1 3 0 2-1 3 0M3 10c1-1 2-1 3 0s2 1 3 0 2-1 3 0" />,
  "cache-read": <path d="M2.5 4c0-1 2.5-1.8 5-1.80s5 .8 5 1.8-2.5 1.8-5 1.8-5-.8-5-1.8zM2.5 4v7c0 1 2.5 1.8 5 1.8M12.5 4v2.5M2.5 7.5c0 1 2.5 1.8 5 1.8M10 11.5h4.5M12.5 9.5l2 2-2 2" />,
  "cache-write": <path d="M2.5 4c0-1 2.5-1.8 5-1.80s5 .8 5 1.8-2.5 1.8-5 1.8-5-.8-5-1.8zM2.5 4v7c0 1 2.5 1.8 5 1.8M12.5 4v2.5M2.5 7.5c0 1 2.5 1.8 5 1.8M14.5 11.5H10M12 9.5l-2 2 2 2" />,
  stopwatch: <path d="M8 14a5 5 0 1 0 0-10 5 5 0 0 0 0 10zM8 9V6.5M6.5 2h3M8 2v2M12 4.5l.8-.8" />,
  "coin-avg": <><circle cx="8" cy="8" r="6" /><path d="M5 7.2c1-1 2-1 3 0s2 1 3 0M5 9.8c1-1 2-1 3 0s2 1 3 0" /></>,
  layers: <path d="M8 2l6 3-6 3-6-3zM2 8l6 3 6-3M2 11l6 3 6-3" />,
  "folder-open": <path d="M2 12V4.5a1 1 0 0 1 1-1h3.2l1.3 1.6H12a1 1 0 0 1 1 1v1M2 12l1.6-4.2a1 1 0 0 1 .9-.7h9a.6.6 0 0 1 .6.8L12.8 12.3a1 1 0 0 1-.9.7H3a1 1 0 0 1-1-1z" />,
  folder: <path d="M2 4.5a1 1 0 0 1 1-1h3.2l1.3 1.6H13a1 1 0 0 1 1 1V12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1z" />,
  download: <path d="M8 2.5v8M4.5 7.5 8 11l3.5-3.5M3 13.5h10" />,
  upload: <path d="M8 11V3M4.5 6.5 8 3l3.5 3.5M3 13.5h10" />,
  compress: <path d="M3 5.5h10M5 8h6M7 10.5h2" />,
  gear: <path d="M8 5.8a2.2 2.2 0 1 0 0 4.4 2.2 2.2 0 0 0 0-4.4zM8 1.8v2M8 12.2v2M1.8 8h2M12.2 8h2M3.6 3.6 5 5M11 11l1.4 1.4M12.4 3.6 11 5M5 11l-1.4 1.4" />,
  columns: <path d="M2.5 3h11v10h-11zM6.2 3v10M9.8 3v10" />,
  browser: <path d="M2 3h12v10H2zM2 6h12M4 4.5h.01M6 4.5h.01" />,
  changes: <path d="M3 2.5h10v11H3zM8 4.8v3.4M6.3 6.5h3.4M6.3 10.8h3.4" />,
  phone: <path d="M5 2h6a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1zM7 12.2h2" />,
  "zoom-in": <><circle cx="7" cy="7" r="4.5" /><path d="M10.3 10.3l3.2 3.2M5 7h4M7 5v4" /></>,
  "zoom-out": <><circle cx="7" cy="7" r="4.5" /><path d="M10.3 10.3l3.2 3.2M5 7h4" /></>,
  fit: <path d="M2.5 5.5v-3h3M10.5 2.5h3v3M13.5 10.5v3h-3M5.5 13.5h-3v-3M5.5 5.5h5v5h-5z" />,
  actual: <><circle cx="7" cy="7" r="4.5" /><path d="M10.3 10.3l3.2 3.2M6.2 6l1-.8v3.8" /></>,
  home: <path d="M2.5 7.5L8 2.8l5.5 4.7M4 6.8v6.7h8V6.8" />,
  camera: <><path d="M2 5.5h3L6.2 3.500h3.6L11 5.500h3v7.500H2z" /><circle cx="8" cy="9" r="2.3" /></>,
  power: <path d="M8 2v5.5M5 4a5.5 5.5 0 1 0 6 0" />,
  terminal: <path d="M2.5 3h11v10h-11zM4.8 6.2 6.8 8l-2 1.8M8.2 10h3" />,
  shield: <path d="M8 2l5 2v4c0 3-2.2 5-5 6-2.8-1-5-3-5-6V4zM5.8 8l1.6 1.6L10.4 6.6" />,
  doc: <path d="M4 2h5l3 3v9H4zM9 2v3h3M6 8.5h4M6 11h4" />,
  dot: <circle cx="8" cy="8" r="2.5" fill="currentColor" />,
};

/** 状态和操作用的小图标。颜色跟随文字颜色；label 同时作悬停提示和读屏文字。 */
export function StateIcon({ name, label, spin }: { name: keyof typeof ICONS | string; label?: string; spin?: boolean }) {
  return (
    <svg className={`icon ${spin ? "spin" : ""}`} viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" role="img" aria-label={label} aria-hidden={label ? undefined : true}>
      {label && <title>{label}</title>}
      {ICONS[name]}
    </svg>
  );
}

/** 角色（中文名或英文键）对应的图标。 */
export const ROLE_ICON: Record<string, string> = { 架构师: "arch", architect: "arch", 测试: "flask", tester: "flask", 开发: "code", developer: "code", 你: "person" };

/** 表头：一个图标，文字放悬停提示。 */
export function Th({ icon, label }: { icon: string; label: string }) {
  return <th title={label} aria-label={label}><StateIcon name={icon} /></th>;
}

export function Modal({ title, onClose, children, width = 520 }: { title: string; onClose: () => void; children: ReactNode; width?: number }) {
  return (
    <div className="modal-back" onClick={onClose}>
      <div className="modal" style={{ width: `min(${width}px, 92vw)` }} onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <b>{title}</b>
          <button className="btn" onClick={onClose} title="关闭" aria-label="关闭"><StateIcon name="x" /></button>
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
      const lang = l.slice(3).trim();
      const buf: string[] = [];
      for (i++; i < lines.length && !lines[i].startsWith("```"); i++) buf.push(lines[i]);
      out.push(<CodeBlock key={i} code={buf.join("\n")} lang={lang} />);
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
