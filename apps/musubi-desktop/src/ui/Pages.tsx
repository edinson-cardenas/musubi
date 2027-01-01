import {
  type CSSProperties,
  type KeyboardEvent,
  type ReactNode,
  useEffect,
  useRef,
  useState,
} from "react";
import type { PageItem } from "../generated/types";
import { moveInGrid } from "../lib/grid";
import type { ImporterState, Outcome } from "../lib/importer";
import type { DetectorState } from "../lib/detector";
import type { InstallerState } from "../lib/installer";
import { groupNotices, pageRanges } from "../lib/notices";
import { shrink, Thumbnails } from "../lib/thumbnails";
import { Detection, isUndetected } from "./Detection";
import { Icon } from "./Icon";
import { describe, missingNote, plural, State, summary } from "./PageList";
import { Thumbnail } from "./Thumbnail";

const LIMIT = { width: 256, height: 560 };
/** Ancho de una miniatura en la cuadrícula. */
const TILE = { min: 100, max: 220, step: 20, initial: 140 };

/** «2150 × 3035 píxeles», si todas miden lo mismo. */
export function sizeNote(pages: readonly PageItem[]): string | null {
  const sizes = pages.flatMap(({ size }) => (size ? [`${size.width} × ${size.height}`] : []));
  if (sizes.length === 0) return null;
  return new Set(sizes).size === 1 ? `${sizes[0]} píxeles` : "De varios tamaños";
}

/** Todas las páginas del capítulo, para revisarlas y elegir por dónde seguir. */
export function Pages({
  pages,
  current,
  importer,
  detector,
  installer,
  children,
  onOpen,
  onDetect,
  onInstall,
  onComplete,
  onDismiss,
}: {
  pages: readonly PageItem[];
  /** La que se ve en Globos. */
  current: string | null;
  importer: Pick<ImporterState, "busy" | "error" | "outcome">;
  detector: Pick<DetectorState, "busy" | "error" | "outcome">;
  installer: Pick<InstallerState, "busy" | "error" | "outcome" | "missing">;
  /** Avisos sobre el proyecto. */
  children: ReactNode;
  onOpen: (page: string) => void;
  onDetect: () => void;
  onInstall: () => void;
  onComplete: () => void;
  onDismiss: () => void;
}) {
  const [chosen, setChosen] = useState(current);
  const [tile, setTile] = useState(TILE.initial);
  const [thumbnails] = useState(() => new Thumbnails((image) => shrink(image, LIMIT)));
  const list = useRef<HTMLOListElement>(null);
  const selected = pages.find(({ id }) => id === chosen) ?? pages[0] ?? null;
  const tiles = () => [...(list.current?.querySelectorAll<HTMLElement>(".tile") ?? [])];

  // Al entrar, el foco está donde se dejó el capítulo.
  useEffect(() => {
    if (document.activeElement === document.body) {
      list.current?.querySelector<HTMLElement>("[aria-pressed=true]")?.focus();
    }
  }, []);

  const move = (event: KeyboardEvent) => {
    const all = tiles();
    const index = all.indexOf(event.target as HTMLElement);
    if (index < 0 || event.ctrlKey || event.altKey || event.metaKey) return;
    const top = all[0]?.offsetTop;
    const columns = all.filter((element) => element.offsetTop === top).length;
    const next = moveInGrid(event.key, index, columns, all.length);
    const page = next === null ? undefined : pages[next];
    if (!page) return;
    event.preventDefault();
    setChosen(page.id);
    all[next!]?.focus();
  };

  return (
    <>
      <main className="overview">
        <header>
          <div>
            <h2>{plural(pages.length, "página", "páginas")}</h2>
            <p>{sizeNote(pages)}</p>
          </div>
          <div className="tile-size">
            <Icon name="minus" />
            <input
              type="range"
              aria-label="Tamaño de las miniaturas"
              min={TILE.min}
              max={TILE.max}
              step={TILE.step}
              value={tile}
              onChange={(event) => setTile(event.target.valueAsNumber)}
            />
            <Icon name="plus" />
          </div>
        </header>
        <ol ref={list} style={{ "--tile": `${tile}px` } as CSSProperties} onKeyDown={move}>
          {pages.map((page) => {
            const isSelected = page.id === selected?.id;
            return (
              <li key={page.id}>
                <button
                  type="button"
                  className={page.unavailable ? "tile missing" : "tile"}
                  title={describe(page)}
                  aria-label={describe(page)}
                  aria-pressed={isSelected}
                  // Con el tabulador se entra en la cuadrícula. Dentro, las flechas.
                  tabIndex={isSelected ? 0 : -1}
                  onClick={({ detail }) => {
                    setChosen(page.id);
                    // Sin puntero, `detail` es 0: Intro, espacio o un lector.
                    if (detail === 0 && !page.unavailable) onOpen(page.id);
                  }}
                  onDoubleClick={() => !page.unavailable && onOpen(page.id)}
                >
                  {page.image && page.size ? (
                    <Thumbnail
                      image={page.image}
                      size={page.size}
                      thumbnails={thumbnails}
                      current={isSelected}
                    />
                  ) : (
                    <span className="gap">
                      <Icon name="alert" />
                      Falta
                    </span>
                  )}
                  <span className="caption">
                    <span className="number">{page.number}</span>
                    {page.notice && <Icon name="alert" />}
                    {!page.unavailable && <State page={page} />}
                  </span>
                </button>
              </li>
            );
          })}
        </ol>
        {children}
      </main>
      <aside className="inspector chapter-panel" aria-label="Capítulo">
        <Pending pages={pages} importer={importer} onComplete={onComplete} onDismiss={onDismiss} />
        <Detection
          pages={pages}
          detector={detector}
          installer={installer}
          onDetect={onDetect}
          onInstall={onInstall}
        />
        <Changed pages={pages} />
        {selected && (
          <section>
            <h2>Página {selected.number}</h2>
            {selected.unavailable ? (
              <p>{selected.unavailable.reason}</p>
            ) : (
              <>
                <p>
                  {selected.size && `${selected.size.width} × ${selected.size.height} píxeles, `}
                  {summary(selected)}.
                </p>
                <button
                  type="button"
                  // Sin nada marcado, lo primero es detectar.
                  className={isUndetected(pages) ? "button" : "button primary"}
                  onClick={() => onOpen(selected.id)}
                >
                  Abrir en Globos
                </button>
                <p>
                  En Globos marcas los textos, las viñetas y su orden, y escribes el texto original.
                </p>
              </>
            )}
          </section>
        )}
      </aside>
    </>
  );
}

