import { useEffect, useRef } from "react";

export interface Question {
  title: string;
  message: string;
  /** Acción que pierde algo. */
  confirm: string;
  cancel: string;
}

/** Pregunta antes de perder algo. Esc y el foco inicial son la opción segura. */
export function Dialog({
  question,
  onAnswer,
}: {
  question: Question;
  onAnswer: (confirmed: boolean) => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const safe = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
    // `showModal` enfoca el primer botón, que es el que pierde algo.
    safe.current?.focus();
  }, []);
  return (
    <dialog
      ref={dialog}
      aria-labelledby="question"
      onCancel={(event) => {
        event.preventDefault();
        onAnswer(false);
      }}
    >
      <h2 id="question">{question.title}</h2>
      <p>{question.message}</p>
      <div className="answers">
        <button type="button" className="button" onClick={() => onAnswer(true)}>
          {question.confirm}
        </button>
        <button type="button" className="button primary" ref={safe} onClick={() => onAnswer(false)}>
          {question.cancel}
        </button>
      </div>
    </dialog>
  );
}
