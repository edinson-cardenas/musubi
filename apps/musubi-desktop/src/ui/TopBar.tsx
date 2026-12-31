import type { PageItem } from "../generated/types";
import type { Saving } from "../lib/session";
import { type Screen, type Step, STEPS } from "../lib/steps";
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
  screen,
  saving,
  undo,
  redo,
  onUndo,
  onRedo,
  onHome,
  onScreen,
}: {
  name: string;
  pages: readonly PageItem[];
  screen: Screen;
  saving: Saving;
  /** Qué se desharía. Vacío si no hay nada. */
  undo: string | null;
  redo: string | null;
  onUndo: () => void;
  onRedo: () => void;
  onHome: () => void;
  onScreen: (screen: Screen) => void;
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
      <Steps pages={pages} screen={screen} onScreen={onScreen} />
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

/** Los pasos del capítulo. Solo se puede ir a los que ya tienen pantalla. */
function Steps({
  pages,
  screen,
  onScreen,
}: {
  pages: readonly PageItem[];
  screen: Screen;
  onScreen: (screen: Screen) => void;
}) {
  const missing = pages.filter(({ unavailable }) => unavailable !== null).length;
  const imported = pages.length > 0 && missing === 0;
  const explain = (step: Step): string => {
    if (step.screen === "pages") {
      if (pages.length === 0) return "La importación no llegó a empezar";
      return missing > 0
        ? `${missing === 1 ? "Falta" : "Faltan"} ${plural(missing, "página", "páginas")}`
        : "Todas las páginas están importadas";
    }
    if (step.screen === "balloons") return "Marca los textos y las viñetas";
    return step.now ? "Por ahora, el texto original se corrige y se escribe en Globos" : "Todavía no";
  };
  return (
    <ol className="path" aria-label="Pasos del capítulo">
      {STEPS.map((step, index) => {
        const target = step.screen;
        const isCurrent = target === screen;
        const isDone = target === "pages" && imported && !isCurrent;
        const why = explain(step);
        const content = (
          <>
            <span className="number" aria-hidden="true">
              {isDone ? <Icon name="check" /> : index + 1}
            </span>
            <span className="name">{step.name}</span>
            {target === "pages" && missing > 0 && (
              <span className="alarm" aria-hidden="true">
                {missing}
              </span>
            )}
            <span className="hidden">: {why}</span>
          </>
        );
        return (
          <li
            key={step.name}
            className={isDone ? "done" : undefined}
            aria-current={isCurrent ? "step" : undefined}
            title={why}
          >
            {target ? (
              <button
                type="button"
                // Sin ninguna página no hay nada que marcar.
                disabled={target === "balloons" && missing === pages.length}
                onClick={() => !isCurrent && onScreen(target)}
              >
                {content}
              </button>
            ) : (
              content
            )}
          </li>
        );
      })}
    </ol>
  );
}
