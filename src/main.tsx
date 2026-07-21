import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";

import App from "./app/App";
import { HudProvider } from "./state/HudProvider";
import "./styles.css";

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <HudProvider>
      <App />
    </HudProvider>
  </StrictMode>,
);

// Show and focus the window after the first frame to avoid black flash.
requestAnimationFrame(() => {
  void getCurrentWindow().show().then(() => void getCurrentWindow().setFocus());
});
