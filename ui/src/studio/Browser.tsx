// 工具栏里的浏览器页：当前需求或对话自己的产品服务和浏览器。AI 操作的和这里看到的是同一个，点一下就能接手。
// 画面是后台 Chrome 传来的图片，鼠标、键盘、输入法都要自己转过去（docs/design-workspace-debug.md 第 8 节）。
import { useCallback, useEffect, useRef, useState } from "react";
import type { KeyboardEvent, MouseEvent } from "react";
import { StateIcon } from "../common";
import { api } from "./api";
import type { BrowserInput, BrowserView } from "./types";

/** 页面固定的大小（和 debug/chrome.rs 的 SIZE 一致），这里按比例缩放显示 */
const WIDTH = 1280, HEIGHT = 800;
const BUTTONS = ["left", "middle", "right"];
/** 转给页面的 Cmd 快捷键；别的留给 Crewforge 自己。复制、剪切、粘贴另外处理 */
const META = ["a", "z", "backspace", "arrowleft", "arrowright", "arrowup", "arrowdown", "enter"];
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
const modifiers = (e: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) => (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);

export function BrowserPage({ projectId, workspace, label, onDraft }: {
  projectId: string;
  /** 需求号或对话号；空是项目主目录，没有自己的浏览器 */
  workspace: string;
  label: string;
  /** 让开发在对话里写启动命令 */
  onDraft: () => void;
}) {
  const [view, setView] = useState<BrowserView | null>(null);
  const [reason, setReason] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState("");
  const [logOpen, setLogOpen] = useState(false);
  const [loginOpen, setLoginOpen] = useState(false);
  const [told, setTold] = useState("");
  const running = view?.service.kind === "running";
  const open = running && !!view?.page;

  const refresh = useCallback(async () => {
    try { setView(await api.browser(projectId, workspace)); setReason(""); }
    catch (e) { setView(null); setReason(String(e)); }
  }, [projectId, workspace]);
  useEffect(() => {
    let gone = false;
    void (async () => { while (!gone) { await refresh(); await wait(1000); } })();
    return () => { gone = true; };
  }, [refresh]);

  const act = async (what: string, work: () => Promise<unknown>) => {
    setBusy(what);
    setError("");
    try { await work(); } catch (e) { setError(String(e)); } finally { setBusy(""); await refresh(); }
  };
  const show = () => act("show", () => api.browserShow(projectId, workspace));
  const service = (action: "start" | "restart" | "stop") => act(action, () => api.browserService(projectId, workspace, action));

  // 服务一能用就把浏览器打开；没打开成功的不反复试，留给人点
  const shownFor = useRef("");
  const url = view?.service.kind === "running" ? view.service.url : "";
  useEffect(() => {
    if (!url) { shownFor.current = ""; return; }
    if (!view?.page && shownFor.current !== url) { shownFor.current = url; void show(); }
  }, [url, view?.page]);

  const login = (action: "remember" | "use" | "forget", done: string) => act("login", async () => { await api.browserLogin(projectId, workspace, action); setTold(done); setLoginOpen(false); });
  useEffect(() => { if (!told) return; const timer = setTimeout(() => setTold(""), 4000); return () => clearTimeout(timer); }, [told]);
  const state = view?.service;
  const starting = state?.kind === "starting" || busy === "start" || busy === "restart";
  return (
    <section className="browser" aria-label="浏览器">
      <Bar view={view} label={label} starting={starting} busy={!!busy} logOpen={logOpen} onLog={() => setLogOpen((v) => !v)} loginOpen={loginOpen} onLogin={() => setLoginOpen((v) => !v)} onService={service}
        onGo={(go) => act("go", () => api.browserGo(projectId, workspace, go))} />
      {loginOpen && open && (
        <div className="note ok browser-note browser-dialog">
          <span>{view.login ? `这个项目记住过登录（${new Date(view.login).toLocaleString("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" })}）。` : ""}记住之后，新的需求和对话第一次打开浏览器就带上这个登录。只存在本机，不存密码；产品自己设的过期照样会过期。</span>
          <button className="btn primary" disabled={!!busy} onClick={() => login("remember", "记住了现在的登录")}>{view.login ? "换成现在的登录" : "记住现在的登录"}</button>
          {view.login && <button className="btn" disabled={!!busy} onClick={() => login("use", "已经放进这个浏览器")}>在这里用记住的</button>}
          {view.login && <button className="btn" disabled={!!busy} onClick={() => login("forget", "清掉了")}>清掉</button>}
        </div>
      )}
      {told && <div className="note ok browser-note">{told}</div>}
      {error && !(state?.kind === "failed" && state.why === error) && <div className="note bad browser-note">{error}</div>}
      {view?.page && view.page.tabs.length > 1 && (
        <div className="browser-tabs" role="tablist" aria-label="标签页">
          {[...view.page.tabs].sort((a, b) => a[0] - b[0]).map(([number, title]) => {
            const current = number === view.page!.tabs[view.page!.tabs.length - 1][0];
            return <button key={number} role="tab" aria-selected={current} className={current ? "on" : ""} onClick={() => act("go", () => api.browserGo(projectId, workspace, current ? { kind: "close_tab" } : { kind: "switch_tab", number }))} title={current ? "关掉这个标签页" : title}>{title || "空白页"}{current && <StateIcon name="x" />}</button>;
          })}
        </div>
      )}
      {view?.page?.blocked && <div className="note warn browser-note">页面想去别的地址，已经拦下：{view.page.blocked}</div>}
      {view?.page?.dialog && <PageDialog kind={view.page.dialog[0]} message={view.page.dialog[1]} onAnswer={(accept, text) => act("go", () => api.browserGo(projectId, workspace, { kind: "dialog", accept, text }))} />}
      <div className="browser-body">
        {open ? <Screen key={`${projectId}/${workspace}`} projectId={projectId} workspace={workspace} onError={setError} />
          : (
            <div className="placeholder">
              {reason ? <div className="hint">{reason}</div>
                : !state || busy === "show" ? <StateIcon name="spinner" label={state ? "正在打开浏览器" : "加载中"} spin />
                : state.kind === "not_set" ? <>
                  <h2>还不知道怎么启动这个项目</h2>
                  <div className="hint">要在项目里写一份启动命令（dev-service.json）。可以让开发在对话里写，你看过再确认。</div>
                  <button className="btn primary" onClick={onDraft}><StateIcon name="code" /> 让开发写</button>
                </> : state.kind === "unconfirmed" ? <>
                  <h2>确认启动命令</h2>
                  <pre className="tool-pre browser-command">{state.command}</pre>
                  <div className="hint">{"确认后，这个项目的每个需求和对话都用它启动自己的服务，AI 也可以自己启动和重启。命令直接在你的电脑上运行，没有沙箱；以后命令变了会再问你。{port} 由 Crewforge 换成各自的端口。"}</div>
                  <button className="btn primary" disabled={!!busy} onClick={() => act("confirm", async () => { await api.browserConfirm(projectId, workspace, state.command); await api.browserService(projectId, workspace, "start"); })}><StateIcon name="check" /> 确认并启动</button>
                </> : starting ? <>
                  <StateIcon name="spinner" label="正在启动" spin />
                  <div className="hint">正在启动产品服务</div>
                  <Log text={view?.log ?? ""} />
                </> : state.kind === "running" ? <button className="btn primary" disabled={!!busy} onClick={show}><StateIcon name="eye" /> 打开浏览器</button>
                : <>
                  <h2>{state.kind === "failed" ? "产品服务没有启动成功" : state.kind === "exited" ? `产品服务自己${state.how}` : "产品服务没有启动"}</h2>
                  {state.kind === "failed" ? <pre className="tool-pre bad browser-command">{state.why}</pre> : state.kind === "exited" && <Log text={view?.log ?? ""} />}
                  <button className="btn primary" disabled={!!busy} onClick={() => service("start")}><StateIcon name="play" /> 启动</button>
                </>}
            </div>
          )}
        {view?.person && <div className="browser-person"><StateIcon name="person" /> 你在操作，AI 等着</div>}
      </div>
      {logOpen && running && <Log text={view?.log ?? ""} />}
    </section>
  );
}

