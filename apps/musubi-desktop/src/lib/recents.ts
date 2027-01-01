import type { RecentProject } from "../generated/types";

export type RecentOrder = "recent" | "name";

/** Sin mayúsculas ni tildes, para buscar «orbita» y encontrar «Órbita». */
const plain = (text: string): string =>
  text.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLocaleLowerCase("es");

/**
 * Proyectos que se muestran. `recents` va del último que se abrió al más
 * antiguo. Se busca en el nombre y en su carpeta, que suele ser la obra.
 */
export function visibleRecents(
  recents: readonly RecentProject[],
  search: string,
  order: RecentOrder,
): RecentProject[] {
  const words = plain(search).split(/\s+/).filter(Boolean);
  const found = recents.filter(({ name, folder }) => {
    const text = plain(`${name} ${folder}`);
    return words.every((word) => text.includes(word));
  });
  if (order === "recent") return found;
  // «cap 2» va antes que «cap 10».
  const { compare } = new Intl.Collator("es", { numeric: true });
  return found.sort((a, b) => compare(a.name, b.name) || compare(a.folder, b.folder));
}

/** «25 páginas, en El último tren». */
export function recentDetail({ pages, folder }: RecentProject): string {
  const count = pages === 1 ? "1 página" : `${pages} páginas`;
  return folder ? `${count}, en ${folder}` : count;
}
