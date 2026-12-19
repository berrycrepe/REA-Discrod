import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "./ui/tokens.css";
import "./ui/app.css";
import { App } from "./ui/App";

/**
 * Development entry point.
 *
 * The sign-in flow and the live gateway wiring are the remaining Phase 9 work; this renders the
 * shell against the local store so the panes and the degraded states can be exercised. It is
 * stated plainly here rather than left for someone to discover.
 */
const root = document.getElementById("root");
if (root !== null) {
  createRoot(root).render(
    <StrictMode>
      <App accountId="dev" state="connected" conversations={[]} myCaps="0" />
    </StrictMode>,
  );
}
