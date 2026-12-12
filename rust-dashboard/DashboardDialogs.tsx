import { createContext, useContext, useId, useRef, useState, type ReactNode } from "react";
import { alertDialog, alertDialogActions } from "@reddb-io/design-system/base/recipes";
import { Button, Dialog, FieldLabel, SectionTitle, TextInput } from "./components";

type DialogRequest =
  { kind: "confirm"; message: string } | { kind: "prompt"; message: string; initialValue: string };

interface DialogActions {
  askConfirmation: (message: string) => Promise<boolean>;
  requestText: (message: string, initialValue: string) => Promise<string | null>;
}

const DialogContext = createContext<DialogActions | null>(null);

export function useDashboardDialogs() {
  const actions = useContext(DialogContext);
  if (!actions) throw new Error("DashboardDialogs is required");
  return actions;
}

export function DashboardDialogs({ children }: { children: ReactNode }) {
  const [request, setRequest] = useState<DialogRequest | null>(null);
  const pending = useRef<((value: string | boolean | null) => void) | null>(null);
  const titleId = useId();
  const fieldId = useId();

  function ask(dialog: DialogRequest): Promise<string | boolean | null> {
    if (pending.current) return Promise.resolve(null);
    return new Promise((resolve) => {
      pending.current = resolve;
      setRequest(dialog);
    });
  }

  function finish(value: string | boolean | null) {
    const resolve = pending.current;
    pending.current = null;
    setRequest(null);
    resolve?.(value);
  }

  const actions: DialogActions = {
    async askConfirmation(message) {
      return (await ask({ kind: "confirm", message })) === true;
    },
    async requestText(message, initialValue) {
      const value = await ask({ kind: "prompt", message, initialValue });
      return typeof value === "string" ? value : null;
    },
  };

  return (
    <DialogContext.Provider value={actions}>
      {children}
      {request?.kind === "confirm" && (
        <Dialog
          role="alertdialog"
          aria-labelledby={titleId}
          className={alertDialog()}
          onDismiss={() => finish(false)}
        >
          <SectionTitle id={titleId}>{request.message}</SectionTitle>
          <div className={alertDialogActions()}>
            <Button variant="secondary" autoFocus onClick={() => finish(false)}>
              Cancel
            </Button>
            <Button variant="danger" onClick={() => finish(true)}>
              Confirm
            </Button>
          </div>
        </Dialog>
      )}
      {request?.kind === "prompt" && (
        <Dialog aria-labelledby={titleId} onDismiss={() => finish(null)}>
          <SectionTitle id={titleId}>{request.message}</SectionTitle>
          <form
            onSubmit={(event) => {
              event.preventDefault();
              const name = new FormData(event.currentTarget).get("name");
              finish(typeof name === "string" ? name : null);
            }}
          >
            <div className="mt-[var(--reddb-spatial-gap-lg)] grid gap-[var(--reddb-spatial-gap-sm)]">
              <FieldLabel htmlFor={fieldId}>Name</FieldLabel>
              <TextInput id={fieldId} name="name" autoFocus defaultValue={request.initialValue} />
            </div>
            <div className={alertDialogActions()}>
              <Button variant="secondary" onClick={() => finish(null)}>
                Cancel
              </Button>
              <Button type="submit">Save</Button>
            </div>
          </form>
        </Dialog>
      )}
    </DialogContext.Provider>
  );
}
