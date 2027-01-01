import { type ReactNode, useEffect, useId, useRef } from "react";

/** Ventana que ocupa la aplicación hasta que se contesta. */
export function Modal({
  title,
  onCancel,
  children,
}: {
  title: string;
  /** Esc. */
  onCancel: () => void;
  children: ReactNode;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const heading = useId();
  const cancel = useRef(onCancel);
  cancel.current = onCancel;
  useEffect(() => {
    if (!dialog.current?.open) dialog.current?.showModal();
    // WebView2 solo deja impedir el primer Esc con `cancel`: el segundo cerraría
    // la ventana con la importación en marcha. Se escucha fuera de ella porque
    // pierde el foco si se desactiva el botón que lo tenía.
    const onKeyDown = (event: KeyboardEvent) => {
      const top = [...document.querySelectorAll("dialog[open]")].at(-1);
      if (event.key !== "Escape" || top !== dialog.current) return;
      event.preventDefault();
      // Al contestar se desmonta, y el editor haría algo más con la misma tecla.
      event.stopPropagation();
      if (!event.repeat) cancel.current();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, []);
  return (
    <dialog
      ref={dialog}
      aria-labelledby={heading}
      onCancel={(event) => {
        event.preventDefault();
        onCancel();
      }}
      // Solo se cierra al desmontarla.
      onClose={() => dialog.current?.showModal()}
    >
      <h2 id={heading}>{title}</h2>
      {children}
    </dialog>
  );
}
