// Salir de una página, de un proyecto o de la aplicación sin perder nada.

import type { Question } from "../ui/Dialog";
import type { Session } from "./session";

/** Lo que se espera a un guardado antes de ofrecer cerrar sin él. */
const SLOW = 5000;

export interface LeavingOptions {
  session: Pick<Session, "snapshot" | "settle" | "setDraft" | "discardAll">;
  /** Entrega a la sesión lo que se esté escribiendo o arrastrando. */
  commit: () => void;
  /** Pregunta algo. Si `signal` se cancela, la retira y contesta que no. */
  ask: (question: Question, signal?: AbortSignal) => Promise<boolean>;
  /**
   * Avisa a Rust de que la interfaz responde. Sin este aviso, pasados unos
   * segundos otro intento de cierre no la espera, aunque esté guardando.
   */
  keepOpen: () => void;
  /** Cierra la ventana. Hasta entonces el editor sigue bloqueado. */
  finishClosing: () => Promise<void>;
  /** Mientras es `true` no se puede empezar ningún cambio. */
  onBusy: (busy: boolean) => void;
}

const STILL_SAVING: Question = {
  title: "Todavía se está guardando",
  message: "El último cambio tarda más de lo normal. Si cierras ahora, puede perderse.",
  confirm: "Cerrar sin esperar",
  cancel: "Seguir esperando",
};

export class Leaving {
  readonly #options: LeavingOptions;
  #busy = false;
  #asking = false;
  /** Se ha pedido cerrar la ventana y aún no se ha resuelto. */
  #closing = false;

  constructor(options: LeavingOptions) {
    this.#options = options;
  }

  /** El usuario quiere cerrar la ventana. */
  close(): void {
    this.#options.keepOpen();
    // La pregunta abierta ya decide si se sale: repetirla no aporta nada.
    if (this.#asking) return;
    this.#closing = true;
    if (!this.#busy) void this.leave();
  }

  /**
   * Termina lo que esté en curso: espera al guardado y pregunta si algo se
   * perdería. `false` si hay que quedarse, o si lo que toca es cerrar la
   * ventana.
   */
  async leave(): Promise<boolean> {
    if (this.#busy) return false;
    this.#busy = true;
    try {
      this.#options.commit();
      this.#options.onBusy(true);
      const ready = await this.#settle();
      if (ready && this.#closing) {
        await this.#options.finishClosing();
        return false;
      }
      return ready;
    } finally {
      this.#busy = false;
      this.#closing = false;
      this.#options.onBusy(false);
    }
  }

  async #settle(): Promise<boolean> {
    const { session } = this.#options;
    if (session.snapshot().draft) {
      const discarded = await this.#ask({
        title: "Hay un contorno sin terminar",
        message: "Si sigues, se pierden los puntos que has dibujado.",
        confirm: "Descartarlo",
        cancel: "Seguir dibujando",
      });
      if (!discarded) return false;
      session.setDraft(null);
    }
    const outcome = await this.#saved();
    if (outcome !== "failed") return true;
    const { failure, unread } = session.snapshot();
    const discarded = await this.#ask({
      title: "Hay un cambio sin guardar",
      message: `${(failure?.error ?? unread)?.message ?? ""} Si sigues, ese cambio se pierde. Lo demás ya está guardado.`,
      confirm: "Seguir sin guardarlo",
      cancel: "Volver",
    });
    if (discarded) session.discardAll();
    return discarded;
  }

  /**
   * Espera a que se guarde. Si se ha pedido cerrar la ventana y tarda, deja
   * elegir entre seguir esperando y cerrar sin saber cómo acaba.
   */
  #saved(): Promise<"saved" | "failed" | "abandoned"> {
    const finished = new AbortController();
    const settled = this.#options.session.settle().then((saved) => {
      finished.abort();
      return saved ? ("saved" as const) : ("failed" as const);
    });
    const abandoned = new Promise<"abandoned">((resolve) => {
      let timer: ReturnType<typeof setTimeout>;
      const wait = () => {
        timer = setTimeout(async () => {
          const leave = this.#closing && (await this.#ask(STILL_SAVING, finished.signal));
          if (finished.signal.aborted) return;
          if (leave) resolve("abandoned");
          else wait();
        }, SLOW);
      };
      wait();
      finished.signal.addEventListener("abort", () => clearTimeout(timer));
    });
    return Promise.race([settled, abandoned]);
  }

  async #ask(question: Question, signal?: AbortSignal): Promise<boolean> {
    this.#asking = true;
    try {
      return await this.#options.ask(question, signal);
    } finally {
      this.#asking = false;
    }
  }
}
