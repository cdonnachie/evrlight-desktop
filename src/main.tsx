import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { tauriBackend } from "./api/client";
import App from "./App";
import NotDesktop from "./pages/NotDesktop";
import "./styles.css";

async function start(): Promise<void> {
  const container = document.getElementById("root");
  if (!container) return;
  const root = createRoot(container);

  // Inside the desktop app: always the real backend, nothing else is considered.
  if ("__TAURI_INTERNALS__" in window) {
    root.render(
      <StrictMode>
        <App backend={tauriBackend} demo={null} />
      </StrictMode>,
    );
    return;
  }

  // Demo data exists only for developing the interface in a browser. In a
  // production build `import.meta.env.DEV` is the constant `false`, so this
  // branch and the module it imports are removed from the bundle entirely.
  if (import.meta.env.DEV) {
    if (new URLSearchParams(window.location.search).get("demo") === "1") {
      const { createDemoBackend } = await import("./dev/demoBackend");
      const demo = createDemoBackend();
      root.render(
        <StrictMode>
          <App backend={demo.backend} demo={demo.controls} />
        </StrictMode>,
      );
      return;
    }
  }

  root.render(
    <StrictMode>
      <NotDesktop />
    </StrictMode>,
  );
}

void start();
