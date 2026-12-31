/**
 * Elemento al que lleva una tecla en una cuadrícula de `columns` columnas, o
 * `null` si no mueve nada.
 */
export function moveInGrid(
  key: string,
  index: number,
  columns: number,
  count: number,
): number | null {
  const moves: Record<string, number> = {
    ArrowLeft: index - 1,
    ArrowRight: index + 1,
    ArrowUp: index - columns,
    ArrowDown: index + columns,
    Home: 0,
    End: count - 1,
  };
  const target = moves[key];
  if (target === undefined || target === index) return null;
  return target >= 0 && target < count ? target : null;
}
