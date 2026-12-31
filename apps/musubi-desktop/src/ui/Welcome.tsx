import { useEffect, useRef, useState } from "react";
import type { CommandError, RecentProject } from "../generated/types";
import { recentDetail, type RecentOrder, visibleRecents } from "../lib/recents";
import { STEPS } from "../lib/steps";
import { Logo, Mark } from "./Brand";
import { Icon } from "./Icon";

const ORDERS: { order: RecentOrder; label: string }[] = [
  { order: "recent", label: "Recientes" },
  { order: "name", label: "A-Z" },
];

/** El Inicio: lo que se ve sin un proyecto abierto. */
export function Welcome({
  version,
  recents,
  opening,
  locked,
  error,
  onOpen,
  onCreate,
  onForget,
}: {
  /** `null` hasta que se lee. */
  version: string | null;
  recents: RecentProject[] | null;
  opening: boolean;
  /** Se está abriendo o creando un proyecto. */
  locked: boolean;
  error: CommandError | null;
  /** Sin `recent`, pregunta cuál. */
  onOpen: (recent?: number) => void;
  /** Empieza un proyecto nuevo. */
  onCreate: () => void;
  onForget: (recent: number) => void;
}) {
  const [search, setSearch] = useState("");
  const [order, setOrder] = useState<RecentOrder>("recent");
  const shown = visibleRecents(recents ?? [], search, order);
  const create = useRef(onCreate);
  useEffect(() => {
    create.current = onCreate;
  });
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const isNew = event.key.toLowerCase() === "n" && (event.ctrlKey || event.metaKey);
      if (!isNew || event.altKey || event.shiftKey || event.repeat) return;
      event.preventDefault();
      // Con una ventana abierta, el Inicio no responde.
      if (!document.querySelector("dialog[open]")) create.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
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
        <button
          type="button"
          className="button"
          aria-keyshortcuts="Control+N"
          disabled={locked}
          onClick={onCreate}
        >
          <Icon name="plus" />
          Nuevo proyecto
          <kbd>Ctrl N</kbd>
        </button>
        <button type="button" className="button" disabled={locked} onClick={() => onOpen()}>
          <Icon name="folder" />
          {opening ? "Abriendo…" : "Abrir un proyecto"}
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
                  disabled={locked}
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
                  disabled={locked}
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
                : "Aquí aparecerán los proyectos que crees o abras."}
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
              disabled={locked}
              onClick={onCreate}
              autoFocus
            >
              <Icon name="plus" />
              Nuevo proyecto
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
          <h2>Si tu capítulo está en un PDF</h2>
          <p>
            Por ahora se importa desde la consola, con el programa musubi, que se compila aparte.
            Después abre aquí la carpeta que termina en .musubi.
          </p>
          <code>
            musubi run --project cap01.musubi --input <var>capítulo.pdf</var> --lang ja --target
            es-419
          </code>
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
