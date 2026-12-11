// 人发出的话：输入框把附件路径写在文字后面（“附件（用 Read 查看）：”加一行一个路径），
// 显示时把这段拆出来，图片显示缩略图（点开看原图，点一下关掉），其他文件显示文件名。
import { useEffect, useState } from "react";
import { api } from "./api";
import { Md, StateIcon } from "../common";

const MARK = "\n\n附件（用 Read 查看）：\n";
const IMAGE = /\.(png|jpe?g|gif|webp|heic|bmp|tiff?)$/i;
const baseName = (p: string) => p.split("/").pop() || p;

/** 拆出文字和附件路径；没有附件段就原样返回。 */
export function splitAttachments(text: string): { body: string; paths: string[] } {
  const at = text.lastIndexOf(MARK);
  if (at < 0) return { body: text, paths: [] };
  const lines = text.slice(at + MARK.length).split("\n").filter((l) => l.trim());
  if (lines.length === 0 || !lines.every((l) => l.startsWith("- /"))) return { body: text, paths: [] };
  return { body: text.slice(0, at), paths: lines.map((l) => l.slice(2).trim()) };
}

function Picture({ path }: { path: string }) {
  const [url, setUrl] = useState("");
  const [failed, setFailed] = useState(false);
  const [big, setBig] = useState(false);
  useEffect(() => {
    let gone = false, made = "";
    api.readImage(path).then((buf) => {
      if (gone) return;
      made = URL.createObjectURL(new Blob([buf]));
      setUrl(made);
    }).catch(() => { if (!gone) setFailed(true); });
    return () => { gone = true; if (made) URL.revokeObjectURL(made); };
  }, [path]);
  if (failed || !url) return <FileChip path={path} />;
  return (
    <>
      <button className="attachment attachment-pic" onClick={() => setBig(true)} title={`${path}\n点开看原图`}><img src={url} alt={baseName(path)} onError={() => setFailed(true)} /></button>
      {big && <div className="image-viewer" onClick={() => setBig(false)} title="点一下关掉"><img src={url} alt={baseName(path)} /></div>}
    </>
  );
}

function FileChip({ path }: { path: string }) {
  return <div className="attachment" title={path}><span className="attachment-file"><StateIcon name={IMAGE.test(path) ? "eye" : "doc"} /><span>{baseName(path)}</span></span></div>;
}

export function HumanText({ text }: { text: string }) {
  const { body, paths } = splitAttachments(text);
  return (
    <>
      {body.trim() && <Md text={body} compact />}
      {paths.length > 0 && (
        <div className="attachments">
          {paths.map((p) => (IMAGE.test(p) ? <Picture key={p} path={p} /> : <FileChip key={p} path={p} />))}
        </div>
      )}
    </>
  );
}
