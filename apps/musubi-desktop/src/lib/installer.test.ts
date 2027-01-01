import { beforeEach, expect, it, vi } from "vitest";
import type { ModelsView } from "../generated/types";
import { Detector } from "./detector";
import { error, FakeBackend } from "./fake-backend";
import { Installer } from "./installer";
import { Session } from "./session";

const absent: ModelsView = {
  megabytes: 690,
  missing: [{ name: "detector", license: "Apache-2.0", licenseUrl: "https://example.invalid/l" }],
};
const none: ModelsView = { megabytes: 0, missing: [] };
let backend: FakeBackend;
let detector: Detector;
let installer: Installer;

beforeEach(() => {
  backend = new FakeBackend();
  detector = new Detector(backend, new Session(backend));
  installer = new Installer(backend, () => detector.dismiss());
});

it("dice qué se va a descargar y no lo descarga hasta que se acepta", async () => {
  const install = vi.spyOn(backend, "installModels");
  const read = vi.spyOn(backend, "readModels").mockResolvedValue(absent);
  vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  await installer.check();
  expect(installer.snapshot()).toMatchObject({ missing: true, offer: null });
  await installer.prepare();
  expect(installer.snapshot()).toMatchObject({ busy: false, offer: absent, progress: null });
  await installer.answer(false);
  expect(installer.snapshot()).toMatchObject({ offer: null, missing: true, outcome: null });
  // Sin una pregunta a la vista, contestar no hace nada.
  await installer.answer(true);
  expect(install).not.toHaveBeenCalled();

  await installer.prepare();
  read.mockResolvedValue(none);
  await installer.answer(true);
  expect(install).toHaveBeenCalledTimes(1);
  expect(installer.snapshot()).toMatchObject({ offer: null, missing: false, outcome: "installed" });
  // Al cambiar de proyecto se olvida lo que se contó, no lo que hay instalado.
  installer.dismiss();
  expect(installer.snapshot()).toMatchObject({ missing: false, outcome: null });
});

it("al quedar instalados se olvida que la detección los echó en falta", async () => {
  vi.spyOn(backend, "detect").mockRejectedValue(error("install"));
  const plan = vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  // Nunca se ve a la vez que están instalados y que faltan.
  const contradictions: unknown[] = [];
  const watch = () => {
    const { outcome } = installer.snapshot();
    if (outcome === "installed" && detector.snapshot().error) contradictions.push(outcome);
  };
  installer.subscribe(watch);

  await detector.detect();
  await installer.prepare();
  // Mientras no se acepte, siguen faltando.
  await installer.answer(false);
  expect(detector.snapshot().error?.code).toBe("install");
  await installer.prepare();
  await installer.answer(true);
  expect(installer.snapshot().outcome).toBe("installed");
  expect(detector.snapshot().error).toBeNull();

  // También si se instalaron por consola y ya no hay nada que preguntar.
  installer.dismiss();
  await detector.detect();
  expect(detector.snapshot().error?.code).toBe("install");
  plan.mockResolvedValue(none);
  await installer.prepare();
  expect(installer.snapshot()).toMatchObject({ offer: null, outcome: "installed" });
  expect(detector.snapshot().error).toBeNull();
  expect(contradictions).toEqual([]);
});

it("no da la instalación por terminada hasta terminar de comprobar lo que quedó", async () => {
  vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  vi.spyOn(backend, "installModels").mockResolvedValue(true);
  const read = vi.spyOn(backend, "readModels").mockResolvedValue(absent);
  await installer.check();
  let finish = (_: ModelsView) => {};
  read.mockReturnValueOnce(new Promise((done) => (finish = done)));
  await installer.prepare();
  const installing = installer.answer(true);
  // Ya se descargó, pero la comprobación que lo confirma aún no terminó.
  await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(2));
  expect(installer.snapshot()).toMatchObject({ busy: true, outcome: null });
  finish(none);
  await installing;
  expect(installer.snapshot()).toMatchObject({
    busy: false,
    missing: false,
    outcome: "installed",
  });
});

