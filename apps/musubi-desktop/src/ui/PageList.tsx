import { useEffect, useRef } from "react";
import type { PageItem } from "../generated/types";

export const plural = (count: number, one: string, many: string): string =>
  `${count} ${count === 1 ? one : many}`;

function summary(page: PageItem): string {
  if (page.unavailable !== null) return page.unavailable.reason;
  const parts = [
    page.regions > 0 && plural(page.regions, "región", "regiones"),
    page.panels > 0 && plural(page.panels, "viñeta", "viñetas"),
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(" · ") : "Sin anotar";
}

/** Cómo conseguir las páginas que faltan, según por qué faltan. */
export function missingNote(pages: readonly PageItem[]): string | null {
  const missing = pages.flatMap((page) => (page.unavailable ? [page.unavailable.recovery] : []));
  if (missing.length === 0) return null;
  const damaged = missing.filter((recovery) => recovery === "replace").length;
  const count = missing.length === 1 ? "Falta una página." : `Faltan ${missing.length} páginas.`;
  const replace =
    damaged === 1 ? "Sustituye el archivo que no sirve" : "Sustituye los archivos que no sirven";
  return damaged > 0
    ? `${count} ${replace}, sin cambiar los demás, y repite la orden «musubi run» con la que creaste el proyecto.`
    : `${count} La importación no terminó: repite la orden «musubi run» con la que creaste el proyecto.`;
}

export function PageList({
  pages,
  current,
  loading,
  onShow,
}: {
  pages: PageItem[];
  current: string | null;
  loading: string | null;
  onShow: (page: string) => void;
}) {
  const list = useRef<HTMLOListElement>(null);
  const note = missingNote(pages);
  useEffect(() => {
    list.current?.querySelector("[aria-current]")?.scrollIntoView({ block: "nearest" });
  }, [current]);
  return (
    <nav className="pages" aria-label="Páginas">
      <h2>
        Páginas <span className="count">{pages.length}</span>
      </h2>
      <ol ref={list}>
        {pages.map((page) => (
          <li key={page.id}>
            <button
              type="button"
              disabled={page.unavailable !== null}
              aria-current={page.id === current ? "page" : undefined}
              aria-busy={page.id === loading}
              onClick={() => onShow(page.id)}
            >
              <span className="number">{page.number}</span>
              <span className={page.regions + page.panels > 0 ? "state done" : "state"}>
                {summary(page)}
              </span>
            </button>
          </li>
        ))}
      </ol>
      {note && <p className="note">{note}</p>}
    </nav>
  );
}
