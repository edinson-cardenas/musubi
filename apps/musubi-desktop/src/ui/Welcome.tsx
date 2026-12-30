import type { CommandError } from "../generated/types";
import { Logo } from "./Brand";
import { Icon } from "./Icon";

export function Welcome({
  opening,
  error,
  onOpen,
}: {
  opening: boolean;
  error: CommandError | null;
  onOpen: () => void;
}) {
  return (
    <main className="welcome">
      <h1>
        <Logo />
      </h1>
      <p className="lead">Marca los textos y las viñetas de un capítulo.</p>
      <button type="button" className="button primary large" disabled={opening} onClick={onOpen} autoFocus>
        <Icon name="folder" />
        {opening ? "Abriendo…" : "Abrir un proyecto"}
      </button>
      <div className="outcome" role="alert">
        {error && (
          <p className="problem">
            <Icon name="alert" />
            <span>
              <strong>{error.message}</strong> {error.hint}
            </span>
          </p>
        )}
      </div>
      <section className="create">
        <h2>¿Todavía no tienes un proyecto?</h2>
        <p>
          Créalo en una consola con las páginas de un capítulo, en una carpeta de imágenes o en un
          PDF:
        </p>
        <code>
          musubi run --project cap01.musubi --input <var>páginas</var> --lang ja --target es-419
        </code>
        <p>Después abre aquí la carpeta que termina en .musubi.</p>
      </section>
    </main>
  );
}
