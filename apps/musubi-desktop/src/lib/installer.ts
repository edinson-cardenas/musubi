// Instalar los modelos que hacen falta para detectar y leer los textos.

import type { InstallStep, ModelsView } from "../generated/types";
import type { Backend } from "./session";
import { toCommandError } from "./session";
import { Work, type WorkState } from "./work";

export interface InstallerState extends WorkState<InstallStep, "installed" | "cancelled"> {
  /** Falta alguno, a simple vista. */
  missing: boolean;
  /** Lo que se descargará si se acepta. Mientras no sea `null`, se está preguntando. */
  offer: ModelsView | null;
}

const IDLE: InstallerState = {
  error: null,
  busy: false,
  progress: null,
  outcome: null,
  missing: false,
  offer: null,
};
const CHECKING = { settled: 0, total: 0, cancelling: false };

type Api = Pick<Backend, "readModels" | "planModels" | "installModels" | "cancelWork">;

export class Installer extends Work<InstallStep, "installed" | "cancelled", InstallerState> {
  readonly #backend: Api;
  readonly #onInstalled: () => void;

  /** `onInstalled` olvida lo que se contó por faltar los modelos, que ya no vale. */
  constructor(backend: Api, onInstalled: () => void) {
    super(IDLE, () => backend.cancelWork());
    this.#backend = backend;
    this.#onInstalled = onInstalled;
  }

  /** Mira si falta algo. Es rápido y no descarga nada. */
  async check(): Promise<void> {
    if (!this.snapshot().busy) await this.#look();
  }

  /** Comprueba qué hay que descargar y pregunta. */
  prepare(): Promise<void> {
    return this.run(async () => {
      this.set({ outcome: null, progress: CHECKING });
      const offer = await this.#backend.planModels();
      if (offer?.missing.length === 0) {
        // Se arregló por otro lado.
        this.#installed();
      } else {
        this.conclude({ offer });
      }
    });
  }

  /** Contesta a lo que se preguntó. */
  answer(accepted: boolean): Promise<void> {
    if (!this.snapshot().offer) return Promise.resolve();
    this.set({ offer: null });
    if (!accepted) return Promise.resolve();
    return this.run(async () => {
      this.set({ progress: CHECKING });
      let installed = false;
      try {
        installed = await this.#backend.installModels();
      } finally {
        // Aunque falle, puede haberse instalado una parte.
        await this.#look();
      }
      const { missing, error } = this.snapshot();
      // Se anuncia al terminar de comprobar, y solo si no queda nada pendiente.
      if (!installed) this.conclude({ outcome: "cancelled" });
      else if (!missing && error === null) this.#installed();
    });
  }

  /** Lo que falta no depende del proyecto. */
  override dismiss(): void {
    if (!this.snapshot().busy) this.set({ error: null, outcome: null });
  }

  /** Avisa antes de anunciarlo: así no se ven a la vez dos mensajes contrarios. */
  #installed(): void {
    this.#onInstalled();
    this.conclude({ outcome: "installed", missing: false });
  }

  async #look(): Promise<void> {
    try {
      const { missing } = await this.#backend.readModels();
      this.set({ missing: missing.length > 0 });
    } catch (cause) {
      this.fail(toCommandError(cause));
    }
  }
}
