// 工具栏里的浏览器页：一个项目一个浏览器，数据和登录共用。前面是我自己的标签页，后面是 AI 正开着的，点进去就能看、能直接点，AI 不停下来等。
// 当前需求或对话自己的产品服务单独一行，和浏览器是两回事（docs/design-shared-browser.md 第 5 节）。
// 画面是后台 Chrome 传来的图片，鼠标、键盘、输入法都要自己转过去（docs/design-workspace-debug.md 第 8 节）。
import { useCallback, useEffect, useRef, useState } from "react";
import type { KeyboardEvent, MouseEvent } from "react";
import { StateIcon } from "../common";
import { api } from "./api";
import { Pointer } from "./Pointer";
import type { BrowserChoices, BrowserElement, BrowserGo, BrowserInput, BrowserView } from "./types";

/** 我自己的标签页归在这个名下（和 debug/chrome.rs 的 PERSON 一致） */
export const MINE = "me";
/** 第一帧到之前按这个大小占位（和 debug/chrome.rs 的 SIZE 一致） */
const WIDTH = 1280, HEIGHT = 800;
const BUTTONS = ["left", "middle", "right"];
/** 转给页面的 Cmd 快捷键；别的留给 Crewforge 自己。复制、剪切、粘贴另外处理 */
const META = ["a", "z", "backspace", "arrowleft", "arrowright", "arrowup", "arrowdown", "enter"];
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
const modifiers = (e: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
/** AI 的标签页和模拟器写给人看的主人 */
export const nameOf = (workspace: string) => workspace === "aitest" ? "AI 测试" : workspace === "arch" ? "架构师" : workspace.startsWith("v") ? `对话 ${workspace}` : `需求 ${workspace}`;
const isBlank = (url: string) => url === "" || url === "about:blank";

/** 隔一秒看一次；`workspace` 空着就不看。 */
function useView(projectId: string, workspace: string) {
  const [got, setGot] = useState<{ workspace: string; view: BrowserView | null; reason: string } | null>(null);
  const refresh = useCallback(async () => {
    if (!workspace) return;
    try { setGot({ workspace, view: await api.browser(projectId, workspace), reason: "" }); }
    catch (e) { setGot({ workspace, view: null, reason: String(e) }); }
  }, [projectId, workspace]);
  useEffect(() => {
    let gone = false;
    void (async () => { while (!gone && workspace) { await refresh(); await wait(1000); } })();
    return () => { gone = true; };
  }, [refresh, workspace]);
  // 刚换过来时上一个的还在，不能当成这一个的
  const mine = got?.workspace === workspace ? got : null;
  return { view: mine?.view ?? null, reason: mine?.reason ?? "", refresh };
}

export function BrowserPage({ projectId, workspace, label, turn, onDraft, onComment }: {
  projectId: string;
  /** 现在看的需求号或对话号，它的产品服务单独一行；空是没有 */
  workspace: string;
  label: string;
  /** 变了就回到我自己的标签页：别处刚在那里打开了网页 */
  turn: number;
  /** 让开发在对话里写启动命令 */
  onDraft: () => void;
  /** 把页面评论发给对话 */
  onComment: (message: string) => Promise<void>;
}) {
  /** 正在看谁的标签页 */
  const [who, setWho] = useState(MINE);
  const mine = useView(projectId, MINE);
  const other = useView(projectId, who === MINE ? "" : who);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [commenting, setCommenting] = useState(false);
  const view = who === MINE ? mine.view : other.view;
  const page = view?.page;

  const act = async (what: string, work: () => Promise<unknown>) => {
    setBusy(what);
    setError("");
    try { await work(); } catch (e) { setError(String(e)); } finally { setBusy(""); await Promise.all([mine.refresh(), other.refresh()]); }
  };
  const go = (to: BrowserGo) => act("go", () => api.browserGo(projectId, who, to));
  const show = () => act("show", () => api.browserShow(projectId, MINE));
  const openMine = (url: string, hidden = false) => act("go", async () => { await api.browserGo(projectId, MINE, { kind: "new_tab", url, private: hidden }); setWho(MINE); });

  // 来看就打开；没打开成功的不反复试，留给人点
  const shown = useRef(false);
  useEffect(() => { if (!shown.current) { shown.current = true; void show(); } }, []);
  useEffect(() => { setWho(MINE); }, [turn]);
  // AI 的标签页关了（需求合并、闲置），回到自己的
  const others = mine.view?.others ?? [];
  const left = who !== MINE && mine.view !== null && !others.some((o) => o.workspace === who);
  useEffect(() => { if (left) setWho(MINE); }, [left]);

  const tabs = [...(mine.view?.page?.tabs ?? [])].sort((a, b) => a[0] - b[0]);
  const currentOf = (all: [number, string, string | null][]) => all[all.length - 1]?.[0];
  const myCurrent = currentOf(mine.view?.page?.tabs ?? []);
  const hidden = page?.tabs[page.tabs.length - 1]?.[2] ?? null;
  const theirs = who === MINE ? [] : page?.tabs ?? [];
  const title = (text: string) => isBlank(text) ? "新标签页" : text;
  return (
    <section className="browser" aria-label="浏览器">
      <div className="browser-tabs" role="tablist" aria-label="标签页">
        {tabs.map(([number, name, secret]) => {
          const on = who === MINE && number === myCurrent;
          return (
            <span key={number} className={`browser-tab ${on ? "on" : ""} ${secret ? "private" : ""}`}>
              <button role="tab" aria-selected={on} title={secret ? `无痕：${title(name)}` : title(name)} onClick={() => act("go", async () => { if (number !== myCurrent) await api.browserGo(projectId, MINE, { kind: "switch_tab", number }); setWho(MINE); })}>{secret && <b>无痕 </b>}{title(name)}</button>
              <button className="browser-tab-x" title="关掉这个标签页" aria-label={`关掉 ${title(name)}`} onClick={() => act("go", () => api.browserGo(projectId, MINE, { kind: "close_tab", number }))}><StateIcon name="x" /></button>
            </span>
          );
        })}
        <button className="link browser-new" disabled={!!busy} title="新标签页" aria-label="新标签页" onClick={() => openMine("")}><StateIcon name="plus" /></button>
        <button className="link browser-new" disabled={!!busy} title="新开无痕标签页：看不到共享的登录，关掉就清掉数据，用来登录别的账号" onClick={() => openMine("", true)}>无痕</button>
        {others.length > 0 && <span className="browser-split" />}
        {others.map((o) => (
          <span key={o.workspace} className={`browser-tab ${who === o.workspace ? "on" : ""}`}>
            <button role="tab" aria-selected={who === o.workspace} title={`${nameOf(o.workspace)}的 AI ${o.working ? "正在操作" : "留下的页面"}：${o.title}`} onClick={() => setWho(o.workspace)}>
              <StateIcon name={o.working ? "spinner" : "bot"} spin={o.working} label={o.working ? "正在操作" : "AI 的标签页"} /> <b>{nameOf(o.workspace)}</b> {title(o.title)}
            </button>
          </span>
        ))}
      </div>
      <Bar key={who} view={view} onGo={go} commenting={commenting} onCommenting={setCommenting}
        onView={(device, scheme) => act("go", () => api.browserView(projectId, who, device, scheme))} />
      {theirs.length > 1 && (
        <div className="browser-tabs browser-theirs" role="tablist" aria-label={`${nameOf(who)}的标签页`}>
          {[...theirs].sort((a, b) => a[0] - b[0]).map(([number, name, secret]) => {
            const on = number === currentOf(theirs);
            return <span key={number} className={`browser-tab ${on ? "on" : ""} ${secret ? "private" : ""}`}><button role="tab" aria-selected={on} title={title(name)} onClick={() => { if (!on) void go({ kind: "switch_tab", number }); }}>{secret && <b>无痕 {secret} </b>}{title(name)}</button></span>;
          })}
        </div>
      )}
      {error && <div className="note bad browser-note">{error}</div>}
      {page?.blocked && <div className="note warn browser-note">AI 的标签页只能打开它要测的产品，已经拦下：{page.blocked}</div>}
      {page?.dialog && <PageDialog kind={page.dialog[0]} message={page.dialog[1]} onAnswer={(accept, text) => go({ kind: "dialog", accept, text })} />}
      {page && page.chooser !== null && <FileAsk multiple={page.chooser} onFiles={(files) => act("go", async () => api.browserFiles(projectId, who, await Promise.all(files.map(api.saveAttachment))))} />}
      {page && <Downloads key={who} files={page.downloads} />}
      <div className="browser-body">
        {page && !(who === MINE && isBlank(page.url)) ? <Screen key={`${projectId}/${who}`} projectId={projectId} workspace={who} fill={who === MINE && page.device === "auto"} mine={who === MINE} url={page.url} commenting={commenting} onComment={async (message) => { await onComment(message); setCommenting(false); }} onError={setError} />
          : (
            <div className="placeholder">
              {who !== MINE || page ? null : busy === "show" || (!mine.view && !mine.reason) ? <StateIcon name="spinner" label="正在打开浏览器" spin />
                : <><div className="hint">{mine.reason || "浏览器没有开着"}</div><button className="btn primary" disabled={!!busy} onClick={show}><StateIcon name="browser" /> 打开浏览器</button></>}
              {who === MINE && page && hidden && <>
                <h2>无痕标签页</h2>
                <div className="hint">这里没有共享的登录，在这里登录、退出都不影响别人。几个无痕标签页共用一份数据，全部关掉就清掉。</div>
              </>}
              {who === MINE && page && !hidden && <>
                <h2>在上面写网址打开网页</h2>
                <div className="hint">这个项目的 AI 和你用同一个浏览器：你登录过的，它们测产品时也是登录好的；它们各开各的标签页，不动你的。</div>
                <div className="hint">适合测产品、查资料。它不会自动更新，不要在这里登录银行、邮箱等重要账号。</div>
              </>}
            </div>
          )}
      </div>
      {workspace && <Service key={workspace} projectId={projectId} workspace={workspace} label={label} onOpen={openMine} onDraft={onDraft} />}
    </section>
  );
}

/** 后退、前进、刷新、地址，视口、深浅色、评论 */
function Bar({ view, onGo, onView, commenting, onCommenting }: { view: BrowserView | null; onGo: (go: BrowserGo) => void; onView: (device: string | null, scheme: string | null) => void; commenting: boolean; onCommenting: (on: boolean) => void }) {
  const page = view?.page;
  const [typed, setTyped] = useState<string | null>(null);
  const button = (name: string, title: string, to: BrowserGo) => <button className="link" onClick={() => onGo(to)} disabled={!page} title={title} aria-label={title}><StateIcon name={name} /></button>;
  return (
    <div className="terminal-head browser-head">
      {button("prev", "后退", { kind: "back" })}
      {button("next", "前进", { kind: "forward" })}
      {button("refresh", "刷新页面", { kind: "reload" })}
      <input className="browser-url" aria-label="地址" placeholder="写网址，回车打开" title={page?.title} disabled={!page} value={typed ?? (isBlank(page?.url ?? "") ? "" : page!.url)} spellCheck={false}
        onChange={(e) => setTyped(e.target.value)} onFocus={(e) => e.target.select()} onBlur={() => setTyped(null)}
        onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing && e.currentTarget.value.trim()) { onGo({ kind: "open", url: e.currentTarget.value.trim() }); e.currentTarget.blur(); } }} />
      <select className="browser-device" aria-label="视口大小" title="视口大小" disabled={!page} value={page?.device ?? "auto"} onChange={(e) => onView(e.target.value, null)}>
        <option value="auto">自适应</option>
        <option value="desktop">桌面 1280×800</option>
        <option value="tablet">平板 768×1024</option>
        <option value="mobile">手机 390×844</option>
      </select>
      <select className="browser-device" aria-label="深浅色" title="页面的深浅色" disabled={!page} value={page?.scheme ?? "auto"} onChange={(e) => onView(null, e.target.value)}>
        <option value="auto">默认颜色</option>
        <option value="light">浅色</option>
        <option value="dark">深色</option>
      </select>
      <button className={`link ${commenting ? "on" : ""}`} aria-pressed={commenting} disabled={!page} title="点页面上的元素写评论，发给对话" onClick={() => onCommenting(!commenting)}>评论</button>
    </div>
  );
}

