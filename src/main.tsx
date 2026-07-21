import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import App from "./app/App";
import { HudProvider } from "./state/HudProvider";
import "./styles.css";

// The window is revealed by useWindowChrome() once it has been sized to the
// rendered content (prevents a black flash and a giant transparent frame).
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <HudProvider>
      <App />
    </HudProvider>
  </StrictMode>,
);
