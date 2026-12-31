// Proyecto abierto, página a la vista y cola de guardado.
//
// La cola tiene siempre esta forma: primero ediciones y después, si acaso,
// pasos de deshacer o rehacer.
//
// - Cada edición lleva la página en la que se hizo y se envía a esa. Mientras
//   la página puede cambiar (al deshacer, al leer otra, al abrir un proyecto)
//   no se admiten ediciones, y quien usa la sesión lo sabe por `locked`.
// - Se envían de una en una, con las revisiones de la última respuesta. Lo que
//   crea una edición tiene un ID provisional hasta que Rust le da el suyo.
//   Entonces se traduce en toda la cola, y también en lo que llegue después
//   con el provisional.
// - Repetir una edición retira la anterior, si no se ha enviado, y pone la
//   nueva al final. Así nunca se adelanta a algo de lo que depende.
// - Un cambio cuenta como guardado solo cuando Rust lo confirma. Si falla se
//   queda el primero de la cola y la detiene. Los pasos del historial que
//   esperaban se retiran: se pidieron contando con que se guardaría.
// - Si se guardó pero no se pudo volver a leer la página, hay que leerla antes
//   de seguir. Repetir la edición la duplicaría.

import type {
  CommandError,
  CreateRequest,
  DetectView,
  DraftView,
  EditRequest,
  EditResult,
  HistoryStep,
  HomeView,
  ImportView,
  ModelsView,
  PageEdit,
  PageView,
  ProjectView,
  RecentProject,
} from "../generated/types";
import type { ContourDraft } from "./contour";
import { firstScreen, type Screen } from "./steps";
import { complete, decides, elementOf, keyOf, mapIds, preview, rename, without } from "./edits";

export interface Backend {
  readHome(): Promise<HomeView>;
  openRecent(id: number): Promise<ProjectView>;
  /** Devuelve los que quedan. No borra nada del proyecto. */
  forgetRecent(id: number): Promise<RecentProject[]>;
  chooseProject(): Promise<ProjectView | null>;
  /** Pregunta por las imágenes de un proyecto nuevo. `null` si no se elige nada. */
  choosePages(): Promise<DraftView | null>;
  /** Pregunta dónde guardarlo. */
  chooseDestination(): Promise<DraftView | null>;
  /** Crea el proyecto y lo abre. `null` si se canceló antes de crearlo. */
  createProject(request: CreateRequest): Promise<ImportView | null>;
  /** Pregunta por las imágenes del proyecto abierto e importa las que faltan. */
  completeImport(): Promise<ImportView | null>;
  /** Qué modelos faltan. Es rápido: no descarga nada. */
  readModels(): Promise<ModelsView>;
  /** Lo que se descargará, también lo dañado. Tarda en comprobarlo. `null` si se canceló. */
  planModels(): Promise<ModelsView | null>;
  /** Lo descarga. `false` si se canceló. */
  installModels(): Promise<boolean>;
  /** Detecta en el proyecto abierto lo que falte. Conserva lo que marcó el usuario. */
  detect(): Promise<DetectView>;
  /** Lo que esté en marcha termina en cuanto puede y contesta como siempre. */
  cancelWork(): Promise<void>;
  closeProject(): Promise<void>;
  readPage(page: string): Promise<PageView>;
  /** Falla con el motivo por el que no se puede mostrar la imagen. */
  explainImage(page: string): Promise<void>;
  /** Ruta completa en disco de la imagen de trabajo de la página. */
  pageImagePath(page: string): Promise<string>;
  /** Falla si el texto no quedó en el portapapeles. */
  copyText(text: string): Promise<void>;
  editPage(request: EditRequest): Promise<EditResult>;
  undoEdit(step: HistoryStep, page: string): Promise<EditResult>;
  redoEdit(step: HistoryStep, page: string): Promise<EditResult>;
}

export type Saving = "saved" | "saving" | "failed";