it("no hay ningún estado que anuncie el resultado mientras sigue ocupado", async () => {
  vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  vi.spyOn(backend, "installModels").mockResolvedValue(true);
  const seen: { busy: boolean; outcome: string | null }[] = [];
  installer.subscribe(() => {
    const { busy, outcome } = installer.snapshot();
    seen.push({ busy, outcome });
  });
  await installer.check();
  await installer.prepare();
  await installer.answer(true);
  expect(seen.filter(({ busy, outcome }) => busy && outcome !== null)).toEqual([]);
  expect(seen.some(({ outcome }) => outcome === "installed")).toBe(true);
});

it("no da la instalación por buena si la comprobación ve que falta algo o falla", async () => {
  vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  vi.spyOn(backend, "installModels").mockResolvedValue(true);
  const read = vi.spyOn(backend, "readModels");

  // La comprobación aún ve algo pendiente.
  read.mockResolvedValue(absent);
  await installer.prepare();
  await installer.answer(true);
  expect(installer.snapshot()).toMatchObject({
    busy: false,
    missing: true,
    outcome: null,
  });

  // La comprobación falla: no se puede dar nada por instalado.
  read.mockResolvedValueOnce(none);
  await installer.check();
  expect(installer.snapshot()).toMatchObject({ missing: false, outcome: null });
  read.mockRejectedValueOnce(error("open"));
  await installer.prepare();
  await installer.answer(true);
  expect(installer.snapshot()).toMatchObject({ busy: false, outcome: null });
  expect(installer.snapshot().error?.code).toBe("open");
});

it("al empezar otro trabajo no se anuncia el resultado anterior", async () => {
  vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  vi.spyOn(backend, "installModels").mockResolvedValue(true);
  await installer.prepare();
  await installer.answer(true);
  expect(installer.snapshot().outcome).toBe("installed");
  const seen: { busy: boolean; outcome: string | null }[] = [];
  installer.subscribe(() => {
    const { busy, outcome } = installer.snapshot();
    seen.push({ busy, outcome });
  });
  await installer.prepare();
  expect(seen.filter(({ busy, outcome }) => busy && outcome !== null)).toEqual([]);
});

it("mientras instala se ve por dónde va, y al cancelar no se da por instalado", async () => {
  vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  await installer.prepare();
  let finish = (_: boolean) => {};
  vi.spyOn(backend, "installModels").mockReturnValue(new Promise((done) => (finish = done)));
  const cancel = vi.spyOn(backend, "cancelWork");
  const installing = installer.answer(true);
  expect(installer.snapshot().progress).toEqual({ settled: 0, total: 0, cancelling: false });
  installer.step({ settled: 12, total: 690 });
  installer.cancel();
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(installer.snapshot().progress).toMatchObject({ settled: 12, cancelling: true });
  finish(false);
  await installing;
  // A simple vista no falta nada: lo que hay está dañado.
  expect(installer.snapshot()).toMatchObject({
    progress: null,
    missing: false,
    outcome: "cancelled",
  });
});

it("comprobar lo que hay también se puede cancelar, y entonces no pregunta", async () => {
  let answer = (_: ModelsView | null) => {};
  const plan = vi
    .spyOn(backend, "planModels")
    .mockReturnValue(new Promise((done) => (answer = done)));
  const cancel = vi.spyOn(backend, "cancelWork");
  const checking = installer.prepare();
  installer.cancel();
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(installer.snapshot().progress?.cancelling).toBe(true);
  answer(null);
  await checking;
  expect(installer.snapshot()).toMatchObject({ busy: false, offer: null, outcome: null });
  // Si ya no falta nada, se da por instalado sin preguntar.
  plan.mockResolvedValue(none);
  await installer.prepare();
  expect(installer.snapshot()).toMatchObject({ offer: null, outcome: "installed" });
});

it("si falla se explica, se mira qué quedó instalado y se puede volver a intentar", async () => {
  vi.spyOn(backend, "planModels").mockResolvedValue(absent);
  const read = vi.spyOn(backend, "readModels").mockResolvedValue(absent);
  vi.spyOn(backend, "installModels").mockRejectedValueOnce(error("install"));
  await installer.prepare();
  await installer.answer(true);
  expect(read).toHaveBeenCalledTimes(1);
  expect(installer.snapshot()).toMatchObject({ missing: true, outcome: null, busy: false });
  expect(installer.snapshot().error?.code).toBe("install");
  read.mockResolvedValue(none);
  await installer.prepare();
  await installer.answer(true);
  expect(installer.snapshot()).toMatchObject({ error: null, outcome: "installed" });
});
