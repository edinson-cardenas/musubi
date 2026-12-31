import { beforeEach, describe, expect, it } from "vitest";
import type { PageEdit } from "../generated/types";
import { box, create, error, FakeBackend } from "./fake-backend";
import { Session } from "./session";

let backend: FakeBackend;
let session: Session;
const state = () => session.snapshot();

beforeEach(async () => {
  backend = new FakeBackend();
  session = new Session(backend);
  await session.open();
});

/** Detiene el guardado y devuelve cómo reanudarlo. */
function hold(): () => void {
  let release = () => {};
  backend.gate = new Promise((resolve) => (release = resolve));
  return release;
}

describe("guardado", () => {
  it("solo está guardado cuando responde Rust, y mientras se ve el cambio", async () => {
    const release = hold();
    session.edit(create(20));
    expect(state().saving).toBe("saving");
    expect(state().page!.regions).toHaveLength(1);
    release();
    expect(await session.settle()).toBe(true);
    expect(state().saving).toBe("saved");
    expect(state().page!.regions[0]!.id).toBe("id-1");
    expect(state().project!.pages[0]!.regions).toBe(1);
  });

  it("encadena cambios con la revisión de cada respuesta, sin perder precisión", async () => {
    session.edit(create(20));
    session.edit(create(40));
    expect(await session.settle()).toBe(true);
    expect(state().page!.revisions.pages["pagina-1"]).toBe("9007199254740995");
  });

  it("deja editar lo que se acaba de crear antes de conocer su ID", async () => {
    const release = hold();
    session.edit(create(20));
    const provisional = state().selected!;
    const key = session.stableKey(provisional);
    session.edit({ type: "setSourceText", region: provisional, text: "先輩" });
    release();
    await session.settle();
    expect(backend.requests[1]!.edit).toMatchObject({ region: "id-1", text: "先輩" });
    expect(state().selected).toBe("id-1");
    expect(session.stableKey("id-1")).toBe(key);
  });

  it("junta los cambios iguales que aún no se han enviado", async () => {
    session.edit(create(20));
    await session.settle();
    const release = hold();
    for (const x of [30, 40, 50]) {
      session.edit({ type: "setRegionShape", region: "id-1", shape: box(x) });
    }
    release();
    await session.settle();
    expect(backend.requests).toHaveLength(3);
    expect(state().page!.regions[0]!.geometry.bbox.x).toBe(50);
  });
});