export interface Snapshot {
  project: ProjectView | null;
  /** Pantalla con la que se entra en el proyecto. */
  entry: Screen;
  /** Página con los cambios pendientes ya aplicados. */
  page: PageView | null;
  /** Página que se está leyendo. */
  loading: string | null;
  opening: boolean;
  /** Hay que avisar de que el proyecto está en OneDrive. */
  synced: boolean;
  /**
   * La página a la vista puede cambiar: se lee otra, se deshace o se cambia de
   * proyecto. No se admiten cambios, que irían a una que deja de verse.
   */
  locked: boolean;
  /** Lo que bloquea es el historial, y se puede seguir recorriendo. */
  travelling: boolean;
  saving: Saving;
  /** Por qué no se guardó el primer cambio de la cola. */
  failure: Failure | null;
  /** Por qué no se pudo volver a leer una página que ya está guardada. */
  unread: CommandError | null;
  /** Fallo que no deja nada pendiente: abrir, leer una página o deshacer. */
  notice: Notice | null;
  /** Región o viñeta seleccionada. */
  selected: string | null;
  draft: ContourDraft | null;
  canUndo: HistoryStep | null;
  canRedo: HistoryStep | null;
}

export interface Failure {
  error: CommandError;
  /** Después de fallar se volvió a leer la página, que ya se ve al día. */
  reread: boolean;
  edit: PageEdit;
}

export interface Notice {
  error: CommandError;
  /** Página que no se pudo leer. */
  page: string | null;
}

interface Edition {
  type: "edit";
  /** Página en la que se hizo. */
  page: string;
  edit: PageEdit;
  provisional: string | null;
  sent: boolean;
}

/** Página que hay que volver a leer antes de seguir. */
interface Unread {
  page: string;
  /** Por qué no se pudo. */
  error: CommandError | null;
  /** Lo que se ve ya no es lo guardado: se deshizo algo que no se pudo leer. */
  outdated: boolean;
}

type Operation = Edition | { type: "undo" | "redo" };

/** Reconoce el error de un comando. Cualquier otro es un fallo interno. */
export function toCommandError(error: unknown): CommandError {
  if (typeof error === "object" && error !== null && "code" in error && "message" in error) {
    return error as CommandError;
  }
  return {
    code: "internal",
    message: "Musubi no pudo completar la operación.",
    hint: "Inténtalo de nuevo. Lo que ya estaba guardado no se pierde.",
  };
}

export class Session {
  readonly #backend: Backend;
  readonly #listeners = new Set<() => void>();
  #project: ProjectView | null = null;
  #entry: Screen = "pages";
  /** Lo último que confirmó Rust. */
  #page: PageView | null = null;
  #queue: Operation[] = [];
  #failure: Omit<Failure, "edit"> | null = null;
  #notice: Notice | null = null;
  #unread: Unread | null = null;
  #loading: string | null = null;
  /** Ya se leyó el aviso de que el proyecto está en OneDrive. */
  #syncSeen = false;
  #opening = false;
  #closing = false;
  #selected: string | null = null;
  #draft: ContourDraft | null = null;
  #running = false;
  #waiting: ((settled: boolean) => void)[] = [];
  #provisional = 0;
  /** ID provisional con el que nació cada elemento de esta sesión. */
  readonly #origins = new Map<string, string>();
  /** ID definitivo de cada provisional. */
  readonly #resolved = new Map<string, string>();
  #snapshot: Snapshot;

  constructor(backend: Backend) {
    this.#backend = backend;
    this.#snapshot = this.#compose();
  }

  // -- Lectura ---------------------------------------------------------------

  readonly subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  readonly snapshot = (): Snapshot => this.#snapshot;

  /** Clave de un elemento que no cambia cuando recibe su ID definitivo. */
  readonly stableKey = (id: string): string => this.#origins.get(id) ?? id;

  /** ID que tiene ahora un elemento que quizá se conoció con otro provisional. */
  readonly currentId = (id: string): string => this.#resolved.get(id) ?? id;

  // -- Proyecto y páginas ----------------------------------------------------

