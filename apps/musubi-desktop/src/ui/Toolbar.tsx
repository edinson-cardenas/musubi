import type { Tool } from "../lib/shortcuts";
import { Icon } from "./Icon";

const TOOLS: readonly { tool: Tool; label: string; key: string }[] = [
  { tool: "select", label: "Seleccionar", key: "V" },
  { tool: "region", label: "Región", key: "M" },
  { tool: "contour", label: "Contorno", key: "P" },
  { tool: "panel", label: "Viñeta", key: "K" },
  { tool: "pan", label: "Desplazar", key: "H" },
];

export function Toolbar({
  tool,
  disabled,
  onTool,
}: {
  tool: Tool;
  disabled: boolean;
  onTool: (tool: Tool) => void;
}) {
  return (
    <div className="toolbar" role="toolbar" aria-orientation="vertical" aria-label="Herramientas">
      {TOOLS.map(({ tool: name, label, key }) => (
        <button
          key={name}
          type="button"
          className="tool labelled"
          title={name === "pan" ? `${label} (${key}, o barra espaciadora)` : `${label} (${key})`}
          aria-pressed={name === tool}
          aria-keyshortcuts={key}
          disabled={disabled}
          onClick={() => onTool(name)}
        >
          <Icon name={name} />
          <span>{label}</span>
        </button>
      ))}
    </div>
  );
}
