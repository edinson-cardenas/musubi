import { useEffect, useRef } from "react";
import type { PageSize } from "../generated/types";
import type { Thumbnails } from "../lib/thumbnails";

/** Miniatura que se pide cuando va a verse. Hasta entonces, un hueco. */
export function Thumbnail({
  image,
  size,
  thumbnails,
  current,
}: {
  image: string;
  /** El de la página, para reservarle el hueco. */
  size: PageSize;
  thumbnails: Thumbnails;
  /** Al elegir la página se reintenta, si había fallado. */
  current: boolean;
}) {
  const canvas = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const element = canvas.current;
    if (!element || element.classList.contains("ready")) return;
    let leave = () => {};
    const observer = new IntersectionObserver(
      (entries) => {
        leave();
        if (!entries.at(-1)?.isIntersecting) return;
        leave = thumbnails.request(image, (thumbnail) => {
          observer.disconnect();
          element.width = thumbnail.width;
          element.height = thumbnail.height;
          element.getContext("2d")?.drawImage(thumbnail, 0, 0);
          element.classList.add("ready");
        });
      },
      { root: element.closest("ol"), rootMargin: "240px 0px" },
    );
    observer.observe(element);
    return () => {
      observer.disconnect();
      leave();
    };
  }, [image, thumbnails, current]);
  return (
    <canvas
      ref={canvas}
      className="thumbnail"
      width={100}
      height={Math.max(1, Math.round((100 * size.height) / size.width))}
    />
  );
}
