import { useEffect, useRef, useState } from "react";
import type { PageItem } from "../generated/types";
import { shrink, Thumbnails } from "../lib/thumbnails";
import { Icon } from "./Icon";
import { Thumbnail } from "./Thumbnail";

/** El doble de lo que se ve. */
const LIMIT = { width: 208, height: 440 };

export const plural = (count: number, one: string, many: string): string =>
  `${count} ${count === 1 ? one : many}`;

export function summary(page: Pick<PageItem, "regions" | "panels">): string {
  const parts = [
    page.regions > 0 && plural(page.regions, "región", "regiones"),
    page.panels > 0 && plural(page.panels, "viñeta", "viñetas"),
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(" y ") : "sin marcar";
}

/** Lo mismo, en lo que cabe bajo la miniatura. */
export function state({ regions, panels, conflicts }: PageItem): string {
  if (conflicts > 0) return `${conflicts} por decidir`;
  if (regions > 0) return plural(regions, "región", "regiones");
  return panels > 0 ? plural(panels, "viñeta", "viñetas") : "sin marcar";
}

/** Lo mismo, con lo que hay por decidir y lo que cambió al importarla. */
export const describe = (page: PageItem): string =>
  [
    `Página ${page.number}, ${page.unavailable?.reason ?? summary(page)}`,
    page.conflicts > 0 && `${page.conflicts} por decidir`,
    page.notice,
  ]
    .filter(Boolean)
    .join(". ");

export const State = ({ page }: { page: PageItem }) => (
  <span className={page.conflicts > 0 ? "state undecided" : "state"}>{state(page)}</span>
);

/** Cómo completar la importación, según por qué faltan páginas. */
export function missingNote(pages: readonly PageItem[]): string | null {
  const missing = pages.flatMap((page) => (page.unavailable ? [page.unavailable.recovery] : []));
  if (missing.length === 0) return null;
  const damaged = missing.filter((recovery) => recovery === "replace").length;
  const count = missing.length === 1 ? "Falta una página." : `Faltan ${missing.length} páginas.`;
  const replace =
    damaged === 1 ? "Sustituye el archivo que no sirve" : "Sustituye los archivos que no sirven";
  return damaged > 0
    ? `${count} ${replace}, sin cambiar los demás, y completa la importación.`
    : `${count} La importación no terminó: complétala con la misma carpeta.`;
}

export function PageList({
  pages,
  current,
  loading,
  hidden,
  onShow,
}: {
  pages: PageItem[];
  current: string | null;
  loading: string | null;
  /** Los paneles están ocultos. */
  hidden: boolean;
  onShow: (page: string) => void;
}) {
  const list = useRef<HTMLOListElement>(null);
  const [thumbnails] = useState(() => new Thumbnails((image) => shrink(image, LIMIT)));
  const note = missingNote(pages);
  const noticed = pages.filter((page) => page.notice !== null).length;
  useEffect(() => {
    list.current?.querySelector("[aria-current]")?.scrollIntoView({ block: "nearest" });
  }, [current, hidden]);
  return (
    <nav className="pages" aria-label="Páginas">
      <h2>
        Páginas <span className="count">{pages.length}</span>
      </h2>
      <ol ref={list}>
        {pages.map((page) => (
          <li key={page.id} className={page.unavailable ? "missing" : undefined}>
            {page.unavailable ? (
              <p>
                <span className="number">
                  <Icon name="alert" />
                  {page.number}
                </span>{" "}
                {page.unavailable.reason}
              </p>
            ) : (
              <button
                type="button"
                title={describe(page)}
                aria-label={describe(page)}
                aria-current={page.id === current ? "page" : undefined}
                aria-busy={page.id === loading}
                onClick={() => onShow(page.id)}
              >
                {page.image && page.size && (
                  <Thumbnail
                    image={page.image}
                    size={page.size}
                    thumbnails={thumbnails}
                    current={page.id === current}
                  />
                )}
                <span className="caption">
                  <span className="number">{page.number}</span>
                  {page.notice && <Icon name="alert" />}
                  <State page={page} />
                </span>
              </button>
            )}
          </li>
        ))}
      </ol>
      {note && <p className="note">{note} Se hace en Páginas.</p>}
      {noticed > 0 && (
        <p className="note">
          {noticed === 1 ? "Una página cambió" : `${noticed} páginas cambiaron`} al importarse. Se
          explica en Páginas.
        </p>
      )}
    </nav>
  );
}
