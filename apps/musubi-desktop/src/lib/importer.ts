// Crear un proyecto con una carpeta de imágenes y completar otro al que le
// faltan páginas. Rust elige y guarda las carpetas: aquí solo llegan nombres.

import type {
  CommandError,
  CreateRequest,
  DraftView,
  ImportStep,
  ImportView,
} from "../generated/types";
import { type Backend, type Session, toCommandError } from "./session";

/** Lo que hay que contar de la última importación. */
export type Outcome = Omit<ImportView, "project">;

export interface ImporterState {
  /** Proyecto nuevo que se está preparando. */
  draft: DraftView | null;
  /** Por qué no se pudo elegir una carpeta, crear el proyecto o completarlo. */
  error: CommandError | null;
  /** Hay un selector de carpetas abierto o una importación en curso. */
  busy: boolean;
  /** Por dónde va la importación. */
  progress: Progress | null;
  outcome: Outcome | null;
}

export interface Progress extends ImportStep {
  cancelling: boolean;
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
  "choosePages" | "chooseDestination" | "createProject" | "completeImport" | "cancelImport"
>;

export class Importer {
  readonly #backend: ImportBackend;
  readonly #session: Pick<Session, "adopt" | "update">;
  readonly #listeners = new Set<() => void>();
  #state = IDLE;
  /** Se ha pedido parar, quizá antes de empezar a importar. */
  #cancelled = false;
  #running: Promise<void> = Promise.resolve();

  constructor(backend: ImportBackend, session: Pick<Session, "adopt" | "update">) {
    this.#backend = backend;
    this.#session = session;
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  readonly snapshot = (): ImporterState => this.#state;

  /** Pregunta por las imágenes, también para cambiar las que ya se eligieron. */
  choosePages(): Promise<void> {
    return this.#run(() => this.#choose(() => this.#backend.choosePages()));
  }

  chooseDestination(): Promise<void> {
    return this.#run(() => this.#choose(() => this.#backend.chooseDestination()));
  }

  create(request: CreateRequest): Promise<void> {
    return this.#run(async () => {
      this.#set({ progress: { settled: 0, total: 0, cancelling: false } });
      const created = await this.#backend.createProject(request);
      // Si se canceló antes de crear nada, sigue abierto el formulario.
      if (!created) return;
      const { project, ...outcome } = created;
      await this.#session.adopt(project);
      this.#set({ draft: null, outcome });
    });
  }

  complete(): Promise<void> {
    return this.#run(async () => {
      const completed = await this.#backend.completeImport();
      if (!completed) return;
      const { project, ...outcome } = completed;
      await this.#session.update(project);
      this.#set({ outcome });
    });
  }

  /** Rust guardó otra página, o ya sabe qué carpeta usar. */
  readonly step = (step: ImportStep): void => {
    if (!this.#state.busy) return;
    this.#set({ progress: { ...step, cancelling: this.#cancelled } });
    // El primer aviso pudo llegar a Rust antes de que empezara.
    if (this.#cancelled) this.#stop();
  };

  /** Pide parar la importación. Lo que ya se guardó se conserva. */
  cancel(): void {
    const { busy, progress } = this.#state;
    if (!busy || this.#cancelled) return;
    this.#cancelled = true;
    // Con el selector abierto aún no hay nada que parar.
    if (!progress) return;
    this.#set({ progress: { ...progress, cancelling: true } });
    this.#stop();
  }

  /** Cancela y espera a que termine lo que esté en marcha. */
  finish(): Promise<void> {
    this.cancel();
    return this.#running;
  }

  #stop(): void {
    // Si no llega, la importación termina por su cuenta.
    void this.#backend.cancelImport().catch(() => {});
  }

  /** Renuncia al proyecto que se preparaba o al resultado de la importación. */
  dismiss(): void {
    if (!this.#state.busy) this.#set(IDLE);
  }

  async #choose(ask: () => Promise<DraftView | null>): Promise<void> {
    const draft = await ask();
    if (draft) this.#set({ draft });
  }

  /** Una cosa cada vez. */
  async #run(work: () => Promise<void>): Promise<void> {
    if (this.#state.busy) return;
    this.#cancelled = false;
    this.#set({ busy: true, error: null });
    this.#running = this.#settle(work);
    await this.#running;
  }

  async #settle(work: () => Promise<void>): Promise<void> {
    try {
      await work();
    } catch (cause) {
      const error = toCommandError(cause);
      // El proyecto ya existe: con el formulario no se puede hacer nada más.
      this.#set(error.code === "unopened" ? { error, draft: null } : { error });
    } finally {
      this.#set({ busy: false, progress: null });
    }
  }

  #set(change: Partial<ImporterState>): void {
    this.#state = { ...this.#state, ...change };
    for (const listener of this.#listeners) listener();
  }
}
