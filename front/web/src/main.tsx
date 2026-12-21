import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { AccountRoot } from "./account";
import { App } from "./App";
import { DataRoot } from "./generated/hooks";
import { takeLinkToken } from "./invitation";
import { openData } from "./provider";
import "./styles.css";

const root = createRoot(document.getElementById("root")!);
// An invitation link (/i/<token>): the token leaves the address before anything else runs.
const invitation = takeLinkToken();

openData().then(
  (data) =>
    root.render(
      <StrictMode>
        <DataRoot data={data}>
          <AccountRoot data={data} invitation={invitation}>
            <App />
          </AccountRoot>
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
