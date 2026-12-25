import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import { Guard } from "./kit/ui/guard";
import "./index.css";

const rootEl = document.getElementById("root");
if (!rootEl) throw new Error("Missing #root element");

createRoot(rootEl).render(
  <StrictMode>
    <Guard><App /></Guard>
  </StrictMode>,
);
