import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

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
