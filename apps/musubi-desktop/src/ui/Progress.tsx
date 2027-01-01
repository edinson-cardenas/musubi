import type { ReactNode } from "react";
import type { DetectStep, ImportStep, InstallStep } from "../generated/types";
import { STAGES } from "../lib/detector";
import type { Progress } from "../lib/work";
import { Modal } from "./Modal";
import { plural } from "./PageList";

/** Por dónde va un trabajo largo. Solo se puede cancelar. */
function WorkProgress({
  title,
  label,
  step: { settled, total, cancelling },
  status,
  children,
  onCancel,
}: {
  title: string;
  /** Qué cuenta la barra. */
  label: string;
  step: Progress<{ settled: number; total: number }>;
  status: string;
  children: ReactNode;
  onCancel: () => void;
}) {
  const counted = total > 0;
  return (
    <Modal title={title} onCancel={onCancel}>
      <div className="working">
        <progress
          aria-label={label}
          max={counted ? total : undefined}
          value={counted ? settled : undefined}
        />
        <p role="status">{status}</p>
        {children}
        <div className="answers">
          <button type="button" className="button" disabled={cancelling} onClick={onCancel}>
            Cancelar
          </button>
        </div>
      </div>
    </Modal>
  );
}

export function ImportProgress({
  progress,
  onCancel,
}: {
  progress: Progress<ImportStep>;
  onCancel: () => void;
}) {
  const { settled, total, cancelling } = progress;
  return (
    <WorkProgress
      title="Importando las páginas"
      label="Páginas importadas"
      step={progress}
      status={
        cancelling
          ? "Terminando la página en curso…"
          : total > 0
            ? `${settled} de ${plural(total, "página", "páginas")}`
            : "Comprobando la carpeta…"
      }
      onCancel={onCancel}
    >
      <p>Si cancelas, lo importado se conserva y puedes completarlo otro día.</p>
    </WorkProgress>
  );
}

export function InstallProgress({
  progress,
  onCancel,
}: {
  progress: Progress<InstallStep>;
  onCancel: () => void;
}) {
  const { settled, total, cancelling } = progress;
  return (
    <WorkProgress
      title="Instalando los modelos"
      label="Megabytes descargados"
      step={progress}
      status={
        cancelling
          ? "Parando la descarga…"
          : total > 0
            ? `${settled} de ${total} MB`
            : "Comprobando lo que ya está instalado…"
      }
      onCancel={onCancel}
    >
      <p>Si cancelas, los modelos que ya estén completos se conservan.</p>
    </WorkProgress>
  );
}

export function DetectProgress({
  progress,
  onCancel,
}: {
  progress: Progress<DetectStep>;
  onCancel: () => void;
}) {
  const { settled, total, cancelling } = progress;
  const index = STAGES.findIndex(({ stage }) => stage === progress.stage);
  const { label } = STAGES[index]!;
  return (
    <WorkProgress
      title="Detectando"
      label={label}
      step={progress}
      status={
        cancelling
          ? "Terminando lo que está en curso…"
          : `${label}${total > 0 ? `: ${settled} de ${total}` : "…"}`
      }
      onCancel={onCancel}
    >
      <p>
        Paso {index + 1} de {STAGES.length}. Si cancelas, lo que ya esté hecho se conserva y puedes
        seguir otro día.
      </p>
    </WorkProgress>
  );
}
