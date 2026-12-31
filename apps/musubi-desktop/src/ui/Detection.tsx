import type { CommandError, PageItem } from "../generated/types";
import type { Detected, DetectorState } from "../lib/detector";
import type { InstallerState } from "../lib/installer";
import { pageRanges } from "../lib/notices";
import { Icon } from "./Icon";
import { plural, summary } from "./PageList";

const sum = (pages: readonly PageItem[], key: "regions" | "panels" | "conflicts"): number =>
  pages.reduce((total, page) => total + page[key], 0);

/**
 * Parece que falta detectar: hay páginas sin nada marcado o, como cuando faltan
 * los modelos, ningún texto en todo el capítulo.
 */
export const isUndetected = (pages: readonly PageItem[]): boolean =>
  sum(pages, "regions") === 0 ||
  pages.some(({ regions, panels }) => regions === 0 && panels === 0);

/** Detecta los globos de todo el capítulo y cuenta cómo fue. */
export function Detection({
  pages,
  detector: { busy, error, outcome },
  installer,
  onDetect,
  onInstall,
}: {
  pages: readonly PageItem[];
  detector: Pick<DetectorState, "busy" | "error" | "outcome">;
  installer: Pick<InstallerState, "busy" | "error" | "outcome" | "models">;
  onDetect: () => void;
  onInstall: () => void;
}) {
  // Un capítulo no se procesa hasta tener todas sus páginas (§6.3).
  if (pages.length === 0 || pages.some((page) => page.unavailable !== null)) return null;
  const undecided = pages.filter(({ conflicts }) => conflicts > 0);
  const problems = [error, installer.error, ...(outcome?.problems ?? [])].filter(
    (problem) => problem !== null,
  );
  const absent = (installer.models?.missing.length ?? 0) > 0;
  // Un modelo dañado solo se nota al usarlo.
  const installable = absent || problems.some(({ code }) => code === "install");
  const working = busy || installer.busy;
  return (
    <section className="detection">
      <h2>Globos y viñetas</h2>
      <div role="status">
        {outcome && <Result outcome={outcome} pages={pages} />}
        {installer.outcome === "installed" && (
          <p>Los modelos están instalados. Ya puedes detectar los globos.</p>
        )}
        {installer.outcome === "cancelled" && (
          <p>Se canceló la instalación. Lo que se descargó entero se conserva.</p>
        )}
        {absent && problems.length === 0 && installer.outcome === null && (
          <Problem
            problem={{
              message: "Faltan los modelos.",
              hint: "Sin ellos no se encuentran los globos ni se leen los textos.",
            }}
          />
        )}
        {undecided.length > 0 && (
          <Problem
            problem={{
              message: `${pageRanges(undecided.map(({ number }) => number))}: hay ${plural(sum(undecided, "conflicts"), "cosa", "cosas")} por decidir.`,
              hint: "El detector no coincide con lo que marcaste. Elige en Globos.",
            }}
          />
        )}
        {problems.map((problem) => (
          <Problem key={problem.message} problem={problem} />
        ))}
      </div>
      {installable && (
        <button type="button" className="button primary" disabled={working} onClick={onInstall}>
          Instalar los modelos
        </button>
      )}
      <button
        type="button"
        className={isUndetected(pages) && !installable ? "button primary" : "button"}
        disabled={working}
        onClick={onDetect}
      >
        Detectar globos
      </button>
      <p>
        Busca los globos, los textos y las viñetas de todo el capítulo, propone su orden y lee los
        textos. Lo que marques o corrijas a mano se conserva. Lo que borres no vuelve al detectar
        otra vez.
      </p>
    </section>
  );
}

function Result({ outcome, pages }: { outcome: Detected; pages: readonly PageItem[] }) {
  const { cancelled, changed, failed, tooLarge, problems } = outcome;
  const found = { regions: sum(pages, "regions"), panels: sum(pages, "panels") };
  const clean = failed.length === 0 && tooLarge.length === 0 && problems.length === 0;
  const many = tooLarge.length > 1;
  return (
    <>
      {cancelled ? (
        <p>Se canceló. Lo que dio tiempo a hacer está guardado: vuelve a detectar para seguir.</p>
      ) : changed && found.regions + found.panels > 0 ? (
        <p>El capítulo tiene ahora {summary(found)}. Revísalo en Globos.</p>
      ) : (
        clean && (
          <p>
            {changed
              ? "No se encontró ningún texto ni viñeta. Puedes marcarlos en Globos."
              : "No quedaba nada por detectar."}
          </p>
        )
      )}
      {failed.length > 0 && (
        <Problem
          problem={{
            message: `${pageRanges(failed)}: algo falló.`,
            hint: "Vuelve a detectar para intentarlo otra vez. Lo demás está guardado.",
          }}
        />
      )}
      {tooLarge.length > 0 && (
        <Problem
          problem={{
            message: `${pageRanges(tooLarge)}: demasiado ${many ? "grandes" : "grande"} para detectar.`,
            hint: `${many ? "Márcalas" : "Márcala"} a mano en Globos.`,
          }}
        />
      )}
    </>
  );
}

function Problem({ problem: { message, hint } }: { problem: Pick<CommandError, "message" | "hint"> }) {
  return (
    <p className="problem">
      <Icon name="alert" />
      <span>
        <strong>{message}</strong> {hint}
      </span>
    </p>
  );
}
