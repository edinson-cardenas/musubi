import type { Layers } from "../lib/layers";
import { Icon } from "./Icon";

const LAYERS: readonly { layer: keyof Layers; label: string }[] = [
  { layer: "boxes", label: "Cajas" },
  { layer: "order", label: "Orden" },
  { layer: "panels", label: "Viñetas" },
];

/** Elige lo que se dibuja sobre la página. */
export function LayerPicker({
  layers,
  disabled,
  onChange,
}: {
  layers: Layers;
  disabled: boolean;
  onChange: (layers: Layers) => void;
}) {
  return (
    <div className="layers" role="group" aria-label="Ver sobre la página">
      <div className="segmented">
        {LAYERS.map(({ layer, label }) => (
          <button
            key={layer}
            type="button"
            aria-pressed={layers[layer]}
            disabled={disabled}
            onClick={() => onChange({ ...layers, [layer]: !layers[layer] })}
          >
            <Icon name={layers[layer] ? "eye" : "hidden"} />
            {label}
          </button>
        ))}
      </div>
    </div>
  );
}