/** 当前需求或对话自己的产品服务：测的是它的代码，端口也是它自己的 */
function Service({ projectId, workspace, label, onOpen, onDraft }: { projectId: string; workspace: string; label: string; onOpen: (url: string) => Promise<void>; onDraft: () => void }) {
  const { view, reason, refresh } = useView(projectId, workspace);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [logOpen, setLogOpen] = useState(false);
  const [asking, setAsking] = useState(false);
  const state = view?.service;
  const act = async (what: string, work: () => Promise<unknown>) => {
    setBusy(what);
    setError("");
    try { await work(); } catch (e) { setError(String(e)); } finally { setBusy(""); await refresh(); }
  };
  const run = (action: "start" | "restart" | "stop") => act(action, async () => {
    await api.browserService(projectId, workspace, action);
    if (action !== "start") return;
    // 点启动就是想看它
    const now = (await api.browser(projectId, workspace)).service;
    if (now.kind === "running") await onOpen(now.url);
  });
  const starting = state?.kind === "starting" || busy === "start" || busy === "restart";
  if (!state) return reason ? <div className="browser-service"><b>{label}</b><span className="hint">{reason}</span></div> : null;
  const said = starting ? "产品启动中" : state.kind === "running" ? "产品在运行" : state.kind === "not_set" ? "还不知道怎么启动这个项目" : state.kind === "unconfirmed" ? "启动命令等你确认" : state.kind === "failed" ? "产品没有启动成功" : state.kind === "exited" ? `产品自己${state.how}` : "产品没有启动";
  const link = (text: string, title: string, onClick: () => void, on = false) => <button className={`link ${on ? "on" : ""}`} title={title} onClick={onClick}>{text}</button>;
  return <>
    {asking && state.kind === "unconfirmed" && (
      <div className="note browser-note">
        <pre className="tool-pre browser-command">{state.command}</pre>
        <div className="hint">{"确认后，这个项目的每个需求和对话都用它启动自己的服务，AI 也可以自己启动和重启。命令直接在你的电脑上运行，没有沙箱；以后命令变了会再问你。{port} 由 Crewforge 换成各自的端口。"}</div>
        <div className="btns"><button className="btn primary" disabled={!!busy} onClick={() => act("start", async () => { await api.browserConfirm(projectId, workspace, state.command); setAsking(false); await run("start"); })}><StateIcon name="check" /> 确认并启动</button></div>
      </div>
    )}
    {state.kind === "failed" && !starting ? <pre className="tool-pre bad browser-log">{state.why}</pre> : error && <div className="note bad browser-note">{error}</div>}
    {logOpen && <Log text={view?.log ?? ""} />}
    <div className="browser-service">
      <b title={label}>{label}</b>
      <span className="hint">{starting && <StateIcon name="spinner" label="启动中" spin />} {said}{state.kind === "running" && !starting && ` · ${state.url}`}</span>
      <span className="spacer" />
      {state.kind === "not_set" && <button className="btn" onClick={onDraft} title="在项目里写一份 dev-service.json，你看过再确认"><StateIcon name="code" /> 让开发写</button>}
      {state.kind === "unconfirmed" && !starting && <button className="btn" onClick={() => setAsking((v) => !v)}><StateIcon name="eye" /> 看启动命令</button>}
      {["stopped", "failed", "exited"].includes(state.kind) && !starting && <button className="btn" disabled={!!busy} onClick={() => run("start")}><StateIcon name="play" /> 启动</button>}
      {state.kind === "running" && !starting && <button className="btn" onClick={() => onOpen(state.url)} title="在我的新标签页里打开"><StateIcon name="browser" /> 打开</button>}
      {(state.kind === "running" || starting || state.kind === "exited") && link("日志", "产品服务的日志", () => setLogOpen((v) => !v), logOpen)}
      {state.kind === "running" && !starting && link("重启", "重启产品服务", () => void run("restart"))}
      {(state.kind === "running" || starting) && link("停止", "停止产品服务", () => void act("stop", () => api.browserService(projectId, workspace, "stop")))}
    </div>
  </>;
}

