// Ediciones pendientes de guardar. Se muestran encima de la página que
// confirmó Rust para que la interfaz no espere al disco.

import type { PageEdit, PageView, Resolution } from "../generated/types";
import { conflictOf, withoutElements } from "./conflicts";
import { geometryOf } from "./geometry";

export interface PendingEdit {
  edit: PageEdit;
  /** ID provisional de lo que crea, hasta que Rust le da el suyo. */
  provisional: string | null;
}

/** Elemento que cambia una edición, si ya existe. */
export function elementOf(edit: PageEdit): string | null {
  if ("region" in edit) return edit.region;
  if ("panel" in edit) return edit.panel;
  return null;
}

/** Decide un conflicto entero, no solo sobre el elemento que nombra. */
export const decides = ({ type }: PageEdit): boolean =>
  type === "resolveRegionConflict" || type === "resolvePanelConflict";

/** Dos ediciones con la misma clave fijan lo mismo: vale la última. */
export function keyOf(edit: PageEdit): string | null {
  switch (edit.type) {
    case "createRegion":
    case "createPanel":
      return null;
    default:
      return `${edit.type}:${elementOf(edit) ?? ""}`;
  }
}

/** La página tal como quedará al guardar `pending`. */
export function preview(page: PageView, { edit, provisional }: PendingEdit): PageView {
  switch (edit.type) {
    case "createRegion":
      return {
        ...page,
        regions: [
          ...page.regions,
          {
            id: provisional ?? "",
            kind: edit.kind,
            geometry: geometryOf(edit.shape),
            sourceText: { state: "unset" },
          },
        ],
      };
    case "createPanel":
      return {
        ...page,
        panels: [...page.panels, { id: provisional ?? "", geometry: geometryOf(edit.shape) }],
      };
    case "setRegionShape":
      return {
        ...page,
        regions: change(page.regions, edit.region, { geometry: geometryOf(edit.shape) }),
      };
    case "setPanelShape":
      return {
        ...page,
        panels: change(page.panels, edit.panel, { geometry: geometryOf(edit.shape) }),
      };
    case "setRegionKind":
      return { ...page, regions: change(page.regions, edit.region, { kind: edit.kind }) };
    case "setSourceText":
      return {
        ...page,
        regions: change(page.regions, edit.region, {
          sourceText: edit.text === null ? { state: "cleared" } : { state: "set", text: edit.text },
        }),
      };
    case "orderRegions":
      return { ...page, regions: sort(page.regions, edit.regions) };
    case "orderPanels":
      return { ...page, panels: sort(page.panels, edit.panels) };
    case "archiveRegion":
      return remove(page, [edit.region]);
    case "archivePanel":
      return remove(page, [edit.panel]);
    case "resolveRegionConflict":
      return resolve(page, edit.region, edit.resolution);
    case "resolvePanelConflict":
      return resolve(page, edit.panel, edit.resolution);
  }
}

/**
 * Un orden nombra todo lo que hay en la página, que pudo cambiar desde que se
 * hizo: se manda tal como se ve.
 */
export function complete(edit: PageEdit, page: PageView): PageEdit {
  const { regions, panels } = preview(page, { edit, provisional: null });
  if (edit.type === "orderRegions") return { ...edit, regions: regions.map(({ id }) => id) };
  if (edit.type === "orderPanels") return { ...edit, panels: panels.map(({ id }) => id) };
  return edit;
}

/** Cambia los ID a los que se refiere una edición. */
export function mapIds(edit: PageEdit, swap: (id: string) => string): PageEdit {
  switch (edit.type) {
    case "createRegion":
    case "createPanel":
      return edit;
    case "orderRegions":
      return { ...edit, regions: edit.regions.map(swap) };
    case "orderPanels":
      return { ...edit, panels: edit.panels.map(swap) };
    case "setPanelShape":
    case "archivePanel":
    case "resolvePanelConflict":
      return { ...edit, panel: swap(edit.panel) };
    default:
      return { ...edit, region: swap(edit.region) };
  }
}

/** Sustituye un ID provisional por el definitivo. */
export const rename = (edit: PageEdit, from: string, to: string): PageEdit =>
  mapIds(edit, (id) => (id === from ? to : id));

/** Quita de una edición un elemento que no llegó a existir. */
export function without(edit: PageEdit, id: string): PageEdit | null {
  if (edit.type === "orderRegions") {
    return { ...edit, regions: edit.regions.filter((other) => other !== id) };
  }
  if (edit.type === "orderPanels") {
    return { ...edit, panels: edit.panels.filter((other) => other !== id) };
  }
  return elementOf(edit) === id ? null : edit;
}

function remove(page: PageView, ids: readonly string[]): PageView {
  const stays = ({ id }: { id: string }) => !ids.includes(id);
  return {
    ...page,
    regions: page.regions.filter(stays),
    panels: page.panels.filter(stays),
    conflicts: withoutElements(page.conflicts, ids),
  };
}

/** Lo detectado aparece cuando Rust lo crea. */
function resolve(page: PageView, id: string, resolution: Resolution): PageView {
  const conflict = conflictOf(page, id);
  if (!conflict) return page;
  if (resolution === "accept") return remove(page, conflict.existing);
  return { ...page, conflicts: page.conflicts.filter((other) => other !== conflict) };
}

function change<T extends { id: string }>(items: T[], id: string, values: Partial<T>): T[] {
  return items.map((item) => (item.id === id ? { ...item, ...values } : item));
}

/** Ordena como `order`. Lo que no aparece en él conserva su sitio al final. */
function sort<T extends { id: string }>(items: T[], order: readonly string[]): T[] {
  const position = new Map(order.map((id, index) => [id, index]));
  return items.toSorted(
    (a, b) => (position.get(a.id) ?? order.length) - (position.get(b.id) ?? order.length),
  );
}
