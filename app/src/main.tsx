import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { installFakeCoreIfNeeded } from "./fake/install";
import "./styles.css";

// Outside the Tauri window (`bun run dev`, the Playwright tests) the commands are answered by a fake core.
void installFakeCoreIfNeeded().then(() => {
  const root = document.getElementById("root");
  if (!root) throw new Error("no #root");
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
});
