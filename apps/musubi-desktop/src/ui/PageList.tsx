import { useEffect, useRef, useState } from "react";
import type { PageItem } from "../generated/types";
import { Thumbnails } from "../lib/thumbnails";
import { Icon } from "./Icon";

export const plural = (count: number, one: string, many: string): string =>
  `${count} ${count === 1 ? one : many}`;

function summary(page: PageItem): string {
  const parts = [
    page.regions > 0 && plural(page.regions, "región", "regiones"),
    page.panels > 0 && plural(page.panels, "viñeta", "viñetas"),
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(" y ") : "sin marcar";
}

/** Lo mismo, en lo que cabe bajo la miniatura. */
function state({ regions, panels }: PageItem): string {
  if (regions > 0) return plural(regions, "región", "regiones");
  return panels > 0 ? plural(panels, "viñeta", "viñetas") : "sin marcar";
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
  const [thumbnails] = useState(() => new Thumbnails());
  const note = missingNote(pages);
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
                title={`Página ${page.number}, ${summary(page)}`}
                aria-label={`Página ${page.number}, ${summary(page)}`}
                aria-current={page.id === current ? "page" : undefined}
                aria-busy={page.id === loading}
                onClick={() => onShow(page.id)}
              >
                {page.image && (
                  <Thumbnail
                    image={page.image}
                    thumbnails={thumbnails}
                    current={page.id === current}
                  />
                )}
                <span className="caption">
                  <span className="number">{page.number}</span>
                  <span className="state">{state(page)}</span>
                </span>
              </button>
            )}
          </li>
        ))}
      </ol>
      {note && <p className="note">{note}</p>}
    </nav>
  );
}

/** Miniatura que se pide cuando va a verse. Hasta entonces, un hueco. */
function Thumbnail({
  image,
  thumbnails,
  current,
}: {
  image: string;
  thumbnails: Thumbnails;
  /** Al abrir la página se reintenta, si había fallado. */
  current: boolean;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const element = canvas.current;
    if (!element || element.classList.contains("ready")) return;
    let leave = () => {};
    const observer = new IntersectionObserver(
      (entries) => {
        leave();
        if (!entries.at(-1)?.isIntersecting) return;
        leave = thumbnails.request(image, (thumbnail) => {
          observer.disconnect();
          element.width = thumbnail.width;
          element.height = thumbnail.height;
          element.getContext("2d")?.drawImage(thumbnail, 0, 0);
          element.classList.add("ready");
        });
      },
      { root: element.closest("ol"), rootMargin: "240px 0px" },
    );
    observer.observe(element);
    return () => {
      observer.disconnect();
      leave();
    };
  }, [image, thumbnails, current]);
  return <canvas ref={canvas} className="thumbnail" width={104} height={148} />;
}