  /**
   * Abre un proyecto reciente o, sin `recent`, el que se elija. Muestra su
   * primera página disponible.
   */
  open(recent?: number): Promise<void> {
    return this.#start(() =>
      recent === undefined ? this.#backend.chooseProject() : this.#backend.openRecent(recent),
    );
  }

  /** Muestra un proyecto que Rust acaba de crear y ya tiene abierto. */
  adopt(project: ProjectView): Promise<void> {
    return this.#start(async () => project);
  }

  /** El proyecto abierto tiene páginas nuevas. La que se ve sigue igual. */
  async update(project: ProjectView): Promise<void> {
    if (!this.#project) return;
    this.#project = project;
    this.#publish();
    if (!this.#page) await this.#loadFirst();
  }

  async #loadFirst(): Promise<void> {
    const first = this.#project?.pages.find((page) => page.unavailable === null);
    if (first) await this.#load(first.id);
  }

  async #start(read: () => Promise<ProjectView | null>): Promise<void> {
    if (this.#opening) return;
    this.#opening = true;
    this.#notice = null;
    this.#publish();
    try {
      const project = await read();
      if (project) {
        this.#reset(project);
        await this.#loadFirst();
      }
    } catch (error) {
      this.#notice = { error: toCommandError(error), page: null };
    } finally {
      this.#opening = false;
      this.#publish();
    }
  }

  async close(): Promise<void> {
    this.#closing = true;
    this.#publish();
    try {
      await this.#backend.closeProject();
      this.#reset(null);
    } catch (error) {
      this.#notice = { error: toCommandError(error), page: null };
    }
    this.#closing = false;
    this.#publish();
  }

  /**
   * Muestra otra página cuando termina de guardarse la actual. Si algo no se
   * pudo guardar, se queda en ella.
   */
  async show(page: string): Promise<void> {
    this.#notice = null;
    await this.#load(page);
  }

  // -- Ediciones -------------------------------------------------------------

  /** Guarda una edición de la página a la vista. */
  edit(requested: PageEdit): void {
    if (!this.#page || this.#closed) return;
    const edit = mapIds(requested, this.currentId);
    this.#notice = null;
    let provisional: string | null = null;
    if (edit.type === "createRegion" || edit.type === "createPanel") {
      provisional = `provisional-${++this.#provisional}`;
      this.#selected = provisional;
    } else if (edit.type === "archiveRegion" || edit.type === "archivePanel") {
      const id = elementOf(edit)!;
      // Si aún no se ha enviado, basta con no crearlo.
      if (this.#cancelCreation(id)) return void this.#drain();
      // Lo decidido vale también para lo demás del conflicto, y evita que el
      // detector vuelva a proponer lo que se rechazó.
      this.#withdraw((other) => elementOf(other.edit) === id && !decides(other.edit));
    } else {
      const key = keyOf(edit);
      this.#withdraw((other) => keyOf(other.edit) === key);
    }
    this.#queue.push({ type: "edit", page: this.#page.id, edit, provisional, sent: false });
    this.#forgetMissing();
    void this.#drain();
  }

  /** Deshace. Si el último cambio no se pudo guardar, lo descarta. */
  undo(): void {
    if (this.#failure) this.discard();
    else this.#travel("undo");
  }

  redo(): void {
    if (!this.#failure) this.#travel("redo");
  }

  /** Repite el cambio que falló. */
  retry(): void {
    this.#failure = null;
    void this.#drain();
  }

  /** Vuelve a leer una página que ya está guardada. */
  reload(): void {
    if (this.#unread) this.#unread.error = null;
    void this.#drain();
  }

  /** Renuncia al cambio que falló y sigue con los demás. */
  discard(): void {
    // Solo se renuncia a lo que ya se ha visto que falló.
    if (!this.#failure || !this.#snapshot.failure) return;
    const [head] = this.#queue;
    if (head?.type === "edit" && !(head.provisional && this.#cancelCreation(head.provisional))) {
      this.#withdraw((other) => other === head);
    }
    this.#forgetMissing();
    void this.#drain();
  }

  /** Renuncia a todo lo que no se ha guardado. */
  discardAll(): void {
    this.#failure = null;
    this.#queue = [];
    this.#draft = null;
    this.#forgetMissing();
    this.#publish();
  }

  /** Espera a que termine la cola. `false` si algo no se pudo guardar. */
  settle(): Promise<boolean> {
    if (!this.#running) return Promise.resolve(this.#queue.length === 0);
    return new Promise((resolve) => this.#waiting.push(resolve));
  }

  // -- Estado de la interfaz -------------------------------------------------

  select(requested: string | null): void {
    const id = requested && this.currentId(requested);
    if (this.#selected === id) return;
    this.#selected = id;
    this.#publish();
  }

  setDraft(draft: ContourDraft | null): void {
    if (draft && this.#closed) return;
    this.#draft = draft && { ...draft, region: draft.region && this.currentId(draft.region) };
    this.#publish();
  }

  /** El usuario ya sabe que el proyecto está en OneDrive. */
  acknowledgeSync(): void {
    this.#syncSeen = true;
    this.#publish();
  }

  dismiss(): void {
    this.#notice = null;
    this.#publish();
  }

  // -- Interno ---------------------------------------------------------------

  /**
   * Se está cambiando de página o de proyecto. Si solo falta releer una edición
   * propia, que ya se ve, se puede seguir: los cambios esperan en la cola.
   */
  get #leaving(): boolean {
    const outdated = this.#unread?.outdated ?? false;
    return this.#loading !== null || this.#opening || this.#closing || outdated;
  }

  get #travelling(): boolean {
    return this.#queue.some(({ type }) => type !== "edit");
  }

  get #locked(): boolean {
    return this.#leaving || this.#travelling;
  }

  /**
   * Un cambio se piensa para la página publicada. Hasta que se publique la que
   * trajo un deshacer, sigue sin admitirse.
   */
  get #closed(): boolean {
    return this.#locked || this.#snapshot.locked;
  }

  #travel(type: "undo" | "redo"): void {
    // El resultado puede ser de otra página, donde el contorno no tiene sitio.
    if (!this.#page || this.#leaving || this.#draft) return;
    this.#queue.push({ type });
    this.#notice = null;
    void this.#drain();
  }

  async #drain(): Promise<void> {
    if (this.#running) return this.#publish();
    this.#running = true;
    while (!this.#failure) {
      if (this.#unread) {
        if (this.#unread.error) break;
        await this.#read(this.#unread);
        continue;
      }
      const [operation] = this.#queue;
      if (!operation) break;
      if (operation.type === "edit") operation.sent = true;
      this.#publish();
      try {
        const result = await this.#send(operation);
        this.#queue.shift();
        if (result) this.#accept(result, operation);
      } catch (thrown) {
        await this.#fail(operation, toCommandError(thrown));
      }
    }
    this.#running = false;
    this.#publish();
    const settled = this.#queue.length === 0;
    for (const resolve of this.#waiting.splice(0)) resolve(settled);
  }

  async #send(operation: Operation): Promise<EditResult | null> {
    const page = this.#page;
    if (!page) return null;
    if (operation.type === "edit") {
      return this.#backend.editPage({
        page: operation.page,
        seen: page.revisions,
        edit: complete(operation.edit, page),
      });
    }
    // El historial es el de la última respuesta, no el de cuando se pidió.
    const step = page.history[operation.type];
    if (!step) return null;
    return operation.type === "undo"
      ? this.#backend.undoEdit(step, page.id)
      : this.#backend.redoEdit(step, page.id);
  }

  #accept({ pageId, page, created }: EditResult, operation: Operation): void {
    if (page) {
      this.#setPage(page);
    } else {
      // Está guardado, así que se sigue viendo aunque no se haya podido leer.
      this.#unread = { page: pageId, error: null, outdated: operation.type !== "edit" };
      if (operation.type === "edit" && this.#page) {
        this.#page = preview(this.#page, operation);
      }
    }
    if (operation.type !== "edit") {
      if (created) this.#selected = created;
    } else if (operation.provisional && created) {
      this.#rename(operation.provisional, created);
    }
    this.#forgetMissing();
  }

  async #fail(operation: Operation, error: CommandError): Promise<void> {
    if (operation.type === "edit") {
      operation.sent = false;
      this.#failure = { error, reread: false };
    } else {
      // No hay nada que repetir: el historial cambió o ya no se aplica.
      this.#notice = { error, page: null };
    }
    this.#queue = this.#queue.filter(({ type }) => type === "edit");
    // Tras un fallo interno no se sabe si llegó a guardarse: que se vea.
    if (["stale", "missing", "internal"].includes(error.code) && this.#page) {
      try {
        this.#setPage(await this.#backend.readPage(this.#page.id));
        if (this.#failure) this.#failure = { ...this.#failure, reread: true };
        this.#forgetMissing();
      } catch {
        // Queda a la vista el primer error, y repetir lo vuelve a intentar.
      }
    }
  }

  /** Vuelve a leer una página guardada. */
  async #read(unread: Unread): Promise<void> {
    this.#publish();
    try {
      this.#setPage(await this.#backend.readPage(unread.page));
      this.#forgetMissing();
    } catch (error) {
      unread.error = toCommandError(error);
    }
  }

  async #load(id: string): Promise<void> {
    this.#loading = id;
    this.#publish();
    try {
      // La cola es de la página a la vista: no puede seguir con otra.
      const settled = await this.settle();
      if (this.#loading !== id) return;
      if (!settled) {
        this.#loading = null;
        return this.#publish();
      }
      const page = await this.#backend.readPage(id);
      if (this.#loading !== id) return;
      this.#selected = null;
      this.#draft = null;
      this.#setPage(page);
    } catch (error) {
      if (this.#loading !== id) return;
      this.#notice = { error: toCommandError(error), page: id };
    }
    this.#loading = null;
    this.#publish();
  }

  #setPage(page: PageView): void {
    this.#page = page;
    this.#unread = null;
    if (!this.#project) return;
    const counts = {
      regions: page.regions.length,
      panels: page.panels.length,
      conflicts: page.conflicts.length,
    };
    this.#project = {
      ...this.#project,
      pages: this.#project.pages.map((item) =>
        item.id === page.id ? { ...item, ...counts } : item,
      ),
    };
  }

  #reset(project: ProjectView | null): void {
    this.#project = project;
    if (project) this.#entry = firstScreen(project);
    this.#syncSeen = false;
    this.#page = null;
    this.#queue = [];
    this.#failure = null;
    this.#notice = null;
    this.#unread = null;
    this.#loading = null;
    this.#selected = null;
    this.#draft = null;
    this.#origins.clear();
    this.#resolved.clear();
  }

  /** Un elemento recién creado recibe su ID definitivo. */
  #rename(from: string, to: string): void {
    this.#origins.set(to, from);
    this.#resolved.set(from, to);
    if (this.#page) {
      const swap = <T extends { id: string }>(items: T[]): T[] =>
        items.map((item) => (item.id === from ? { ...item, id: to } : item));
      const { regions, panels } = this.#page;
      this.#page = { ...this.#page, regions: swap(regions), panels: swap(panels) };
    }
    if (this.#selected === from) this.#selected = to;
    if (this.#draft?.region === from) this.#draft = { ...this.#draft, region: to };
    for (const operation of this.#queue) {
      if (operation.type === "edit") operation.edit = rename(operation.edit, from, to);
    }
  }

  /** Retira de la cola ediciones sin enviar. Si una era la que falló, sigue. */
  #withdraw(matches: (edition: Edition) => boolean): void {
    const [head] = this.#queue;
    this.#queue = this.#queue.filter(
      (other) => other.type !== "edit" || other.sent || !matches(other),
    );
    if (this.#queue[0] !== head) this.#failure = null;
  }

  /** Retira la creación sin enviar de `id` y lo que dependía de ella. */
  #cancelCreation(id: string): boolean {
    const creates = (operation: Operation) =>
      operation.type === "edit" && operation.provisional === id && !operation.sent;
    if (!this.#queue.some(creates)) return false;
    this.#withdraw(creates);
    // Se cambian sin copiarlas: `#drain` tiene en la mano la que está en vuelo.
    this.#queue = this.#queue.filter((operation) => {
      if (operation.type !== "edit" || operation.sent) return true;
      const edit = without(operation.edit, id);
      if (edit) operation.edit = edit;
      return edit !== null;
    });
    this.#forgetMissing();
    return true;
  }

  /** La selección no puede quedarse en algo que ya no está. */
  #forgetMissing(): void {
    const page = this.#visible();
    const exists = (id: string) =>
      page !== null && [...page.regions, ...page.panels].some((element) => element.id === id);
    if (this.#selected && !exists(this.#selected)) this.#selected = null;
    if (this.#draft?.region && !exists(this.#draft.region)) {
      this.#draft = { ...this.#draft, region: null };
    }
  }

  #visible(): PageView | null {
    return this.#queue.reduce<PageView | null>(
      (page, operation) =>
        page && operation.type === "edit" ? preview(page, operation) : page,
      this.#page,
    );
  }

  #compose(): Snapshot {
    const [head] = this.#queue;
    const failure =
      this.#failure && head?.type === "edit" ? { ...this.#failure, edit: head.edit } : null;
    return {
      project: this.#project,
      entry: this.#entry,
      page: this.#visible(),
      loading: this.#loading,
      opening: this.#opening,
      synced: (this.#project?.synced ?? false) && !this.#syncSeen,
      locked: this.#locked,
      travelling: this.#travelling && !this.#leaving,
      saving: this.#saving,
      failure,
      unread: this.#unread?.error ?? null,
      notice: this.#notice,
      selected: this.#selected,
      draft: this.#draft,
      canUndo: this.#page?.history.undo ?? null,
      canRedo: this.#page?.history.redo ?? null,
    };
  }

  get #saving(): Saving {
    if (this.#queue.length === 0) return "saved";
    return this.#failure || this.#unread?.error ? "failed" : "saving";
  }

  #publish(): void {
    this.#snapshot = this.#compose();
    for (const listener of this.#listeners) listener();
  }
}