function Bar({ view, label, starting, busy, logOpen, onLog, loginOpen, onLogin, onService, onGo }: {
  view: BrowserView | null; label: string; starting: boolean; busy: boolean; logOpen: boolean; loginOpen: boolean;
  onLog: () => void; onLogin: () => void; onService: (action: "restart" | "stop") => void;
  onGo: (go: { kind: "back" | "forward" | "reload" | "close_tab" } | { kind: "open"; url: string } | { kind: "switch_tab"; number: number }) => void;
}) {
  const page = view?.page;
  const [typed, setTyped] = useState<string | null>(null);
  const running = view?.service.kind === "running";
  const button = (name: string, title: string, onClick: () => void, disabled = false) => <button className="link" onClick={onClick} disabled={disabled} title={title} aria-label={title}><StateIcon name={name} /></button>;
  return (
    <div className="terminal-head browser-head">
      <b className="scope-name" title={label}>{label}</b>
      {page && <>
        {button("prev", "后退", () => onGo({ kind: "back" }))}
        {button("next", "前进", () => onGo({ kind: "forward" }))}
        {button("refresh", "刷新页面", () => onGo({ kind: "reload" }))}
        <input className="browser-url" aria-label="地址" title={page.title} value={typed ?? page.url} spellCheck={false}
          onChange={(e) => setTyped(e.target.value)} onFocus={(e) => e.target.select()} onBlur={() => setTyped(null)}
          onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing) { onGo({ kind: "open", url: e.currentTarget.value }); e.currentTarget.blur(); } }} />
      </>}
      <span className="spacer" />
      {starting && <span className="hint">启动中</span>}
      {page && <button className={`link ${loginOpen ? "on" : ""}`} onClick={onLogin} title="记住登录，新的需求和对话自动带上">登录</button>}
      {running && !view?.testing && <button className={`link ${logOpen ? "on" : ""}`} onClick={onLog} title="产品服务的日志">日志</button>}
      {running && !view?.testing && <button className="link" disabled={busy} onClick={() => onService("restart")} title="重启产品服务">重启服务</button>}
      {(running || view?.service.kind === "starting") && !view?.testing && <button className="link" onClick={() => onService("stop")} title="停止产品服务">停止</button>}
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

