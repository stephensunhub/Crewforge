// 目录：左边的文件树和中间的文件内容。只读。
import { useEffect, useMemo, useRef, useState } from "react";
import { Md, StateIcon } from "../common";
import { ViewToggle } from "./Docs";
import { highlight } from "./highlight";
import type { FileContent, Found, Listing } from "./types";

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

function Level({ folder, prefix, depth, picked, changed, onPick, all }: { folder: Folder; prefix: string; depth: number; picked: string; changed: Set<string>; onPick: (path: string) => void; all: boolean }) {
  const indent = { paddingLeft: 8 + depth * 12 };
  return (
    <>
      {[...folder.folders.entries()].sort(([a], [b]) => a.localeCompare(b)).map(([name, child]) => (
        <Branch key={name} name={name} path={`${prefix}${name}/`} folder={child} depth={depth} picked={picked} changed={changed} onPick={onPick} all={all} />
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

function Branch({ name, path, folder, depth, picked, changed, onPick, all }: { name: string; path: string; folder: Folder; depth: number; picked: string; changed: Set<string>; onPick: (path: string) => void; all: boolean }) {
  // 选中的文件或有改动的目录默认展开
  const wanted = picked.startsWith(path) || [...changed].some((c) => c.startsWith(path));
  const [opened, setOpen] = useState(wanted);
  // 按名称筛选时全部展开，才看得到匹配的文件
  const open = opened || all;
  return (
    <>
      <button className="nav-item tree-folder" style={{ paddingLeft: 8 + depth * 12 }} aria-expanded={open} onClick={() => setOpen((v) => !v)}>
        <i className={`chevron ${open ? "open" : ""}`} aria-hidden="true" />
        <span className="scope-name">{name}</span>
      </button>
      {open && <Level folder={folder} prefix={path} depth={depth + 1} picked={picked} changed={changed} onPick={onPick} all={all} />}
    </>
  );
}

export function FileTree({ listing, picked, onOpen, onSearch }: { listing: Listing; picked: string; onOpen: (path: string, line?: number) => void; onSearch: (query: string) => Promise<Found> }) {
  const [query, setQuery] = useState("");
  const [by, setBy] = useState<"name" | "text">("name");
  const [found, setFound] = useState<Found | null>(null);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const needle = query.trim().toLowerCase();
  const names = by === "name" && needle !== "";
  const files = useMemo(() => (names ? listing.files.filter((p) => p.toLowerCase().includes(needle)) : listing.files), [listing.files, names, needle]);
  const tree = useMemo(() => build(files), [files]);
  const changed = useMemo(() => new Set(listing.changed), [listing.changed]);

  const run = async () => {
    if (by !== "text" || busy) return;
    setBusy(true); setProblem("");
    try { setFound(await onSearch(query)); } catch (e) { setFound(null); setProblem(String(e)); }
    setBusy(false);
  };
  const grouped = useMemo(() => {
    const byPath = new Map<string, Found["hits"]>();
    for (const hit of found?.hits ?? []) byPath.set(hit.path, [...(byPath.get(hit.path) ?? []), hit]);
    return [...byPath.entries()];
  }, [found]);

  return (
    <>
      <div className="tree-search">
        <input value={query} onChange={(e) => { setQuery(e.target.value); setFound(null); setProblem(""); }} aria-label="搜索"
          placeholder={by === "name" ? "按文件名筛选" : "搜文件内容，回车"}
          onKeyDown={(e) => { if (e.key === "Enter") void run(); if (e.key === "Escape") setQuery(""); }} />
        <div className="seg" role="group" aria-label="搜索范围">
          <button className={by === "name" ? "on" : ""} aria-pressed={by === "name"} onClick={() => { setBy("name"); setFound(null); setProblem(""); }} title="按名称搜索" aria-label="按名称搜索"><StateIcon name="doc" /></button>
          <button className={by === "text" ? "on" : ""} aria-pressed={by === "text"} onClick={() => setBy("text")} title="按内容搜索" aria-label="按内容搜索"><StateIcon name="list" /></button>
        </div>
      </div>
      {by === "text" && needle !== "" ? (
        <div className="tree-hits">
          {busy && <div className="hint nav-empty"><StateIcon name="spinner" label="搜索中" spin /></div>}
          {problem && <div className="note warn">{problem}</div>}
          {!busy && !problem && !found && <div className="hint nav-empty"><StateIcon name="search" label="回车开始搜索" /></div>}
          {found && found.hits.length === 0 && <div className="hint nav-empty"><StateIcon name="x" label="没有找到" /></div>}
          {grouped.map(([path, hits]) => (
            <div key={path}>
              <div className="hit-file" title={path}>{path}</div>
              {hits.map((h) => (
                <button key={h.line} className="nav-item hit-line" onClick={() => onOpen(path, h.line)} title={`${path}:${h.line}`}>
                  <span className="hit-no">{h.line}</span><span className="scope-name">{h.text}</span>
                </button>
              ))}
            </div>
          ))}
          {found?.truncated && <div className="hint nav-empty">只显示前 {found.hits.length} 处，换个更具体的词。</div>}
        </div>
      ) : listing.files.length === 0 ? <div className="hint nav-empty">这个目录里还没有文件</div>
        : names && files.length === 0 ? <div className="hint nav-empty">没有名称匹配的文件</div>
        : <Level folder={tree} prefix="" depth={0} picked={picked} changed={changed} onPick={(p) => onOpen(p)} all={names} />}
    </>
  );
}

export function FileView({ path, content, where, line, onReveal }: { path: string; content: FileContent | null; where: string; /** 从搜索结果打开时要定位的行（从 1 数） */ line: number; onReveal: () => void }) {
  const markdown = path.endsWith(".md");
  // 从搜索结果跳到某一行时看源码，行号才对得上
  const [mode, setMode] = useState<"text" | "source">(line > 0 ? "source" : "text");
  useEffect(() => { if (line > 0) setMode("source"); }, [line]);
  const lines = useMemo(() => {
    if (!content || content.note) return [];
    const colored = highlight(content.text, path);
    return colored ?? content.text.split("\n").map((text) => (text ? [{ kind: "" as const, text }] : []));
  }, [content, path]);
  const target = useRef<HTMLDivElement>(null);
  const source = !!content && !content.note && !(markdown && mode === "text");
  useEffect(() => { if (source && line > 0) target.current?.scrollIntoView({ block: "center" }); }, [source, line, lines]);
  return (
    <>
      <div className="center-head">
        <div className="center-title"><b>{path.split("/").pop()}</b><span className="hint">{where} · {path}</span></div>
        <div className="studio-actions">
          {markdown && <ViewToggle mode={mode === "text" ? "text" : "map"} labels={["排版", "源码"]} onChange={(m) => setMode(m === "text" ? "text" : "source")} />}
          <button className="btn" onClick={onReveal} title="在访达中显示" aria-label="在访达中显示"><StateIcon name="folder" /></button>
        </div>
      </div>
      <div className="center-body wide-body">
        {!content ? <div className="hint"><StateIcon name="spinner" label="加载中" spin /></div>
          : content.note ? <div className="hint">{content.note}</div>
          : markdown && mode === "text" ? <Md text={content.text} />
          : (
            <pre className="source">{lines.map((tokens, i) => (
              <div key={i} ref={i + 1 === line ? target : undefined} className={i + 1 === line ? "hit" : ""}>
                <span aria-hidden="true">{i + 1}</span>
                {tokens.length === 0 ? " " : tokens.map((t, n) => (t.kind ? <i key={n} className={`tok-${t.kind}`}>{t.text}</i> : t.text))}
              </div>
            ))}</pre>
          )}
      </div>
    </>
  );
}
