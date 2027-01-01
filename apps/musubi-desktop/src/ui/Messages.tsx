import { useState } from "react";
import type { CommandError } from "../generated/types";
import { type Failure, type Notice, toCommandError } from "../lib/session";
import { Icon } from "./Icon";

const EDIT_NAMES = {
  createRegion: "la región nueva",
  setRegionShape: "la forma de la región",
  setRegionKind: "el tipo de la región",
  setSourceText: "el texto",
  orderRegions: "el orden de las regiones",
  archiveRegion: "que se quitó la región",
  createPanel: "la viñeta nueva",
  setPanelShape: "la forma de la viñeta",
  orderPanels: "el orden de las viñetas",
  archivePanel: "que se quitó la viñeta",
  resolveRegionConflict: "lo que decidiste sobre la región",
  resolvePanelConflict: "lo que decidiste sobre la viñeta",
} as const;

/** Avisos sobre la página: lo que falló y qué se puede hacer. */
export function Messages({
  failure,
  notice,
  unread,
  synced,
  tip,
  onCopy,
  onRetry,
  onDiscard,
  onDismiss,
  onOpenPage,
  onReload,
  onSyncedSeen,
}: {
  failure: Failure | null;
  notice: Notice | null;
  unread: CommandError | null;
  synced: boolean;
  tip: string | null;
  /** Falla si el texto no quedó en el portapapeles. */
  onCopy: (text: string) => Promise<void>;
  onRetry: () => void;
  onDiscard: () => void;
  onDismiss: () => void;
  onOpenPage: (page: string) => void;
  onReload: () => void;
  onSyncedSeen: () => void;
}) {
  return (
    <>
      <div className="messages">
        {synced && (
          <div className="message" role="status">
            <Icon name="alert" />
            <p>
              <strong>El proyecto está en una carpeta de OneDrive</strong>, que puede dañar la base
              al sincronizarla. Pausa la sincronización o usa una carpeta que no se sincronice.
            </p>
            <button type="button" className="button" onClick={onSyncedSeen}>
              Entendido
            </button>
          </div>
        )}
        <div className="alerts" role="alert">
          {failure && <FailureMessage {...{ failure, onCopy, onRetry, onDiscard }} />}
          {unread && (
            <div className="message problem">
              <Icon name="alert" />
              <p>
                <strong>Se guardó un cambio, pero no se pudo volver a leer la página.</strong>{" "}
                {unread.message} {unread.hint}
              </p>
              <button type="button" className="button primary" onClick={onReload}>
                Volver a leerla
              </button>
            </div>
          )}
          {notice && (
            <div className="message problem">
              <Icon name="alert" />
              <p>
                <strong>{notice.error.message}</strong> {notice.error.hint}
              </p>
              {notice.page !== null && (
                <button type="button" className="button" onClick={() => onOpenPage(notice.page!)}>
                  Reintentar
                </button>
              )}
              <button
                type="button"
                className="tool small"
                title="Cerrar el aviso"
                aria-label="Cerrar el aviso"
                onClick={onDismiss}
              >
                <Icon name="close" />
              </button>
            </div>
          )}
        </div>
      </div>
      <div role="status">{tip !== null && <p className="message tip">{tip}</p>}</div>
    </>
  );
}

function FailureMessage({
  failure: { error, reread, edit },
  onCopy,
  onRetry,
  onDiscard,
}: {
  failure: Failure;
  onCopy: (text: string) => Promise<void>;
  onRetry: () => void;
  onDiscard: () => void;
}) {
  /** Último texto que se intentó copiar y por qué no se pudo. */
  const [copy, setCopy] = useState<{ text: string; error: CommandError | null } | null>(null);
  const text = edit.type === "setSourceText" ? edit.text : null;
  const attempt = copy !== null && copy.text === text ? copy : null;
  const copyText = async (text: string) => {
    // Lo que se dijo del intento anterior ya no vale para este.
    setCopy(null);
    setCopy({ text, error: await onCopy(text).then(() => null, toCommandError) });
  };
  // Repetir algo que no es válido vuelve a fallar. Se corrige o se descarta.
  const useful = error.code !== "rejected" && error.code !== "missing";
  return (
    <div className="message problem">
      <Icon name="alert" />
      <p>
        <strong>No se guardó {EDIT_NAMES[edit.type]}.</strong> {error.message}{" "}
        {error.code === "stale"
          ? reread
            ? "Ya la ves actualizada, y tu cambio sigue aquí."
            : "No se pudo volver a leer. Tu cambio sigue aquí."
          : error.code === "rejected"
            ? "Corrígelo o descártalo."
            : error.hint}
        {attempt?.error && ` ${attempt.error.message} ${attempt.error.hint ?? ""}`}
      </p>
      {text !== null && (
        <button type="button" className="button" onClick={() => void copyText(text)}>
          {attempt && !attempt.error ? "Copiado" : "Copiar el texto"}
        </button>
      )}
      <button type="button" className="button" onClick={onDiscard}>
        Descartar
      </button>
      {useful && (
        <button type="button" className="button primary" onClick={onRetry}>
          {error.code === "stale" && reread ? "Guardar mi cambio" : "Reintentar"}
        </button>
      )}
    </div>
  );
}