describe("fallos al guardar", () => {
  it("conserva el cambio, detiene los siguientes y los envía al reintentar", async () => {
    backend.errors.push(error("busy"));
    session.edit(create(20));
    session.edit(create(40));
    expect(await session.settle()).toBe(false);
    expect(state().saving).toBe("failed");
    expect(state().failure!.error.code).toBe("busy");
    expect(state().page!.regions).toHaveLength(2);
    expect(backend.requests).toHaveLength(1);
    session.retry();
    expect(await session.settle()).toBe(true);
    expect(state().page!.regions.map(({ id }) => id)).toEqual(["id-1", "id-2"]);
  });

  it("con una revisión obsoleta recarga la página y conserva el texto escrito", async () => {
    session.edit(create(20));
    await session.settle();
    backend.changeElsewhere("pagina-1");
    session.edit({ type: "setSourceText", region: "id-1", text: "遅いですよ" });
    expect(await session.settle()).toBe(false);
    expect(state().failure!.error.code).toBe("stale");
    expect(state().page!.regions).toHaveLength(2);
    expect(state().page!.regions[0]!.sourceText).toEqual({ state: "set", text: "遅いですよ" });
    expect(backend.content("pagina-1").regions[0]!.sourceText.state).toBe("unset");
    session.retry();
    expect(await session.settle()).toBe(true);
    expect(backend.content("pagina-1").regions[0]!.sourceText.state).toBe("set");
  });

  it("corregir un cambio rechazado lo sustituye", async () => {
    session.edit(create(20));
    await session.settle();
    backend.errors.push(error("rejected"));
    session.edit({ type: "setRegionShape", region: "id-1", shape: box(395) });
    expect(await session.settle()).toBe(false);
    session.edit({ type: "setRegionShape", region: "id-1", shape: box(380) });
    expect(await session.settle()).toBe(true);
    expect(state().page!.regions[0]!.geometry.bbox.x).toBe(380);
  });

  it("deshacer con un cambio sin guardar solo descarta ese cambio", async () => {
    session.edit(create(20));
    await session.settle();
    backend.errors.push(error("storage"));
    session.edit({ type: "setRegionKind", region: "id-1", kind: "sfxFloating" });
    await session.settle();
    session.undo();
    expect(await session.settle()).toBe(true);
    expect(state().page!.regions[0]!.kind).toBe("dialogueBubble");
    expect(state().notice).toBeNull();
  });

  it("descartar una región que no se creó descarta también lo que dependía de ella", async () => {
    backend.errors.push(error("rejected"));
    session.edit(create(20));
    session.edit({ type: "setSourceText", region: state().selected!, text: "x" });
    await session.settle();
    session.discard();
    expect(await session.settle()).toBe(true);
    expect(backend.requests).toHaveLength(1);
    expect(state().page!.regions).toHaveLength(0);
    expect(state().selected).toBeNull();
  });

  it("un deshacer que ya no se aplica se explica y no bloquea el guardado", async () => {
    session.edit(create(20));
    await session.settle();
    backend.changeElsewhere("pagina-1");
    session.undo();
    session.undo();
    await session.settle();
    expect(state().notice!.error.code).toBe("stale");
    expect(state()).toMatchObject({ saving: "saved", locked: false });
    // Solo se intenta una vez: el segundo contaba con el primero.
    expect(backend.travels).toEqual(["undo"]);
    expect(state().page!.regions).toHaveLength(2);
  });
});

describe("páginas", () => {
  it("espera a lo que se está guardando antes de cambiar", async () => {
    const release = hold();
    session.edit(create(20));
    const settled = session.settle();
    release();
    expect(await settled).toBe(true);
    await session.show("pagina-2");
    expect(state().page!.id).toBe("pagina-2");
    expect(backend.content("pagina-1").regions).toHaveLength(1);
  });

  it("si una página no se puede leer sigue a la vista la anterior", async () => {
    await session.show("falta");
    expect(state().notice).toMatchObject({ page: "falta" });
    expect(state().page!.id).toBe("pagina-1");
  });

  it("mientras se lee otra página no admite cambios, y los admite al terminar", async () => {
    let read = () => {};
    backend.reading = new Promise((resolve) => (read = resolve));
    const shown = session.show("pagina-2");
    expect(state().locked).toBe(true);
    session.edit(create(20));
    session.undo();
    session.redo();
    session.setDraft({ points: [{ x: 1, y: 1 }], region: null });
    expect(state()).toMatchObject({ saving: "saved", draft: null, selected: null });
    read();
    await shown;
    await session.settle();
    expect(backend.requests).toHaveLength(0);
    expect(state()).toMatchObject({ locked: false, notice: null });
    expect(state().page!.id).toBe("pagina-2");
    session.edit(create(20));
    await session.settle();
    expect(backend.content("pagina-2").regions).toHaveLength(1);
  });

  it("lo que ya estaba en cola se guarda en su página antes de leer la otra", async () => {
    const release = hold();
    session.edit(create(20));
    session.edit(create(40));
    const shown = session.show("pagina-2");
    release();
    await shown;
    expect(await session.settle()).toBe(true);
    expect(state().page!.id).toBe("pagina-2");
    expect(backend.content("pagina-1").regions).toHaveLength(2);
    expect(backend.content("pagina-2").regions).toHaveLength(0);
  });

  it("no deja una página con un cambio que no se pudo guardar", async () => {
    backend.errors.push(error("busy"));
    session.edit(create(20));
    await session.show("pagina-2");
    expect(state()).toMatchObject({ saving: "failed", loading: null, locked: false });
    expect(state().page!.id).toBe("pagina-1");
    expect(state().page!.regions).toHaveLength(1);
  });

  it("no admite cambios mientras se elige otro proyecto, que los perdería", async () => {
    let choose = () => {};
    backend.choosing = new Promise((resolve) => (choose = resolve));
    const opened = session.open();
    expect(state().locked).toBe(true);
    session.edit(create(20));
    expect(state().page!.regions).toHaveLength(0);
    choose();
    await opened;
    expect(state().locked).toBe(false);
  });
});

