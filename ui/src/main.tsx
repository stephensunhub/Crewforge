import React from "react";
import ReactDOM from "react-dom/client";
// 旧版界面（App.tsx 及各 *View.tsx）暂时保留、不再使用，重写完成后删除
import Studio from "./studio/Studio";
import "./styles.css";

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <Studio />
  </React.StrictMode>,
);