/** Lo que queda por hacer de la importación. */
export function Pending({
  pages,
  importer: { busy, error, outcome },
  onComplete,
  onDismiss,
}: {
  pages: readonly PageItem[];
  importer: Pick<ImporterState, "busy" | "error" | "outcome">;
  onComplete: () => void;
  onDismiss: () => void;
}) {
  // Un corte puede dejar el proyecto sin ninguna página apuntada.
  const note = pages.length === 0 ? "La importación no llegó a empezar." : missingNote(pages);
  const problem = error ?? outcome?.problem ?? null;
  const files = outcome?.files ?? [];
  if (!note && !problem && !outcome?.reusedSeries) return null;
  return (
    <section className="pending" role="status">
      {problem && (
        <p>
          <strong>{problem.message}</strong> {problem.hint}
        </p>
      )}
      {note && <p>{note}</p>}
      <Files files={files} />
      {outcome?.reusedSeries && (
        <p>
          El proyecto usa la serie que ya había junto a él con su mismo nombre. Si no es la suya,
          crea otro proyecto con un nombre distinto.
        </p>
      )}
      {note ? (
        <>
          <button type="button" className="button primary" disabled={busy} onClick={onComplete}>
            Completar la importación
          </button>
          <p className="aside">
            Si lo creaste con un PDF, repite la orden «musubi run» en la consola.
          </p>
        </>
      ) : (
        <button type="button" className="button" onClick={onDismiss}>
          Entendido
        </button>
      )}
    </section>
  );
}

/** Páginas que no se guardaron igual que su archivo (§6.3). */
function Changed({ pages }: { pages: readonly PageItem[] }) {
  const groups = groupNotices(pages);
  if (groups.length === 0) return null;
  return (
    <section>
      <h2>Al importar</h2>
      {groups.map(({ notice, pages: numbers }) => (
        <p key={notice} className="problem">
          <Icon name="alert" />
          <span>
            <strong>{pageRanges(numbers)}.</strong> {notice}
          </span>
        </p>
      ))}
    </section>
  );
}

function Files({ files }: { files: Outcome["files"] }) {
  if (files.length === 0) return null;
  return (
    <ul>
      {files.map(({ page, file }) => (
        <li key={page}>
          Página {page}: <strong>{file}</strong>
        </li>
      ))}
    </ul>
  );
}