/** 页面要选文件：无界面的浏览器弹不出框，在这里选 */
function FileAsk({ multiple, onFiles }: { multiple: boolean; onFiles: (files: File[]) => void }) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <div className="note warn browser-note browser-dialog">
      <span>页面要上传文件</span>
      <input ref={input} type="file" hidden multiple={multiple} onChange={(e) => onFiles([...e.target.files ?? []])} />
      <button className="btn primary" onClick={() => input.current?.click()}>选文件</button>
      <button className="btn" onClick={() => onFiles([])}>取消</button>
    </div>
  );
}

/** 打开这个页面以后新下载的文件 */
function Downloads({ files }: { files: string[] }) {
  const [seen, setSeen] = useState(files.length);
  const last = files[files.length - 1];
  if (files.length <= seen) return null;
  return (
    <div className="note browser-note browser-dialog">
      <span title={last}>已下载 {last.split("/").pop()}</span>
      <button className="btn" onClick={() => void api.browserReveal(last)}>在访达中显示</button>
      <button className="link" onClick={() => setSeen(files.length)} aria-label="知道了" title="知道了"><StateIcon name="x" /></button>
    </div>
  );
}

export function Log({ text }: { text: string }) {
  const box = useRef<HTMLPreElement>(null);
  useEffect(() => { if (box.current) box.current.scrollTop = box.current.scrollHeight; }, [text]);
  return <pre ref={box} className="tool-pre browser-log">{text || "还没有输出"}</pre>;
}

