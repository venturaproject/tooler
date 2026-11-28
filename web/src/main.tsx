import React from "react";
import { createRoot } from "react-dom/client";
import { App } from "./ui";
import "./style.css";

const fragment = new URLSearchParams(location.hash.slice(1));
const launchToken = fragment.get("token");
if (launchToken) {
  sessionStorage.setItem("tooler-ui-token", launchToken);
  history.replaceState(null, "", location.pathname + location.search);
}

createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>,
);
