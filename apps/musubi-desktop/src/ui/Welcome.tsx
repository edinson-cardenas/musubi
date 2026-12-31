import { useState } from "react";
import type { CommandError, RecentProject } from "../generated/types";
import { recentDetail, type RecentOrder, visibleRecents } from "../lib/recents";
import { Logo, Mark } from "./Brand";
import { Icon } from "./Icon";

/** Los siete pasos del trabajo y lo que esta versión hace ya de cada uno. */
const STEPS: { name: string; now: string | null }[] = [
  { name: "Páginas", now: "Se importan desde la consola" },
  { name: "Globos", now: "Se detectan desde la consola y se corrigen aquí" },
  { name: "Guion", now: "Escribes aquí el texto original" },
  { name: "Limpieza", now: null },
  { name: "Traducción", now: null },
  { name: "Rotulación", now: null },
  { name: "Revisión", now: null },
];

const ORDERS: { order: RecentOrder; label: string }[] = [
  { order: "recent", label: "Recientes" },
  { order: "name", label: "A-Z" },
];

/** El Inicio: lo que se ve sin un proyecto abierto. */
export function Welcome({
  version,
  recents,
  opening,
  error,
  onOpen,
  onForget,
}: {
  /** `null` hasta que se lee. */
  version: string | null;
  recents: RecentProject[] | null;
  opening: boolean;
  error: CommandError | null;
  /** Sin `recent`, pregunta cuál. */
  onOpen: (recent?: number) => void;
  onForget: (recent: number) => void;
}) {
  const [search, setSearch] = useState("");
  const [order, setOrder] = useState<RecentOrder>("recent");
  const shown = visibleRecents(recents ?? [], search, order);
  const openLabel = opening ? "Abriendo…" : "Abrir un proyecto";
  return (
    <div className="welcome">
      <aside className="projects" aria-label="Proyectos">
        <p className="brand">
          <Mark />
          Musubi
          {version && (
            <span className="version" title={`Versión ${version}, en desarrollo`}>
              {version} pre-alfa
            </span>
          )}
        </p>
        <button type="button" className="button" disabled={opening} onClick={() => onOpen()}>
          <Icon name="folder" />
          {openLabel}
        </button>
        <div className="search">
          <Icon name="search" />
          <input
            type="text"
            aria-label="Buscar proyecto"
            placeholder="Buscar proyecto"
            spellCheck={false}
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
        </div>
        <div className="heading">
          <h2>Proyectos</h2>
          <div className="segmented" role="group" aria-label="Orden">
            {ORDERS.map(({ order: value, label }) => (
              <button
                key={value}
                type="button"
                aria-pressed={order === value}
                onClick={() => setOrder(value)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
        {shown.length > 0 ? (
          <ol className="recents">
            {shown.map((recent) => (
              <li key={recent.id}>
                <button
                  type="button"
                  className="open"
                  disabled={opening}
                  onClick={() => onOpen(recent.id)}
                >
                  <span className="language" aria-hidden="true">
                    {recent.sourceLanguage}
                  </span>
                  <span>
                    <span className="name">{recent.name}</span>
                    <span className="detail">{recentDetail(recent)}</span>
                  </span>
                </button>
                <button
                  type="button"
                  className="tool small"
                  title="Quitar de la lista. No borra el proyecto"
                  aria-label={`Quitar ${recent.name} de la lista`}
                  disabled={opening}
                  onClick={() => onForget(recent.id)}
                >
                  <Icon name="close" />
                </button>
              </li>
            ))}
          </ol>
        ) : (
          recents && (
            <p className="empty">
              {recents.length > 0
                ? "Ningún proyecto coincide con la búsqueda."
                : "Aquí aparecerán los proyectos que abras."}
            </p>
          )
        )}
      </aside>
      <main className="home">
        <section className="banner">
          <Weave />
          <h1>
            <Logo />
          </h1>
          <div className="pitch">
            <p className="lead">Traduce y rotula manga al español sin perder el arte original.</p>
            <button
              type="button"
              className="button primary large"
              disabled={opening}
              onClick={() => onOpen()}
              autoFocus
            >
              <Icon name="folder" />
              {openLabel}
            </button>
          </div>
        </section>
        <div role="alert">
          {error && (
            <p className="problem">
              <Icon name="alert" />
              <span>
                <strong>{error.message}</strong> {error.hint}
              </span>
            </p>
          )}
        </div>
        <section>
          <h2>Qué puedes hacer en esta versión</h2>
          <ol className="steps">
            {STEPS.map(({ name, now }, index) => (
              <li key={name} className={now ? "ready" : "later"}>
                <span className="number" aria-hidden="true">
                  {index + 1}
                </span>
                <strong>{name}</strong>
                <span>{now ?? "Todavía no"}</span>
              </li>
            ))}
          </ol>
        </section>
        <section className="create">
          <h2>Crear un proyecto</h2>
          <p>
            Por ahora se crea desde la consola, con el programa musubi, que se compila aparte. Las
            páginas del capítulo pueden estar en una carpeta de imágenes o en un PDF:
          </p>
          <code>
            musubi run --project cap01.musubi --input <var>páginas</var> --lang ja --target es-419
          </code>
          <p>Después abre aquí la carpeta que termina en .musubi.</p>
        </section>
      </main>
    </div>
  );
}

/** Anillos enlazados, como el nudo del logo. */
function Weave() {
  return (
    <svg className="weave" aria-hidden="true">
      <defs>
        <pattern id="weave" width="34" height="34" patternUnits="userSpaceOnUse">
          <g fill="none" stroke="currentColor" strokeWidth="5">
            {[-17, 17, 51].flatMap((cx) =>
              [-17, 17, 51].map((cy) => <circle key={`${cx},${cy}`} cx={cx} cy={cy} r="24" />),
            )}
          </g>
        </pattern>
      </defs>
      <rect width="100%" height="100%" fill="url(#weave)" />
    </svg>
  );
}