/** 页面弹着的框：画面里看不到，要在这里回答 */
function PageDialog({ kind, message, onAnswer }: { kind: string; message: string; onAnswer: (accept: boolean, text: string) => void }) {
  const [text, setText] = useState("");
  return (
    <div className="note warn browser-note browser-dialog">
      <span>{kind === "beforeunload" ? "页面问：确定要离开吗？" : `页面弹出：${message}`}</span>
      {kind === "prompt" && <input autoFocus value={text} onChange={(e) => setText(e.target.value)} aria-label="回答" />}
      <button className="btn primary" onClick={() => onAnswer(true, text)}>确定</button>
      {kind !== "alert" && <button className="btn" onClick={() => onAnswer(false, "")}>取消</button>}
    </div>
  );
}

/** `fill`：页面跟着这块地方的大小变，铺满不留边；不是的话（AI 的）宽度固定、只跟比例，整个缩放显示 */
function Screen({ projectId, workspace, fill, mine, url, commenting, onComment, onError }: { projectId: string; workspace: string; fill: boolean; mine: boolean; url: string; commenting: boolean; onComment: (message: string) => Promise<void>; onError: (message: string) => void }) {
  /** 下拉框的选项，和列在哪（百分比） */
  const [choices, setChoices] = useState<(BrowserChoices & { left: string; top: string }) | null>(null);
  /** 评论时指着的元素；`pinned` 是点中了，正在写 */
  const [pointed, setPointed] = useState<BrowserElement | null>(null);
  const [pinned, setPinned] = useState(false);
  const [note, setNote] = useState("");
  const [sending, setSending] = useState(false);
  const looking = useRef(false);
  const box = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  /** 看不见的输入框：接住键盘和输入法，放在点的位置，候选词窗口才会出现在旁边 */
  const typing = useRef<HTMLTextAreaElement>(null);
  const [ready, setReady] = useState(false);
  /** 画面对应的页面大小（CSS 像素）；画面本身是它的两倍 */
  const [[width, height], setSize] = useState([WIDTH, HEIGHT]);
  const page = useRef([WIDTH, HEIGHT]);

  useEffect(() => {
    let gone = false;
    void (async () => {
      let after = 0;
      while (!gone) {
        try {
          const frame = await api.browserFrame(projectId, workspace, after);
          if (gone || !frame) continue;
          after = frame[0];
          const picture = new Image();
          picture.src = `data:image/jpeg;base64,${frame[1]}`;
          await picture.decode();
          const [w, h] = frame[2];
          if (w && h && (page.current[0] !== w || page.current[1] !== h)) { page.current = [w, h]; setSize([w, h]); }
          const sheet = canvas.current;
          if (!sheet) return;
          // 页面大小变了，画布跟着画面走；鼠标位置也按它换算
          if (sheet.width !== picture.width || sheet.height !== picture.height) { sheet.width = picture.width; sheet.height = picture.height; }
          sheet.getContext("2d")?.drawImage(picture, 0, 0);
          setReady(true);
        } catch {
          // 浏览器正在关或换端口；外面一秒看一次状态，真关了会换掉这个画面
          after = 0;
          await wait(500);
        }
      }
    })();
    return () => { gone = true; };
  }, [projectId, workspace]);

  // 面板拖动时停一下再改，免得页面跟着一路重排
  useEffect(() => {
    // AI 的画面自己按比例缩放，要量外面那块地方
    const at = box.current?.parentElement;
    if (!at) return;
    const send = () => {
      // 工具栏收起时是 0
      if (at.clientWidth && at.clientHeight) void api.browserResize(projectId, workspace, at.clientWidth, at.clientHeight).catch((e) => onError(String(e)));
    };
    let timer = 0;
    const watch = new ResizeObserver(() => { clearTimeout(timer); timer = window.setTimeout(send, 150); });
    watch.observe(at);
    // 浏览器重开过就回到默认大小，隔一会儿再报一次；没变化时后台什么都不做
    const again = window.setInterval(send, 2000);
    return () => { clearTimeout(timer); clearInterval(again); watch.disconnect(); };
  }, [projectId, workspace, onError]);

  // 一批一批按顺序送：前一批没送完就先攒着，连续的移动和滚动合成一个
  const queue = useRef<BrowserInput[]>([]);
  const sending_ = useRef(false);
  const send = useCallback(async (event: BrowserInput) => {
    const waiting = queue.current, last = waiting[waiting.length - 1];
    if (event.kind === "mouse" && event.phase === "move" && last?.kind === "mouse" && last.phase === "move" && last.buttons === event.buttons) waiting[waiting.length - 1] = event;
    else if (event.kind === "wheel" && last?.kind === "wheel") waiting[waiting.length - 1] = { ...event, dx: last.dx + event.dx, dy: last.dy + event.dy };
    else waiting.push(event);
    if (sending_.current) return;
    sending_.current = true;
    try { while (queue.current.length > 0) await api.browserInput(projectId, workspace, queue.current.splice(0)); }
    catch (e) { queue.current = []; onError(String(e)); }
    finally { sending_.current = false; }
  }, [projectId, workspace, onError]);

  const at = (e: { clientX: number; clientY: number }) => {
    const sheet = canvas.current!, shown = sheet.getBoundingClientRect();
    // 画面按原比例靠左上放，面板刚变大小时四周可能有空
    const [w, h] = page.current, ratio = Math.min(shown.width / sheet.width, shown.height / sheet.height);
    return { x: Math.round((e.clientX - shown.left) / (sheet.width * ratio) * w), y: Math.round((e.clientY - shown.top) / (sheet.height * ratio) * h) };
  };
  useEffect(() => { setPointed(null); setPinned(false); setNote(""); }, [commenting, url]);
  const look = async (e: { clientX: number; clientY: number }) => {
    if (looking.current) return;
    looking.current = true;
    try { setPointed(await api.browserElement(projectId, workspace, at(e).x, at(e).y)); }
    catch (err) { onError(String(err)); }
    finally { looking.current = false; }
  };
  const comment = async () => {
    const sheet = canvas.current;
    if (!pointed || !sheet || !note.trim()) return;
    setSending(true);
    try {
      // 整张画面加一个框，角色一眼能看出指的是哪里
      const shot = document.createElement("canvas");
      shot.width = sheet.width;
      shot.height = sheet.height;
      const pen = shot.getContext("2d")!, ratio = sheet.width / width;
      pen.drawImage(sheet, 0, 0);
      pen.strokeStyle = "#ff3b30";
      pen.lineWidth = 3 * ratio;
      pen.strokeRect(pointed.x * ratio, pointed.y * ratio, pointed.width * ratio, pointed.height * ratio);
      const picture = await new Promise<Blob>((done, fail) => shot.toBlob((b) => b ? done(b) : fail(new Error("截图没有生成")), "image/png"));
      const path = await api.saveAttachment(new File([picture], "页面评论.png", { type: "image/png" }));
      await onComment(`对页面上一个元素的评论：${note.trim()}\n\n页面：${url}\n视口：${width}×${height}\n元素：<${pointed.tag}>${pointed.text ? ` “${pointed.text}”` : ""}\n选择器：${pointed.selector}\n\n附件（用 Read 查看）：\n- ${path}`);
    } catch (err) { onError(String(err)); }
    finally { setSending(false); }
  };

  const pressed = useRef<{ button: string; clicks: number } | null>(null);
  const down = (e: MouseEvent) => {
    // 侧键是 Crewforge 自己的前进后退
    if (e.button > 2) return;
    e.preventDefault();
    setChoices(null);
    if (commenting) {
      void look(e).then(() => setPinned(true));
      return;
    }
    const box = canvas.current!.getBoundingClientRect();
    if (typing.current) {
      typing.current.style.left = `${e.clientX - box.left}px`;
      typing.current.style.top = `${e.clientY - box.top}px`;
      typing.current.focus({ preventScroll: true });
    }
    pressed.current = { button: BUTTONS[e.button], clicks: Math.max(1, e.detail) };
    void send({ kind: "mouse", phase: "down", ...at(e), ...pressed.current, buttons: e.buttons, modifiers: modifiers(e) });
  };
  // 按住拖到外面也要收到，所以听整个窗口的
  useEffect(() => {
    const move = (e: globalThis.MouseEvent) => {
      if (pressed.current) void send({ kind: "mouse", phase: "move", ...at(e), button: pressed.current.button, buttons: e.buttons, clicks: 0, modifiers: modifiers(e) });
    };
    const up = (e: globalThis.MouseEvent) => {
      if (!pressed.current) return;
      const where = at(e), [w, h] = page.current;
      void send({ kind: "mouse", phase: "up", ...where, ...pressed.current, buttons: e.buttons, modifiers: modifiers(e) }).then(async () => {
        // 等这批送到了再问是不是点中了下拉框
        while (sending_.current) await wait(20);
        const found = await api.browserChoices(projectId, workspace).catch(() => null);
        setChoices(found && { ...found, left: `${where.x / w * 100}%`, top: `${where.y / h * 100}%` });
      });
      pressed.current = null;
    };
    const wheel = (e: WheelEvent) => {
      e.preventDefault();
      const line = e.deltaMode === 1 ? 16 : 1;
      void send({ kind: "wheel", ...at(e), dx: e.deltaX * line, dy: e.deltaY * line, modifiers: modifiers(e) });
    };
    const target = canvas.current;
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
    target?.addEventListener("wheel", wheel, { passive: false });
    return () => { window.removeEventListener("mousemove", move); window.removeEventListener("mouseup", up); target?.removeEventListener("wheel", wheel); };
  }, [send]);

  const key = (e: KeyboardEvent<HTMLTextAreaElement>, isDown: boolean) => {
    // 输入法正在用这个键
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    const name = e.key.toLowerCase();
    if (e.metaKey && (name === "c" || name === "x")) {
      e.preventDefault();
      if (isDown) void api.browserCopy(projectId, workspace, name === "x").then((text) => { if (text) return navigator.clipboard.writeText(text); }).catch((err) => onError(`没有复制上：${err}`));
      return;
    }
    // 粘贴等 paste 事件；别的 Cmd 组合和 Ctrl+` 是 Crewforge 自己的
    if (e.metaKey && !META.includes(name) || e.ctrlKey && name === "`") return;
    e.preventDefault();
    const text = !isDown || e.metaKey || e.ctrlKey ? "" : e.key === "Enter" ? "\r" : e.key.length === 1 ? e.key : "";
    void send({ kind: "key", down: isDown, key: e.key, code: e.code, virtual_key: e.keyCode, modifiers: modifiers(e), text });
  };

  return (
    <div ref={box} className={`browser-screen ${fill ? "fill" : ""}`} style={fill ? undefined : { aspectRatio: `${width} / ${height}`, width: `min(100cqw, ${100 * width / height}cqh)` }}>
      <canvas ref={canvas} width={WIDTH} height={HEIGHT} onMouseDown={down} onContextMenu={(e) => e.preventDefault()}
        onMouseMove={(e) => { if (commenting) { if (!pinned) void look(e); return; } if (!pressed.current) void send({ kind: "mouse", phase: "move", ...at(e), button: "none", buttons: 0, clicks: 0, modifiers: modifiers(e) }); }} />
      <textarea ref={typing} className="browser-typing" aria-label="在页面里输入" autoCapitalize="off" autoCorrect="off" spellCheck={false}
        onKeyDown={(e) => key(e, true)} onKeyUp={(e) => key(e, false)}
        onCompositionUpdate={(e) => void send({ kind: "compose", text: e.data })}
        onCompositionEnd={(e) => { void send(e.data ? { kind: "insert", text: e.data } : { kind: "compose", text: "" }); e.currentTarget.value = ""; }}
        onInput={(e) => {
          // 表情面板、听写这类不经过按键的
          if ((e.nativeEvent as InputEvent).isComposing) return;
          const text = e.currentTarget.value;
          e.currentTarget.value = "";
          if (text) void send({ kind: "insert", text });
        }}
        onPaste={(e) => { e.preventDefault(); const text = e.clipboardData.getData("text/plain"); if (text) void send({ kind: "insert", text }); }} />
      {/* 我自己的页面有真的鼠标指着；AI 的要另外画 */}
      {!mine && <Pointer kind="mouse" width={width} height={height} read={() => api.browserPointer(projectId, workspace)} />}
      {commenting && pointed && <>
        <div className="browser-pointed" style={{ left: `${pointed.x / width * 100}%`, top: `${pointed.y / height * 100}%`, width: `${pointed.width / width * 100}%`, height: `${pointed.height / height * 100}%` }} />
        {pinned && (
          <form className="browser-comment" onSubmit={(e) => { e.preventDefault(); void comment(); }}>
            <div className="hint">&lt;{pointed.tag}&gt; {pointed.text}</div>
            <textarea autoFocus rows={3} aria-label="评论" placeholder="哪里不对、想改成什么" value={note} onChange={(e) => setNote(e.target.value)}
              onKeyDown={(e) => { if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); void comment(); } if (e.key === "Escape") setPinned(false); }} />
            <div className="btns">
              <button className="btn primary" disabled={sending || !note.trim()}>发给对话</button>
              <button type="button" className="btn" onClick={() => { setPinned(false); setNote(""); }}>取消</button>
            </div>
          </form>
        )}
      </>}
      {choices && (
        <ul className="browser-choices" role="listbox" style={{ left: choices.left, top: choices.top }}>
          {choices.options.map((label, i) => (
            <li key={i}><button role="option" aria-selected={i === choices.selected} onClick={() => { setChoices(null); void api.browserChoose(projectId, workspace, i).catch((e) => onError(String(e))); }}>{label || "（空）"}</button></li>
          ))}
        </ul>
      )}
      {!ready && <div className="browser-loading"><StateIcon name="spinner" label="等画面" spin /></div>}
    </div>
  );
}
