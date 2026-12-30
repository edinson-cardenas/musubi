import type { Saving } from "../lib/session";
import { Mark } from "./Brand";
import { Icon, type IconName } from "./Icon";

const SAVING: Record<Saving, { icon: IconName | null; text: string }> = {
  saved: { icon: "check", text: "Guardado" },
  saving: { icon: null, text: "Guardando…" },
  failed: { icon: "alert", text: "Sin guardar" },
};

export function TopBar({
  name,
  saving,
  opening,
  undo,
  redo,
  onUndo,
  onRedo,
  onOpen,
  onClose,
}: {
  name: string;
  saving: Saving;
  opening: boolean;
  /** Qué se desharía. Vacío si no hay nada. */
  undo: string | null;
  redo: string | null;
  onUndo: () => void;
  onRedo: () => void;
  onOpen: () => void;
  onClose: () => void;
}) {
  const { icon, text } = SAVING[saving];
  return (
    <header className="topbar">
      <Mark />
      <h1 title={name}>{name}</h1>
      <p className={`saving ${saving}`} role="status">
        {icon ? <Icon name={icon} /> : <span className="spinner" />}
        {text}
      </p>
      <div className="actions">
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
        <span className="divider" />
        <button type="button" className="button" disabled={opening} onClick={onOpen}>
          <Icon name="folder" />
          Abrir otro
        </button>
        <button type="button" className="button" onClick={onClose}>
          Cerrar proyecto
        </button>
      </div>
    </header>
  );
}
