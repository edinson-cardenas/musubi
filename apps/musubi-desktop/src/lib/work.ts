// Trabajo largo que hace Rust, como importar o detectar: por dónde va, cómo
// pararlo y qué dejó.

import type { CommandError } from "../generated/types";
import { toCommandError } from "./session";

export type Progress<Step> = Step & { cancelling: boolean };

export interface WorkState<Step, Outcome> {
  /** Por qué no se pudo hacer lo último que se pidió. */
  error: CommandError | null;
  /** Hay un trabajo en marcha, o se está preparando. */
  busy: boolean;
  progress: Progress<Step> | null;
  /** Lo que hay que contar del último trabajo. */
  outcome: Outcome | null;
}

/** `State` puede añadir lo propio de cada trabajo a `WorkState`. */
export abstract class Work<Step, Outcome, State extends WorkState<Step, Outcome>> {
  readonly #idle: State;
  readonly #cancelWork: () => Promise<void>;
  readonly #listeners = new Set<() => void>();
  #state: State;
  /** Se ha pedido parar, quizá antes de empezar. */
  #cancelled = false;
  #running: Promise<void> = Promise.resolve();

  protected constructor(idle: State, cancelWork: () => Promise<void>) {
    this.#idle = idle;
    this.#state = idle;
    this.#cancelWork = cancelWork;
  }

  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  readonly snapshot = (): State => this.#state;

  /** Rust avisa de por dónde va. */
  readonly step = (step: Step): void => {
    if (!this.#state.busy) return;
    this.#show({ ...step, cancelling: this.#cancelled });
    // El primer aviso pudo llegar a Rust antes de que empezara.
    if (this.#cancelled) this.#stop();
  };

  /** Pide parar. Lo que ya se guardó se conserva. */
  cancel(): void {
    const { busy, progress } = this.#state;
    if (!busy || this.#cancelled) return;
    this.#cancelled = true;
    // Con un selector abierto aún no hay nada que parar.
    if (!progress) return;
    this.#show({ ...progress, cancelling: true });
    this.#stop();
  }

  /** Cancela y espera a que termine lo que esté en marcha. */
  finish(): Promise<void> {
    this.cancel();
    return this.#running;
  }

  /** Renuncia al resultado y a lo que se estuviera preparando. */
  dismiss(): void {
    if (!this.#state.busy) this.set(this.#idle);
  }

  /** Una cosa cada vez. */
  protected async run(work: () => Promise<void>): Promise<void> {
    if (this.#state.busy) return;
    this.#cancelled = false;
    this.#change({ busy: true, error: null });
    this.#running = this.#settle(work);
    await this.#running;
  }

  /** El trabajo no se pudo hacer. */
  protected fail(error: CommandError): void {
    this.#change({ error });
  }

  protected set(change: Partial<State>): void {
    this.#state = { ...this.#state, ...change };
    for (const listener of this.#listeners) listener();
  }

  #show(progress: Progress<Step> | null): void {
    this.#change({ progress });
  }

  /** Lo que tiene cualquier trabajo. */
  #change(change: Partial<WorkState<Step, Outcome>>): void {
    this.set(change as Partial<State>);
  }

  async #settle(work: () => Promise<void>): Promise<void> {
    try {
      await work();
    } catch (cause) {
      this.fail(toCommandError(cause));
    } finally {
      this.#change({ busy: false, progress: null });
    }
  }

  #stop(): void {
    // Si no llega, el trabajo termina por su cuenta.
    void this.#cancelWork().catch(() => {});
  }
}