function Screen({ projectId, workspace, onError }: { projectId: string; workspace: string; onError: (message: string) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  /** 看不见的输入框：接住键盘和输入法，放在点的位置，候选词窗口才会出现在旁边 */
  const typing = useRef<HTMLTextAreaElement>(null);
  const [ready, setReady] = useState(false);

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
          canvas.current?.getContext("2d")?.drawImage(picture, 0, 0, WIDTH, HEIGHT);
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

  // 一批一批按顺序送：前一批没送完就先攒着，连续的移动和滚动合成一个
  const queue = useRef<BrowserInput[]>([]);
  const sending = useRef(false);
  const send = useCallback(async (event: BrowserInput) => {
    const waiting = queue.current, last = waiting[waiting.length - 1];
    if (event.kind === "mouse" && event.phase === "move" && last?.kind === "mouse" && last.phase === "move" && last.buttons === event.buttons) waiting[waiting.length - 1] = event;
    else if (event.kind === "wheel" && last?.kind === "wheel") waiting[waiting.length - 1] = { ...event, dx: last.dx + event.dx, dy: last.dy + event.dy };
    else waiting.push(event);
    if (sending.current) return;
    sending.current = true;
    try { while (queue.current.length > 0) await api.browserInput(projectId, workspace, queue.current.splice(0)); }
    catch (e) { queue.current = []; onError(String(e)); }
    finally { sending.current = false; }
  }, [projectId, workspace, onError]);

  const at = (e: { clientX: number; clientY: number }) => {
    const box = canvas.current!.getBoundingClientRect();
    return { x: Math.round((e.clientX - box.left) / box.width * WIDTH), y: Math.round((e.clientY - box.top) / box.height * HEIGHT) };
  };
  const pressed = useRef<{ button: string; clicks: number } | null>(null);
  const down = (e: MouseEvent) => {
    // 侧键是 Crewforge 自己的前进后退
    if (e.button > 2) return;
    e.preventDefault();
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
      void send({ kind: "mouse", phase: "up", ...at(e), ...pressed.current, buttons: e.buttons, modifiers: modifiers(e) });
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
    <div className="browser-screen">
      <canvas ref={canvas} width={WIDTH} height={HEIGHT} onMouseDown={down} onContextMenu={(e) => e.preventDefault()}
        onMouseMove={(e) => { if (!pressed.current) void send({ kind: "mouse", phase: "move", ...at(e), button: "none", buttons: 0, clicks: 0, modifiers: modifiers(e) }); }} />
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
      {!ready && <div className="browser-loading"><StateIcon name="spinner" label="等画面" spin /></div>}
    </div>
  );
}
