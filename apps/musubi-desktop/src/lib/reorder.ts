/** Lleva un elemento a otra posición. */
export function move<T>(items: readonly T[], from: number, to: number): T[] {
  const next = [...items];
  const [item] = next.splice(from, 1);
  if (item === undefined) return next;
  next.splice(Math.min(Math.max(to, 0), next.length), 0, item);
  return next;
}

/**
 * Posición que ocupará al soltarla la fila `from` si el puntero está en `y`.
 * `middles` es la mitad de cada fila antes de arrastrar.
 */
export function dropIndex(middles: readonly number[], from: number, y: number): number {
  return middles.filter((middle, index) => index !== from && middle < y).length;
}