const kind = (region: string, value: "ignore" | "sfxFloating"): PageEdit => ({
  type: "setRegionKind",
  region,
  kind: value,
});
const text = (region: string, value: string): PageEdit => ({
  type: "setSourceText",
  region,
  text: value,
});
const sent = () => backend.requests.map(({ edit }) => edit);

describe("deshacer y rehacer", () => {
  it("van y vuelven, también si el cambio es de otra página", async () => {
    session.edit(create(20));
    await session.settle();
    await session.show("pagina-2");
    session.undo();
    await session.settle();
    expect(state().page!.id).toBe("pagina-1");
    expect(state().page!.regions).toHaveLength(0);
    session.redo();
    await session.settle();
    expect(state().page!.regions[0]!.id).toBe("id-1");
    expect(state().selected).toBe("id-1");
    expect(backend.travels).toEqual(["undo", "redo"]);
  });

  it("mientras esperan no se admiten cambios, que irían a otra página", async () => {
    session.edit(create(20));
    await session.settle();
    await session.show("pagina-2");
    const release = hold();
    session.undo();
    expect(state()).toMatchObject({ locked: true, travelling: true });
    session.edit(create(40));
    session.setDraft({ points: [{ x: 1, y: 1 }], region: null });
    expect(state()).toMatchObject({ draft: null, selected: null });
    release();
    await session.settle();
    expect(state()).toMatchObject({ locked: false, travelling: false });
    expect(sent()).toHaveLength(1);
    expect(backend.content("pagina-1").regions).toHaveLength(0);
    expect(backend.content("pagina-2").regions).toHaveLength(0);
  });

  it("no se deshace con un contorno a medias", async () => {
    session.edit(create(20));
    await session.settle();
    session.setDraft({ points: [{ x: 1, y: 1 }], region: "id-1" });
    session.undo();
    await session.settle();
    expect(backend.travels).toHaveLength(0);
    expect(state().draft!.region).toBe("id-1");
  });

  it("se pueden encadenar, y se aplican después de lo que estaba en cola", async () => {
    session.edit(create(20));
    await session.settle();
    const release = hold();
    session.edit(text("id-1", "uno"));
    session.edit(kind("id-1", "ignore"));
    session.undo();
    session.undo();
    release();
    expect(await session.settle()).toBe(true);
    expect(backend.travels).toEqual(["undo", "undo"]);
    expect(state().page!.regions[0]).toMatchObject({
      kind: "dialogueBubble",
      sourceText: { state: "unset" },
    });
  });

  it("con un cambio sin guardar no se rehace nada", async () => {
    session.edit(create(20));
    await session.settle();
    session.undo();
    await session.settle();
    backend.errors.push(error("busy"));
    session.edit(create(40));
    await session.settle();
    session.redo();
    expect(state()).toMatchObject({ locked: false, travelling: false });
    expect(backend.travels).toEqual(["undo"]);
  });

  it("si falla lo que había delante, no se deshace otra cosa al descartarlo", async () => {
    session.edit(create(20));
    await session.settle();
    const release = hold();
    backend.errors.push(error("storage"));
    session.edit(kind("id-1", "ignore"));
    session.undo();
    release();
    expect(await session.settle()).toBe(false);
    // Se puede corregir: ya no hay ningún paso esperando.
    expect(state()).toMatchObject({ locked: false, saving: "failed" });
    session.discard();
    expect(await session.settle()).toBe(true);
    expect(backend.travels).toHaveLength(0);
    expect(backend.content("pagina-1").regions).toHaveLength(1);
  });
});

