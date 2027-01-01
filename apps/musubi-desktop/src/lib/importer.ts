// Crear un proyecto con una carpeta de imágenes y completar otro al que le
// faltan páginas. Rust elige y guarda las carpetas: aquí solo llegan nombres.

import type {
  CommandError,
  CreateRequest,
  DraftView,
  ImportStep,
  ImportView,
} from "../generated/types";
import type { Backend, Session } from "./session";
import { Work, type WorkState } from "./work";

/** Lo que hay que contar de la última importación. */
export type Outcome = Omit<ImportView, "project">;

/** `busy` también con un selector de carpetas abierto. */
export interface ImporterState extends WorkState<ImportStep, Outcome> {
  /** Proyecto nuevo que se está preparando. */
  draft: DraftView | null;
}

const IDLE: ImporterState = {
  draft: null,
  error: null,
  busy: false,
  progress: null,
  outcome: null,
};

type ImportBackend = Pick<
  Backend,
  "choosePages" | "chooseDestination" | "createProject" | "completeImport" | "cancelWork"
>;

export class Importer extends Work<ImportStep, Outcome, ImporterState> {
  readonly #backend: ImportBackend;
  readonly #session: Pick<Session, "adopt" | "update">;

  constructor(backend: ImportBackend, session: Pick<Session, "adopt" | "update">) {
    super(IDLE, () => backend.cancelWork());
    this.#backend = backend;
    this.#session = session;
  }

  /** Pregunta por las imágenes, también para cambiar las que ya se eligieron. */
  choosePages(): Promise<void> {
    return this.run(() => this.#choose(() => this.#backend.choosePages()));
  }

  chooseDestination(): Promise<void> {
    return this.run(() => this.#choose(() => this.#backend.chooseDestination()));
  }

  create(request: CreateRequest): Promise<void> {
    return this.run(async () => {
      this.set({ progress: { settled: 0, total: 0, cancelling: false } });
      const created = await this.#backend.createProject(request);
      // Si se canceló antes de crear nada, sigue abierto el formulario.
      if (!created) return;
      const { project, ...outcome } = created;
      await this.#session.adopt(project);
      this.conclude({ draft: null, outcome });
    });
  }

  complete(): Promise<void> {
    return this.run(async () => {
      const completed = await this.#backend.completeImport();
      if (!completed) return;
      const { project, ...outcome } = completed;
      await this.#session.update(project);
      this.conclude({ outcome });
    });
  }

  protected override fail(error: CommandError): void {
    // El proyecto ya existe: con el formulario no se puede hacer nada más.
    this.set(error.code === "unopened" ? { error, draft: null } : { error });
  }

  async #choose(ask: () => Promise<DraftView | null>): Promise<void> {
    const draft = await ask();
    if (draft) this.set({ draft });
  }
}
