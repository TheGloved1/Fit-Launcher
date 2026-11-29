import { For, createContext, createSignal, useContext } from "solid-js";

type ToastType = "default" | "success" | "error" | "warning" | "info";
type Toast = { id: number; content: string; type: ToastType };
type ToastContextValue = { notify: (content: string, options?: { type?: ToastType; role?: string; duration?: number }) => void };

const ToastContext = createContext<ToastContextValue>();

export function ToastProvider(props: { children: unknown; limit?: number }) {
  const [toasts, setToasts] = createSignal<Toast[]>([]);
  let nextId = 0;

  const notify = (content: string, options?: { type?: ToastType }) => {
    const toast = { id: nextId++, content, type: options?.type ?? "default" };
    setToasts((current) => [...current, toast].slice(-(props.limit ?? 3)));
    setTimeout(() => setToasts((current) => current.filter((item) => item.id !== toast.id)), 5000);
  };

  return (
    <ToastContext value={{ notify }}>
      {props.children}
      <Toaster toasts={toasts()} />
    </ToastContext>
  );
}

export function useToast() {
  const context = useContext(ToastContext);
  if (!context) throw new Error("useToast must be used within ToastProvider");
  return context;
}

function Toaster(props: { toasts: Toast[] }) {
  return (
    <div class="sn-toaster" role="status" aria-live="polite">
      <For each={props.toasts}>
        {(toast) => <div class={`sn-toast sn-type-${toast.type}`}>{toast.content}</div>}
      </For>
    </div>
  );
}
