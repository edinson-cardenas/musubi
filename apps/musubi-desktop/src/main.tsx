import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { backend } from "./backend";
import { isTyping } from "./lib/shortcuts";
import { Session } from "./lib/session";
import "./styles.css";

// El menú del navegador solo sirve para copiar y pegar texto.
window.addEventListener("contextmenu", (event) => {
  if (!isTyping(event.target)) event.preventDefault();
});
// Soltar un archivo en la ventana no hace nada.
for (const type of ["dragover", "drop"]) {
  window.addEventListener(type, (event) => event.preventDefault());
}

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App session={new Session(backend)} />
    </StrictMode>,
  );
}