describe("orden de la cola", () => {
  it("un orden nuevo va detrás de la creación de lo que ordena", async () => {
    session.edit(create(10));
    session.edit(create(20));
    await session.settle();
    backend.errors.push(error("busy"));
    session.edit({ type: "orderRegions", regions: ["id-2", "id-1"] });
    await session.settle();
    session.edit(create(30));
    const added = state().selected!;
    session.edit({ type: "orderRegions", regions: [added, "id-2", "id-1"] });
    // El orden que falló se sustituye, así que no hace falta reintentar.
    expect(await session.settle()).toBe(true);
    expect(sent().slice(-2).map(({ type }) => type)).toEqual(["createRegion", "orderRegions"]);
    expect(backend.content("pagina-1").regions.map(({ id }) => id)).toEqual([
      "id-3",
      "id-2",
      "id-1",
    ]);
  });

  it("quitar algo cuya creación falló no lo crea", async () => {
    session.edit(create(10));
    await session.settle();
    backend.errors.push(error("busy"));
    session.edit(create(20));
    const failed = state().selected!;
    await session.settle();
    session.edit(text(failed, "x"));
    session.edit({ type: "orderRegions", regions: [failed, "id-1"] });
    session.edit({ type: "archiveRegion", region: failed });
    expect(await session.settle()).toBe(true);
    expect(sent().map(({ type }) => type)).toEqual(["createRegion", "createRegion", "orderRegions"]);
    expect(backend.content("pagina-1").regions.map(({ id }) => id)).toEqual(["id-1"]);
    expect(state().selected).toBeNull();
  });

  it("quitar lo recién creado no toca la edición en vuelo, que se puede descartar", async () => {
    session.edit(create(10));
    await session.settle();
    for (const resolve of ["discard", "undo", "edit", "retry"] as const) {
      const release = hold();
      backend.errors.push(error("busy"));
      session.edit(kind("id-1", "ignore"));
      session.edit(create(20));
      session.edit({ type: "archiveRegion", region: state().selected! });
      release();
      expect(await session.settle()).toBe(false);
      if (resolve === "edit") session.edit(kind("id-1", "sfxFloating"));
      else session[resolve]();
      expect(await session.settle(), resolve).toBe(true);
      expect(state()).toMatchObject({ failure: null, saving: "saved" });
    }
    expect(backend.content("pagina-1").regions.map((region) => region.kind)).toEqual(["ignore"]);
  });

  it("quitar algo cuyo último cambio falló lo sustituye", async () => {
    session.edit(create(10));
    await session.settle();
    backend.errors.push(error("rejected"));
    session.edit(kind("id-1", "ignore"));
    expect(await session.settle()).toBe(false);
    session.edit({ type: "archiveRegion", region: "id-1" });
    expect(await session.settle()).toBe(true);
    expect(state().failure).toBeNull();
    expect(sent().map(({ type }) => type)).toEqual([
      "createRegion",
      "setRegionKind",
      "archiveRegion",
    ]);
    expect(backend.content("pagina-1").regions).toHaveLength(0);
  });

  it("un orden sigue valiendo si se descarta lo que se iba a quitar", async () => {
    for (const x of [10, 20, 30]) session.edit(create(x));
    await session.settle();
    backend.errors.push(error("busy"));
    session.edit({ type: "archiveRegion", region: "id-2" });
    await session.settle();
    session.edit({ type: "orderRegions", regions: ["id-3", "id-1"] });
    session.discard();
    expect(await session.settle()).toBe(true);
    const ids = backend.content("pagina-1").regions.map(({ id }) => id);
    expect(ids).toEqual(["id-3", "id-1", "id-2"]);
  });

  it("quitar algo que se está creando espera a su ID", async () => {
    const release = hold();
    session.edit(create(10));
    session.edit({ type: "archiveRegion", region: state().selected! });
    release();
    expect(await session.settle()).toBe(true);
    expect(sent()[1]).toEqual({ type: "archiveRegion", region: "id-1" });
    expect(backend.content("pagina-1").regions).toHaveLength(0);
  });
});

