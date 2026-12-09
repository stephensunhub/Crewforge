// 轻量语法高亮：只认注释、字符串、数字和关键字，不依赖第三方库。认不出的语言返回 null，按纯文本显示。
// 不是完整的词法分析：嵌套注释、Rust 原始字符串、模板里的表达式等都按简单规则处理，显示可能不准，但不会改变文字内容。

export type Kind = "" | "c" | "s" | "n" | "k";
export interface Token { kind: Kind; text: string }

interface Family {
  line: string[];
  block?: [string, string];
  /** 单行字符串的引号；反引号允许跨行 */
  quotes: string;
  triple?: boolean;
  /** Rust：单引号可能是生命周期，只有像字符的才算字符串 */
  charOnly?: boolean;
  keywords: Set<string>;
}

const words = (s: string) => new Set(s.split(/\s+/).filter(Boolean));
const C_LIKE = "if else for while do switch case break continue return function fn let const var mut pub use mod struct enum impl trait type interface class extends implements new import export from as default async await yield try catch finally throw throws static public private protected void int long char float double bool boolean string true false null nil undefined this self super in of is not and or match where loop go func package defer select chan range typeof instanceof delete namespace readonly abstract final override";
const SCRIPT = "if elif else for while break continue return def class import from as with try except finally raise lambda pass yield in is not and or None True False self async await global nonlocal assert del fi then do done esac case function local export echo exit set unset";
const clike = (extra = ""): Family => ({ line: ["//"], block: ["/*", "*/"], quotes: "\"'`", keywords: words(`${C_LIKE} ${extra}`) });
const hash = (): Family => ({ line: ["#"], quotes: "\"'", triple: true, keywords: words(SCRIPT) });

const FAMILIES: Record<string, Family> = {
  rs: { ...clike(), quotes: "\"'", charOnly: true },
  ts: clike(), tsx: clike(), js: clike(), jsx: clike(), mjs: clike(), java: clike(), kt: clike(), swift: clike(), go: clike(), c: clike(), h: clike(), cpp: clike(), cs: clike(),
  css: { line: [], block: ["/*", "*/"], quotes: "\"'", keywords: new Set() },
  py: hash(), sh: hash(), zsh: hash(), bash: hash(), rb: hash(),
  toml: { line: ["#"], quotes: "\"'", keywords: words("true false") },
  yaml: { line: ["#"], quotes: "\"'", keywords: words("true false null") }, yml: { line: ["#"], quotes: "\"'", keywords: words("true false null") },
  json: { line: [], quotes: "\"", keywords: words("true false null") },
};

const NUMBER = /^(?:0[xX][0-9a-fA-F_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)/;
const WORD = /^[A-Za-z_][A-Za-z0-9_]*/;
const RUST_CHAR = /^'(?:\\.[^']{0,8}|[^'\\\n])'/;

export function languageOf(path: string): string | null {
  const name = path.split("/").pop() ?? "";
  const ext = name.includes(".") ? name.split(".").pop()!.toLowerCase() : "";
  if (ext in FAMILIES) return ext;
  return ["Makefile", "check", "verify", "e2e", "commit-msg"].includes(name) ? "sh" : null;
}

function scan(text: string, family: Family): Token[] {
  const out: Token[] = [];
  let plain = "";
  const flush = () => { if (plain) { out.push({ kind: "", text: plain }); plain = ""; } };
  const push = (kind: Kind, end: number, from: number) => { flush(); out.push({ kind, text: text.slice(from, end) }); return end; };
  let i = 0;
  while (i < text.length) {
    const rest = text.slice(i, i + 40);
    const c = text[i];
    const prev = i > 0 ? text[i - 1] : "\n";
    if (family.block && rest.startsWith(family.block[0])) {
      const end = text.indexOf(family.block[1], i + family.block[0].length);
      i = push("c", end < 0 ? text.length : end + family.block[1].length, i);
    } else if (family.line.some((l) => rest.startsWith(l)) && (!family.line.includes("#") || /\s/.test(prev))) {
      const end = text.indexOf("\n", i);
      i = push("c", end < 0 ? text.length : end, i);
    } else if (family.triple && (rest.startsWith('"""') || rest.startsWith("'''"))) {
      const end = text.indexOf(rest.slice(0, 3), i + 3);
      i = push("s", end < 0 ? text.length : end + 3, i);
    } else if (family.charOnly && c === "'") {
      const m = RUST_CHAR.exec(text.slice(i, i + 14));
      if (m) i = push("s", i + m[0].length, i);
      else { plain += c; i++; }
    } else if (family.quotes.includes(c)) {
      let j = i + 1;
      while (j < text.length && text[j] !== c && (c === "`" || text[j] !== "\n")) j += text[j] === "\\" ? 2 : 1;
      // 单行字符串没写完就停在行尾，不吞掉后面的内容
      i = push("s", Math.min(text.length, text[j] === c ? j + 1 : j), i);
    } else if (/\d/.test(c) && !/[A-Za-z0-9_]/.test(prev)) {
      const m = NUMBER.exec(text.slice(i, i + 40))!;
      i = push("n", i + m[0].length, i);
    } else if (/[A-Za-z_]/.test(c)) {
      const m = WORD.exec(text.slice(i, i + 80))!;
      if (family.keywords.has(m[0])) i = push("k", i + m[0].length, i);
      else { plain += m[0]; i += m[0].length; }
    } else {
      plain += c;
      i++;
    }
  }
  flush();
  return out;
}

/** 按行返回；认不出语言时返回 null。 */
export function highlight(text: string, path: string): Token[][] | null {
  const language = languageOf(path);
  if (!language) return null;
  const lines: Token[][] = [[]];
  for (const token of scan(text, FAMILIES[language])) {
    token.text.split("\n").forEach((piece, n) => {
      if (n > 0) lines.push([]);
      if (piece) lines[lines.length - 1].push({ kind: token.kind, text: piece });
    });
  }
  return lines;
}
