// 点了按钮之后、做完之前：那个按钮转圈，再点不算。不用每个按钮各自记“正在执行”。
let clicked: HTMLButtonElement | null = null;

// 在最外层、React 之前收到点击
window.addEventListener("click", (e) => {
  const button = e.target instanceof Element ? e.target.closest("button") : null;
  if (button?.getAttribute("aria-busy") === "true") {
    e.preventDefault();
    e.stopImmediatePropagation();
    return;
  }
  clicked = button;
}, true);
// 用键盘做的（比如在输入框里回车发送）和之前点过的按钮无关；键盘按下按钮时，后面还会来一次 click
window.addEventListener("keydown", () => { clicked = null; }, true);

/** 做 `run`，做完之前刚点的那个按钮转圈、不能再点。中间先弹窗确认的，算在弹窗之前点的那个按钮上。 */
export async function whileBusy<T>(run: () => Promise<T>): Promise<T> {
  const button = clicked;
  clicked = null;
  button?.setAttribute("aria-busy", "true");
  try { return await run(); } finally { button?.removeAttribute("aria-busy"); }
}