describe("ID provisionales", () => {
  it("un arrastre que empezó con el provisional se guarda con el definitivo", async () => {
    session.edit(create(20));
    const provisional = state().selected!;
    await session.settle();
    session.edit({ type: "setRegionShape", region: provisional, shape: box(60) });
    expect(state().page!.regions[0]!.geometry.bbox.x).toBe(60);
    expect(await session.settle()).toBe(true);
    expect(backend.content("pagina-1").regions[0]!.geometry.bbox.x).toBe(60);
    expect(session.currentId(provisional)).toBe("id-1");
    session.select(null);
    session.select(provisional);
    session.setDraft({ points: [{ x: 1, y: 1 }], region: provisional });
    expect(state()).toMatchObject({ selected: "id-1", draft: { region: "id-1" } });
  });

  for (const how of ["discard", "discardAll", "undo"] as const) {
    it(`con ${how} nada apunta a lo que no se creó`, async () => {
      backend.errors.push(error("rejected"));
      session.edit(create(20));
      const region = state().selected!;
      await session.settle();
      session.setDraft({ points: [{ x: 1, y: 1 }], region });
      session[how]();
      await session.settle();
      expect(state()).toMatchObject({ selected: null, saving: "saved" });
      expect(state().draft?.region ?? null).toBeNull();
      if (how !== "discardAll") expect(state().draft!.points).toHaveLength(1);
    });
  }
});

describe("lo guardado que no se pudo volver a leer", () => {
  const unreadable = () => backend.readErrors.push(error("storage"), error("storage"));

  it("no cuenta como sin guardar, no se repite y solo pide recargar", async () => {
    unreadable();
    session.edit(create(20));
    expect(await session.settle()).toBe(true);
    expect(state()).toMatchObject({ failure: null, saving: "saved", locked: false });
    expect(state().unread!.code).toBe("storage");
    // Se sigue viendo, y con su ID.
    expect(state().page!.regions.map(({ id }) => id)).toEqual(["id-1"]);
    session.retry();
    expect(backend.requests).toHaveLength(1);
    session.reload();
    await session.settle();
    expect(state()).toMatchObject({ unread: null, locked: false, selected: "id-1" });
    expect(backend.content("pagina-1").regions).toHaveLength(1);
  });

  it("mientras tanto se admiten cambios, que se guardan al releer y en su orden", async () => {
    unreadable();
    session.edit(create(20));
    await session.settle();
    session.edit(text("id-1", "hola"));
    session.edit({ type: "setRegionShape", region: "id-1", shape: box(60) });
    expect(await session.settle()).toBe(false);
    expect(state()).toMatchObject({ saving: "failed", failure: null, locked: false });
    expect(state().page!.regions[0]).toMatchObject({ sourceText: { text: "hola" } });
    expect(sent()).toHaveLength(1);
    session.reload();
    expect(await session.settle()).toBe(true);
    expect(backend.content("pagina-1").regions[0]).toMatchObject({
      geometry: { bbox: { x: 60 } },
      sourceText: { text: "hola" },
    });
  });

  it("tras deshacer no se admiten cambios, porque lo que se ve ya no es lo guardado", async () => {
    for (const shown of ["pagina-1", "pagina-2"]) {
      session.edit(create(20));
      await session.settle();
      await session.show(shown);
      unreadable();
      session.undo();
      await session.settle();
      expect(state().locked).toBe(true);
      const before = sent().length;
      session.edit(create(40));
      session.reload();
      await session.settle();
      expect(sent()).toHaveLength(before);
      expect(state()).toMatchObject({ locked: false, page: { id: "pagina-1", regions: [] } });
    }
  });

  it("si el fallo era pasajero, se recupera sin avisar", async () => {
    backend.readErrors.push(error("busy"));
    session.edit(create(20));
    session.edit(create(40));
    expect(await session.settle()).toBe(true);
    expect(state().unread).toBeNull();
    expect(backend.content("pagina-1").regions).toHaveLength(2);
  });

  it("lo que esperaba detrás se guarda al recargar", async () => {
    const release = hold();
    session.edit(create(20));
    session.edit(text(state().selected!, "hola"));
    unreadable();
    release();
    expect(await session.settle()).toBe(false);
    expect(state()).toMatchObject({ saving: "failed", failure: null });
    session.reload();
    expect(await session.settle()).toBe(true);
    expect(backend.content("pagina-1").regions[0]!.sourceText).toMatchObject({ text: "hola" });
  });

  it("si lo deshecho era de otra página, recarga esa", async () => {
    session.edit(create(20));
    await session.settle();
    await session.show("pagina-2");
    unreadable();
    session.undo();
    await session.settle();
    session.reload();
    await session.settle();
    expect(state().page!.id).toBe("pagina-1");
  });

  it("deja ir a otra página", async () => {
    unreadable();
    session.edit(create(20));
    await session.settle();
    await session.show("pagina-2");
    expect(state()).toMatchObject({ unread: null, locked: false });
  });
});

