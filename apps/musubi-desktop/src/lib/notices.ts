import type { PageItem } from "../generated/types";

export interface NoticeGroup {
  notice: string;
  /** Números de las páginas, en orden. */
  pages: number[];
}

/** Lo que cambió al importar, con las páginas a las que les pasó lo mismo. */
export function groupNotices(pages: readonly PageItem[]): NoticeGroup[] {
  const groups = new Map<string, number[]>();
  for (const { number, notice } of pages) {
    if (notice === null) continue;
    const same = groups.get(notice);
    if (same) same.push(number);
    else groups.set(notice, [number]);
  }
  return [...groups].map(([notice, numbers]) => ({ notice, pages: numbers }));
}

/** «Página 3» o «Páginas 1 a 40, 52 y 60». */
export function pageRanges(numbers: readonly number[]): string {
  const ranges: [number, number][] = [];
  for (const number of numbers) {
    const last = ranges.at(-1);
    if (last && last[1] === number - 1) last[1] = number;
    else ranges.push([number, number]);
  }
  const parts = ranges.flatMap(([from, to]) => {
    if (from === to) return [`${from}`];
    return to === from + 1 ? [`${from}`, `${to}`] : [`${from} a ${to}`];
  });
  const last = parts.pop() ?? "";
  const list = parts.length > 0 ? `${parts.join(", ")} y ${last}` : last;
  return `${numbers.length === 1 ? "Página" : "Páginas"} ${list}`;
}
