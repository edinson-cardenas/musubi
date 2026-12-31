/** Tamaño máximo de una miniatura, en píxeles. */
export interface Limit {
  width: number;
  height: number;
}

type Show = (thumbnail: ImageBitmap) => void;

/**
 * Miniaturas de las páginas. Se hacen de una en una, para no tener a la vez en
 * memoria muchas páginas enteras. Quien la recibe la dibuja en el momento:
 * después se libera.
 */
export class Thumbnails {
  readonly #make: (image: string) => Promise<ImageBitmap>;
  /** Las que se están viendo y faltan, en el orden en que se pidieron. */
  readonly #waiting = new Map<string, Show>();
  #working = false;

  constructor(make: (image: string) => Promise<ImageBitmap>) {
    this.#make = make;
  }

  /** Entrega la miniatura de `image` cuando esté. Devuelve cómo dejar de esperarla. */
  request(image: string, show: Show): () => void {
    this.#waiting.set(image, show);
    void this.#work();
    return () => {
      if (this.#waiting.get(image) === show) this.#waiting.delete(image);
    };
  }

  async #work(): Promise<void> {
    if (this.#working) return;
    this.#working = true;
    for (;;) {
      const [image] = this.#waiting.keys();
      if (image === undefined) break;
      // Si falla, queda el hueco. La página dirá por qué no se puede ver.
      const thumbnail = await this.#make(image).catch(() => null);
      const show = this.#waiting.get(image);
      this.#waiting.delete(image);
      if (thumbnail) show?.(thumbnail);
      thumbnail?.close();
    }
    this.#working = false;
  }
}

/** Reduce una página para que quepa en `limit`. */
export async function shrink(source: string, limit: Limit): Promise<ImageBitmap> {
  const image = new Image();
  image.src = source;
  try {
    await image.decode();
    const { naturalWidth, naturalHeight } = image;
    const scale = Math.min(1, limit.width / naturalWidth, limit.height / naturalHeight);
    return await createImageBitmap(image, {
      resizeWidth: Math.max(1, Math.round(naturalWidth * scale)),
      resizeHeight: Math.max(1, Math.round(naturalHeight * scale)),
      resizeQuality: "high",
    });
  } finally {
    // La página entera ocupa mucho más que su miniatura.
    image.removeAttribute("src");
  }
}
