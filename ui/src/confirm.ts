// 动手之前先问一声。不要用 window.confirm：Tauri 的对话框插件把它换成了异步的，返回的 Promise 当条件用永远成立，
// 弹窗还开着、甚至点了取消，事情已经做了（src-tauri/tests/ui_rules.rs 会拦）。
import { confirm } from "@tauri-apps/plugin-dialog";

/** 点了“确定”才执行 `then`；取消、关掉弹窗、弹不出来都不执行。 */
export async function ifConfirmed(message: string, then: () => unknown, ok = "确定") {
  if (await confirm(message, { title: "请确认", kind: "warning", okLabel: ok, cancelLabel: "取消" })) await then();
}
