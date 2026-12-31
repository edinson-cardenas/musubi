import type { PageItem } from "../generated/types";
import type { Saving } from "../lib/session";
import { STEPS } from "../lib/steps";
import { Mark } from "./Brand";
import { Icon, type IconName } from "./Icon";
import { plural } from "./PageList";

const SAVING: Record<Saving, { icon: IconName | null; text: string }> = {
  saved: { icon: "check", text: "Guardado" },
  saving: { icon: null, text: "Guardando…" },
  failed: { icon: "alert", text: "Sin guardar" },
};

export function TopBar({
  name,
  pages,
  saving,
  undo,
  redo,
  onUndo,
  onRedo,
  onHome,
}: {
  name: string;
  pages: readonly PageItem[];
  saving: Saving;
  /** Qué se desharía. Vacío si no hay nada. */
  undo: string | null;
  redo: string | null;
  onUndo: () => void;
  onRedo: () => void;
  onHome: () => void;
}) {
  const { icon, text } = SAVING[saving];
  return (
    <header className="topbar">
      <div className="place">
        <button
          type="button"
          className="home-button"
          title="Volver al Inicio"
          aria-label="Volver al Inicio"
          onClick={onHome}
        >
          <Icon name="previous" />
          <Mark />
        </button>
        <div className="chapter">
          <h1 title={name}>{name}</h1>
          <p>{plural(pages.length, "página", "páginas")}</p>
        </div>
      </div>
      <Steps missing={pages.filter(({ unavailable }) => unavailable !== null).length} />
      <div className="actions">
        <p className={`saving ${saving}`} role="status">
          {icon ? <Icon name={icon} /> : <span className="spinner" />}
          {text}
        </p>
        <button
          type="button"
          className="tool"
          title={undo ? `${undo} (Ctrl+Z)` : "Nada que deshacer"}
          aria-label={undo || "Deshacer"}
          aria-keyshortcuts="Control+Z"
          disabled={!undo}
          onClick={onUndo}
        >
          <Icon name="undo" />
        </button>
        <button
          type="button"
          className="tool"
          title={redo ? `${redo} (Ctrl+Mayús+Z)` : "Nada que rehacer"}
          aria-label={redo || "Rehacer"}
          aria-keyshortcuts="Control+Shift+Z"
          disabled={!redo}
          onClick={onRedo}
        >
          <Icon name="redo" />
        </button>
      </div>
    </header>
  );
}

const CURRENT = "Globos";

/** Dónde está el capítulo. No son botones: Globos es la única pantalla que hay. */
function Steps({ missing }: { missing: number }) {
  const explain = (step: string, exists: boolean): string => {
    if (step === "Páginas") {
      return missing > 0
        ? `${missing === 1 ? "Falta" : "Faltan"} ${plural(missing, "página", "páginas")}`
        : "Todas las páginas están importadas";
    }
    if (step === CURRENT) return "Estás aquí";
    return exists ? "Por ahora, el texto original se escribe en Globos" : "Todavía no";
  };
  return (
    <ol className="path" aria-label="Pasos del capítulo">
      {STEPS.map(({ name, now }, index) => {
        const done = name === "Páginas" && missing === 0;
        const why = explain(name, now !== undefined);
        return (
          <li
            key={name}
            className={done ? "done" : undefined}
            aria-current={name === CURRENT ? "step" : undefined}
            title={why}
          >
            <span className="number" aria-hidden="true">
              {done ? <Icon name="check" /> : index + 1}
            </span>
            <span className="name">{name}</span>
            {name === "Páginas" && missing > 0 && (
              <span className="alarm" aria-hidden="true">
                {missing}
              </span>
            )}
            <span className="hidden">: {why}</span>
          </li>
        );
      })}
    </ol>
  );
}
