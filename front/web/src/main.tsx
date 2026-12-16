import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { DataRoot } from "./hooks";
import { takeLinkToken } from "./invitation";
import { openProvider } from "./provider";
import "./styles.css";

const root = createRoot(document.getElementById("root")!);
// An invitation link (/i/<token>): the token leaves the address before anything else runs.
const invitation = takeLinkToken();

openProvider().then(
  (provider) =>
    root.render(
      <StrictMode>
        <DataRoot provider={provider} invitation={invitation}>
          <App />
        </DataRoot>
      </StrictMode>,
    ),
  (error) => {
    console.error(error);
    root.render(
      <main className="page page--narrow">
        <p role="alert" className="notice notice--error">
          Family Todo could not start in this browser (it needs WebAssembly). Reload to try again.
        </p>
      </main>,
    );
  },
);
