import type { ContourDraft } from "../lib/contour";
import type { Tool } from "../lib/shortcuts";
import { Icon } from "./Icon";

interface HintInput {
  tool: Tool;
  draft: ContourDraft | null;
  /** Número de la región seleccionada. */
  region: number | null;
  /** La región seleccionada ya tiene contorno. */
  outlined: boolean;
  /** Hay una región o una viñeta seleccionada. */
  item: boolean;
  /** Hay un vértice elegido. */
  vertex: boolean;
}

/** Qué se puede hacer ahora con la herramienta elegida. */
function hint({ tool, draft, region, outlined, item, vertex }: HintInput): string {
  if (draft) {
    return draft.points.length < 3
      ? "Pulsa para añadir puntos · Retroceso quita el último · Esc descarta"
      : "Pulsa en el primer punto o Intro para cerrar · Retroceso quita el último · Esc descarta";
  }
  switch (tool) {
    case "pan":
      return "Arrastra para desplazar la página";
    case "region":
      return "Arrastra para marcar una región";
    case "panel":
      return "Arrastra para marcar una viñeta";
    case "contour":
      return region !== null && !outlined
        ? `Pulsa punto a punto para dar contorno a la región ${region} · Esc para crear otra`
        : "Pulsa punto a punto alrededor del texto para crear una región";
    case "select":
      if (vertex) return "Supr quita este punto";
      if (outlined) return "Arrastra un punto para moverlo o el centro de un lado para añadir otro";
      if (region !== null) return "Intro para escribir su texto · 1 a 6 cambian el tipo · Supr la quita";
      return item ? "Supr la quita" : "Pulsa una región o una viñeta para editarla";
  }
}

export function StatusBar({
  number,
  total,
  hasPrevious,
  hasNext,
  zoom,
  fitted,
  texts,
  bare,
  onStep,
  onZoom,
  onPanels,
  ...input
}: HintInput & {
  number: number | null;
  total: number;
  hasPrevious: boolean;
  hasNext: boolean;
  zoom: number | null;
  fitted: boolean;
  /** Textos de la página que hay que escribir. */
  texts: { total: number; missing: number } | null;
  /** Los paneles están ocultos. */
  bare: boolean;
  onStep: (step: 1 | -1) => void;
  onZoom: (to: "fit" | "actual" | "in" | "out") => void;
  onPanels: () => void;
}) {
  const disabled = zoom === null;
  return (
    <footer className="statusbar">
      <div className="stepper">
        <button
          type="button"
          className="tool small"
          title="Página anterior (RePág)"
          aria-label="Página anterior"
          disabled={!hasPrevious}
          onClick={() => onStep(-1)}
        >
          <Icon name="previous" />
        </button>
        <output>{number === null ? "–" : `${number} de ${total}`}</output>
        <button
          type="button"
          className="tool small"
          title="Página siguiente (AvPág)"
          aria-label="Página siguiente"
          disabled={!hasNext}
          onClick={() => onStep(1)}
        >
          <Icon name="next" />
        </button>
      </div>
      <span className="divider" />
      <div className="stepper">
        <button
          type="button"
          className="tool small"
          title="Alejar (Ctrl+−)"
          aria-label="Alejar"
          disabled={disabled}
          onClick={() => onZoom("out")}
        >
          <Icon name="minus" />
        </button>
        <button
          type="button"
          className="level"
          title="Tamaño real (Ctrl+1)"
          aria-label={`Zoom ${percent(zoom)}. Ver al tamaño real`}
          disabled={disabled}
          onClick={() => onZoom("actual")}
        >
          {percent(zoom)}
        </button>
        <button
          type="button"
          className="tool small"
          title="Acercar (Ctrl++)"
          aria-label="Acercar"
          disabled={disabled}
          onClick={() => onZoom("in")}
        >
          <Icon name="plus" />
        </button>
        <button
          type="button"
          className="tool small"
          title="Ver la página entera (Ctrl+0)"
          aria-label="Ver la página entera"
          aria-pressed={fitted}
          disabled={disabled}
          onClick={() => onZoom("fit")}
        >
          <Icon name="fit" />
        </button>
        <button
          type="button"
          className="tool small"
          title={`${bare ? "Mostrar" : "Ocultar"} los paneles (F)`}
          aria-label="Ocultar los paneles"
          aria-keyshortcuts="F"
          aria-pressed={bare}
          onClick={onPanels}
        >
          <Icon name="sides" />
        </button>
      </div>
      <p className="hint">{number !== null && hint(input)}</p>
      {texts !== null && texts.total > 0 && (
        <div className="texts">
          <span>
            {texts.missing === 0
              ? "Textos completos"
              : `${texts.missing === 1 ? "Falta" : "Faltan"} ${texts.missing} de ${texts.total} ${texts.total === 1 ? "texto" : "textos"}`}
          </span>
          <progress
            aria-label="Textos escritos en esta página"
            max={texts.total}
            value={texts.total - texts.missing}
          />
        </div>
      )}
    </footer>
  );
}

const percent = (zoom: number | null): string =>
  zoom === null ? "–" : `${Math.round(zoom * 100)} %`;