it("tras un conflicto solo dice que la página está al día si la pudo releer", async () => {
  session.edit(create(10));
  await session.settle();
  backend.errors.push(error("stale"));
  backend.readErrors.push(error("busy"));
  session.edit(kind("id-1", "ignore"));
  await session.settle();
  expect(state().failure).toMatchObject({ error: { code: "stale" }, reread: false });
  backend.errors.push(error("stale"));
  session.retry();
  await session.settle();
  expect(state().failure).toMatchObject({ error: { code: "stale" }, reread: true });
});

it("el aviso de OneDrive solo vuelve al abrir un proyecto", async () => {
  backend.synced = true;
  await session.open();
  expect(state().synced).toBe(true);
  session.acknowledgeSync();
  expect(state().synced).toBe(false);
  backend.cancelled = true;
  await session.open();
  expect(state()).toMatchObject({ synced: false, opening: false });
  backend.cancelled = false;
  await session.open();
  expect(state().synced).toBe(true);
});

it("abre un proyecto reciente y, si falla, conserva el que estaba abierto", async () => {
  await session.close();
  await session.open(4);
  expect(backend.recentsOpened).toEqual([4]);
  expect(state().project?.name).toBe("cap01");
  expect(state().page).not.toBeNull();

  backend.openErrors.push(error("open"));
  await session.open(5);
  expect(state().notice?.error.code).toBe("open");
  expect(state()).toMatchObject({ opening: false, project: { name: "cap01" } });
});

/** Deja que terminen las promesas pendientes. */
async function turns() {
  for (let turn = 0; turn < 60; turn++) await Promise.resolve();
}

/** La región 1 de la página 1, que el detector divide en dos. */
async function dispute(): Promise<string> {
  session.edit(create(20));
  await session.settle();
  const { id } = state().page!.regions[0]!;
  const page = backend.saved.get("pagina-1")!;
  const proposals = [20, 25].map((x) => ({ bbox: box(x).bbox, contour: null }));
  backend.saved.set("pagina-1", { ...page, conflicts: [{ existing: [id], proposals }] });
  await session.show("pagina-2");
  await session.show("pagina-1");
  expect(state().project!.pages[0]!.conflicts).toBe(1);
  return id;
}

