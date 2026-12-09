// 目录：左边的文件树和中间的文件内容。只读。
import { useMemo, useState } from "react";
import { Md } from "../common";
import { ViewToggle } from "./Docs";
import type { FileContent, Listing } from "./types";

interface Folder { folders: Map<string, Folder>; files: { name: string; path: string }[] }

function build(paths: string[]): Folder {
  const root: Folder = { folders: new Map(), files: [] };
  for (const path of paths) {
    const parts = path.split("/");
    const name = parts.pop()!;
    let at = root;
    for (const part of parts) {
      let next = at.folders.get(part);
      if (!next) at.folders.set(part, (next = { folders: new Map(), files: [] }));
      at = next;
    }
    at.files.push({ name, path });
  }
  return root;
}

function Level({ folder, prefix, depth, picked, changed, onPick }: { folder: Folder; prefix: string; depth: number; picked: string; changed: Set<string>; onPick: (path: string) => void }) {
  const indent = { paddingLeft: 8 + depth * 12 };
  return (
    <>
      {[...folder.folders.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([name, child]) => (
        <Branch key={name} name={name} path={`${prefix}${name}/`} folder={child} depth={depth} picked={picked} changed={changed} onPick={onPick} />
      ))}
      {folder.files.map((f) => (
        <button key={f.path} className={`nav-item tree-file ${picked === f.path ? "on" : ""}`} style={{ paddingLeft: indent.paddingLeft + 12 }} onClick={() => onPick(f.path)} title={f.path}>
          <span className="scope-name">{f.name}</span>
          {changed.has(f.path) && <span className="nav-state attention" title="和主分支不同">●</span>}
        </button>
      ))}
    </>
  );
}

function Branch({ name, path, folder, depth, picked, changed, onPick }: { name: string; path: string; folder: Folder; depth: number; picked: string; changed: Set<string>; onPick: (path: string) => void }) {
  // 选中的文件或有改动的目录默认展开
  const wanted = picked.startsWith(path) || [...changed].some((c) => c.startsWith(path));
  const [open, setOpen] = useState(wanted);
  return (
    <>
      <button className="nav-item tree-folder" style={{ paddingLeft: 8 + depth * 12 }} aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <i className={`chevron ${open ? "open" : ""}`} aria-hidden="true" />
        <span className="scope-name">{name}</span>
      </button>
      {open && <Level folder={folder} prefix={path} depth={depth + 1} picked={picked} changed={changed} onPick={onPick} />}
    </>
  );
}

export function FileTree({ listing, picked, onPick }: { listing: Listing; picked: string; onPick: (path: string) => void }) {
  const tree = useMemo(() => build(listing.files), [listing.files]);
  const changed = useMemo(() => new Set(listing.changed), [listing.changed]);
  if (listing.files.length === 0) return <div className="hint nav-empty">这个目录里还没有文件</div>;
  return <Level folder={tree} prefix="" depth={0} picked={picked} changed={changed} onPick={onPick} />;
}

export function FileView({ path, content, where, onReveal }: { path: string; content: FileContent | null; where: string; onReveal: () => void }) {
  const markdown = path.endsWith(".md");
  const [mode, setMode] = useState<"text" | "source">("text");
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>{path.split("/").pop()}</b><span className="hint">{where} · {path}</span></div>
        <div className="studio-actions">
          {markdown && <ViewToggle mode={mode === "text" ? "text" : "map"} labels={["排版", "源码"]} onChange={(m) => setMode(m === "text" ? "text" : "source")} />}
          <button className="btn" onClick={onReveal}>在访达中显示</button>
        </div>
      </div>
      <div className="center-body wide-body">
        {!content ? <div className="hint">加载中…</div>
          : content.note ? <div className="hint">{content.note}</div>
          : markdown && mode === "text" ? <Md text={content.text} />
          : (
            <pre className="source">{content.text.split("\n").map((line, i) => <div key={i}><span aria-hidden="true">{i + 1}</span>{line || " "}</div>)}</pre>
          )}
      </div>
    </>
  );
}
