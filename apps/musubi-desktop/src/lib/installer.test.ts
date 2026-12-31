import { beforeEach, expect, it, vi } from "vitest";
import type { ModelsView } from "../generated/types";
import { error, FakeBackend } from "./fake-backend";
import { Installer } from "./installer";

const absent: ModelsView = {
  megabytes: 690,
  missing: [{ name: "detector", license: "Apache-2.0", licenseUrl: "https://example.invalid/l" }],
};
const none: ModelsView = { megabytes: 0, missing: [] };
let backend: FakeBackend;
let installer: Installer;

beforeEach(() => {
  backend = new FakeBackend();
  installer = new Installer(backend);
});

it("mira qué falta sin instalarlo, y al instalarlo deja de faltar", async () => {
  const install = vi.spyOn(backend, "installModels").mockResolvedValue(none);
  vi.spyOn(backend, "readModels").mockResolvedValue(absent);
  await installer.check();
  expect(install).not.toHaveBeenCalled();
  expect(installer.snapshot()).toMatchObject({ busy: false, models: absent, outcome: null });
  await installer.install();
  expect(installer.snapshot()).toMatchObject({ busy: false, models: none, outcome: "installed" });
  // Al cambiar de proyecto se olvida lo que se contó, no lo que hay instalado.
  installer.dismiss();
  expect(installer.snapshot()).toMatchObject({ models: none, outcome: null });
});

it("mientras instala se ve por dónde va, y al cancelar se dice que falta algo", async () => {
  let finish = (_: ModelsView) => {};
  vi.spyOn(backend, "installModels").mockReturnValue(new Promise((done) => (finish = done)));
  const cancel = vi.spyOn(backend, "cancelWork");
  const installing = installer.install();
  expect(installer.snapshot().progress).toEqual({ settled: 0, total: 0, cancelling: false });
  installer.step({ settled: 12, total: 690 });
  // Mirar otra vez no cambia lo que se está instalando.
  await installer.check();
  expect(installer.snapshot()).toMatchObject({ busy: true, models: null });
  installer.cancel();
  expect(cancel).toHaveBeenCalledTimes(1);
  expect(installer.snapshot().progress).toMatchObject({ settled: 12, cancelling: true });
  finish(absent);
  await installing;
  expect(installer.snapshot()).toMatchObject({ progress: null, models: absent, outcome: "cancelled" });
});

it("si falla se explica y se puede volver a intentar", async () => {
  vi.spyOn(backend, "readModels").mockResolvedValue(absent);
  await installer.check();
  vi.spyOn(backend, "installModels").mockRejectedValueOnce(error("install"));
  await installer.install();
  expect(installer.snapshot()).toMatchObject({ models: absent, outcome: null });
  expect(installer.snapshot().error?.code).toBe("install");
  vi.spyOn(backend, "installModels").mockResolvedValue(none);
  await installer.install();
  expect(installer.snapshot()).toMatchObject({ error: null, outcome: "installed" });
});