describe("conflictos", () => {
  it("usar lo detectado quita lo que había y pone lo nuevo cuando Rust lo crea", async () => {
    const region = await dispute();
    session.select(region);
    const release = hold();
    session.edit({ type: "resolveRegionConflict", region, resolution: "accept" });
    expect(state().page).toMatchObject({ regions: [], conflicts: [] });
    expect(state().selected).toBeNull();
    release();
    await session.settle();
    expect(state().page!.regions.map(({ id }) => id)).toEqual(["id-2", "id-3"]);
    expect(state().project!.pages[0]!).toMatchObject({ regions: 2, conflicts: 0 });
    session.undo();
    await session.settle();
    expect(state().page!.regions.map(({ id }) => id)).toEqual([region]);
    expect(state().page!.conflicts).toHaveLength(1);
  });

  it("dejar lo que había lo conserva elegido", async () => {
    const region = await dispute();
    session.select(region);
    session.edit({ type: "resolveRegionConflict", region, resolution: "keep" });
    expect(state().page!.conflicts).toEqual([]);
    await session.settle();
    expect(state().page!.regions.map(({ id }) => id)).toEqual([region]);
    expect(state().selected).toBe(region);
  });

  it.each(["en espera", "fallido"])("borrar no retira un «Dejar lo mío» %s", async (when) => {
    const region = await dispute();
    const other = "otra";
    const page = backend.saved.get("pagina-1")!;
    const regions = [...page.regions, { ...page.regions[0]!, id: other }];
    const [conflict] = page.conflicts;
    const conflicts = [{ ...conflict!, existing: [region, other] }];
    backend.saved.set("pagina-1", { ...page, regions, conflicts });
    await session.show("pagina-2");
    await session.show("pagina-1");
    const keep: PageEdit = { type: "resolveRegionConflict", region, resolution: "keep" };
    const release = hold();
    if (when === "fallido") backend.errors.push(error("busy"));
    else session.edit(kind(other, "ignore"));
    session.edit(keep);
    if (when === "fallido") {
      release();
      expect(await session.settle()).toBe(false);
    }
    session.edit({ type: "archiveRegion", region });
    expect(state().page!.conflicts).toEqual([]);
    release();
    session.retry();
    await session.settle();
    expect(backend.accepted.slice(-2)).toEqual([keep, { type: "archiveRegion", region }]);
    expect(state().page!.regions.map(({ id }) => id)).toEqual([other]);
    expect(state().page!.conflicts).toEqual([]);
  });

  it("si no se guarda, sigue por decidir", async () => {
    const region = await dispute();
    backend.errors.push(error("busy"));
    session.edit({ type: "resolveRegionConflict", region, resolution: "accept" });
    expect(await session.settle()).toBe(false);
    session.discard();
    await session.settle();
    expect(state().page!.regions).toHaveLength(1);
    expect(state().page!.conflicts).toHaveLength(1);
  });
});

/** Números pseudoaleatorios repetibles. */
function random(seed: number): (limit: number) => number {
  let value = seed;
  return (limit) => {
    value = (Math.imul(value, 1_103_515_245) + 12_345) >>> 0;
    return (value >>> 8) % limit;
  };
}

/** Qué guarda una edición, para reconocerla en Rust. Cada valor se usa una vez. */
function token(edit: PageEdit): string | null {
  if (edit.type === "setSourceText") return `texto ${edit.text}`;
  if (edit.type === "resolveRegionConflict") return `${edit.resolution} ${edit.region}`;
  if ("shape" in edit && edit.shape.type === "box") return `${edit.type} ${edit.shape.bbox.x}`;
  return null;
}

