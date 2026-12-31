import { useState } from "react";
import type { CommandError, PageView } from "../generated/types";
import type { Viewport } from "../lib/viewport";
import { Icon } from "./Icon";

/** Aumento a partir del cual interesa ver los píxeles. */
const PIXELS = 3;

/**
 * Imagen original de la página. Al cambiar de página se desmonta, así que
 * solo hay una descodificada, además de la que se reduzca para su miniatura.
 * La reduce el navegador, que conserva mejor las tramas que un lienzo.
 */
export function PageImage({
  page,
  view,
  ratio,
  explain,
}: {
  page: PageView;
  view: Viewport;
  ratio: number;
  /** Motivo por el que Rust no da la imagen. `null` si la da. */
  explain: () => Promise<CommandError | null>;
}) {
  const [state, setState] = useState<"loading" | "ready" | "failed">("loading");
  const [attempt, setAttempt] = useState(0);
  const [reason, setReason] = useState<CommandError | null>(null);
  const fail = () =>
    void explain().then((error) => {
      setReason(error);
      setState("failed");
    });
  return (
    <>
      <div
        className={`sheet ${state}`}
        style={{
          transform: `translate(${view.x}px, ${view.y}px)`,
          width: page.width * view.scale,
          height: page.height * view.scale,
        }}
      />
      {state !== "failed" && (
        <img
          key={attempt}
          className={state}
          src={page.image}
          alt=""
          draggable={false}
          decoding="async"
          width={page.width}
          height={page.height}
          style={{
            transform: `translate(${view.x}px, ${view.y}px) scale(${view.scale})`,
            imageRendering: view.scale * ratio >= PIXELS ? "pixelated" : "auto",
          }}
          onLoad={() => setState("ready")}
          onError={fail}
        />
      )}
      {state === "loading" && (
        <p className="floating" role="status">
          Cargando la imagen…
        </p>
      )}
      {state === "failed" && (
        <div className="floating problem" role="alert" onPointerDown={(e) => e.stopPropagation()}>
          <Icon name="alert" />
          <span>
            <strong>{reason?.message ?? "La imagen de la página está dañada."}</strong>{" "}
            {reason ? reason.hint : "Recupera una copia de la carpeta del proyecto."}
          </span>
          <button
            type="button"
            className="button"
            onClick={() => {
              setAttempt(attempt + 1);
              setState("loading");
            }}
          >
            Reintentar
          </button>
        </div>
      )}
    </>
  );
}