it("con cualquier secuencia se guarda en su página todo lo que no se quitó ni se descartó", async () => {
  for (let seed = 1; seed <= 400; seed++) {
    const next = random(seed);
    backend = new FakeBackend();
    for (const [name, page] of backend.saved) {
      const ids = ["a", "b", "c"].map((id) => `${name}-${id}`);
      const geometry = { bbox: box(1).bbox, contour: null };
      const kept = { kind: "dialogueBubble", geometry, sourceText: { state: "unset" } } as const;
      const regions = ids.map((id) => ({ id, ...kept }));
      const conflicts = [
        { existing: ids.slice(0, 2), proposals: [geometry, geometry] },
        { existing: ids.slice(2), proposals: [] },
      ];
      backend.saved.set(name, { ...page, regions, conflicts });
    }
    session = new Session(backend);
    await session.open();
    /** Página en la que se hizo cada edición. */
    const made = new Map<string, string>();
    /** Ediciones admitidas que deben guardarse, y de qué elemento son. */
    const expected = new Map<string, { type: string; element: string }>();
    const forget = (element: string, type?: string) => {
      for (const [key, other] of expected) {
        if (other.element === element && (type ?? other.type) === other.type) expected.delete(key);
      }
    };
    const edit = (value: PageEdit) => {
      const admitted = !state().locked;
      const { id: page, conflicts } = state().page!;
      const disputed =
        "region" in value
          ? (conflicts.find(({ existing }) => existing.includes(value.region))?.existing ?? [])
          : [];
      session.edit(value);
      if (!admitted) return;
      const creates = value.type === "createRegion";
      const element = creates
        ? state().selected!
        : "region" in value
          ? session.stableKey(session.currentId(value.region))
          : "";
      if (value.type === "archiveRegion") return forget(element);
      const key = token(value);
      if (!key) return;
      made.set(key, page);
      if (value.type === "resolveRegionConflict") {
        if (value.resolution === "accept") disputed.forEach((id) => forget(id));
        // Lo decidido se guarda aunque después se borre el elemento.
        expected.set(key, { type: value.type, element: key });
        return;
      }
      forget(element, value.type);
      expected.set(key, { type: value.type, element });
    };
    /** Renunciar a crear algo es renunciar también a sus cambios. */
    const giveUp = () => {
      const failed = state().failure?.edit;
      const key = failed && token(failed);
      const known = key && expected.get(key);
      if (!known) return;
      if (failed.type === "createRegion") forget(known.element);
      else expected.delete(key);
    };
    for (let action = 0; action < 25; action++) {
      const { page } = state();
      const regions = page!.regions.map(({ id }) => id);
      const region = regions[next(Math.max(regions.length, 1))];
      const x = 1000 + action;
      const choice = next(19);
      if (choice === 0) backend.errors.push(error(next(2) ? "busy" : "rejected"));
      else if (choice === 1) backend.readErrors.push(error("busy"));
      else if (choice === 2) {
        giveUp();
        session.undo();
      } else if (choice === 3) session.redo();
      else if (choice === 4) session.retry();
      else if (choice === 5) {
        giveUp();
        session.discard();
      } else if (choice === 6) void session.show(`pagina-${1 + next(2)}`);
      else if (choice === 7 || !region) edit(create(x));
      else if (choice === 8) edit({ type: "archiveRegion", region });
      else if (choice === 9) edit({ type: "orderRegions", regions: regions.toReversed() });
      else if (choice === 10) edit(kind(region, next(2) ? "ignore" : "sfxFloating"));
      else if (choice === 11) edit(text(region, `t${action}`));
      else if (choice < 14) edit({ type: "setRegionShape", region, shape: box(x) });
      else if (choice > 16) {
        const [conflict] = page!.conflicts;
        const resolution = next(2) ? "keep" : "accept";
        const [first] = conflict?.existing ?? [];
        if (first) edit({ type: "resolveRegionConflict", region: first, resolution });
      }
      else if (!state().locked) {
        // Algo en vuelo que quizá falle, y detrás algo que se crea y se quita.
        if (next(2)) backend.errors.push(error("busy"));
        edit({ type: "setRegionShape", region, shape: box(x) });
        edit(create(x));
        if (next(2)) edit(text(state().selected!, `t${action}`));
        edit({ type: "archiveRegion", region: state().selected! });
      }
      // A veces se deja avanzar la cola, un poco o del todo.
      for (let turn = next(6); turn > 0; turn--) await Promise.resolve();
      if (next(8) === 0) await session.settle();
      const { selected, page: visible } = state();
      if (selected) {
        expect([...visible!.regions, ...visible!.panels].map(({ id }) => id)).toContain(selected);
      }
    }
    backend.errors = [];
    backend.readErrors = [];
    for (let tries = 0; tries < 40; tries++) {
      await turns();
      if (state().failure) session.retry();
      if (state().unread) session.reload();
      if (await session.settle()) break;
    }
    await turns();
    expect(state(), `semilla ${seed}`).toMatchObject({ saving: "saved", locked: false });
    const { id, regions, panels, conflicts } = state().page!;
    expect({ regions, panels, conflicts }, `semilla ${seed}`).toEqual(backend.content(id));
    const saved = backend.accepted.map(token);
    for (const key of expected.keys()) expect(saved, `semilla ${seed}`).toContain(key);
    for (const { page, edit } of backend.requests) {
      const key = token(edit);
      if (key) expect(page, `semilla ${seed}`).toBe(made.get(key));
    }
  }
});
