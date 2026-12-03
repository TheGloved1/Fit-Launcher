import {
    createSignal,
    createEffect,
    Show,
    onCleanup,
    onSettled
} from "solid-js";
import type { JSX } from "@solidjs/web";
import {
    observeVisibility,
    queueImage
} from "../../services/imagesScheduler";
import { pageAbortController } from "../../App";
import { logDebug } from "../../helpers/debug";

interface LazyImageProps {
    src: string;
    alt?: string;
    class?: string;
    style?: string | JSX.CSSProperties;
    objectFit?: "cover" | "contain" | "fill";
}

export default function LazyImage(props: LazyImageProps) {
    const [entry, setEntry] = createSignal<IntersectionObserverEntry | null>(null);
    const [loaded, setLoaded] = createSignal(false);
    const [currentSrc, setCurrentSrc] = createSignal<string>();

    let el!: HTMLDivElement;
    let abort = new AbortController();
    let unobserve: (() => void) | undefined;
    let loadedSource: string | undefined;
    let sourceAssignedAt = 0;

    const assignSource = (source: string) => {
        sourceAssignedAt = performance.now();
        setCurrentSrc(source);
    };

    onSettled(() => {
        unobserve = observeVisibility(el, (e) => {
            setEntry(e);
        });
    });

    createEffect(
      () => ({
        entry: entry(),
        loaded: loaded(),
        source: props.src,
      }),
      ({ entry: visibleEntry, loaded: isLoaded, source }) => {
        void (async () => {
        if (!visibleEntry) return;
        if (isLoaded && source === loadedSource) return;

        loadedSource = source;

        abort.abort();
        const requestController = new AbortController();
        abort = requestController;
        // Only fetch images that are actually visible. The previous behavior
        // prefetched every observed card, which created dozens of Tauri IPC
        // calls while navigating and could stall the webview.
        if (!visibleEntry.isIntersecting) return;
        try {
            const priority = 0;
            const mergedSignal = mergeAbortSignals(requestController.signal, pageAbortController.signal);
            try {
                const result = await queueImage(
                    source,
                    priority,
                    mergedSignal.signal,
                );

                // Check the controller captured for this request. The shared
                // `abort` variable may already point at a newer image.
                if (requestController.signal.aborted) return;

                if (result.status === "ok") {
                    assignSource(result.data);
                } else {
                    assignSource(source);
                }
            } finally {
                mergedSignal.cleanup();
            }
        } catch (err) {
            if (err instanceof DOMException && err.name === "AbortError") {
                return;
            }
            if (!requestController.signal.aborted) {
                assignSource(source);
            }
            console.error("Error setting src: ", err)
        }
        })();
      },
    );

    onCleanup(() => {
        abort.abort();
        unobserve?.();
    });

    const objectFitClass = () =>
        props.objectFit === "contain"
            ? "object-contain"
            : props.objectFit === "fill"
                ? "object-fill"
                : "object-cover";

    return (
        <div ref={el} class={`relative ${props.class ?? ""}`} style={props.style}>
            <Show when={!loaded()}>
                <div class="absolute inset-0 bg-secondary-20/40" />
            </Show>

            <Show when={currentSrc()}>
                <img
                    src={currentSrc()!}
                    alt={props.alt ?? ""}
                    class={`w-full h-full ${objectFitClass()}`}
                    onLoad={(event) => {
                        setLoaded(true);
                        const image = event.currentTarget;
                        const assignedAt = sourceAssignedAt;
                        const dataUriChars = image.currentSrc.startsWith("data:")
                            ? image.currentSrc.length
                            : 0;
                        const naturalHeight = image.naturalHeight;
                        const naturalWidth = image.naturalWidth;
                        const decodeStartedAt = performance.now();

                        void image.decode().catch(() => undefined).then(() => {
                            const decodeMs = Math.round(performance.now() - decodeStartedAt);
                            const loadMs = assignedAt > 0
                                ? Math.round(performance.now() - assignedAt)
                                : undefined;
                            if (
                                decodeMs >= 50
                                || dataUriChars >= 1_000_000
                                || naturalHeight * naturalWidth >= 2_000_000
                            ) {
                                logDebug("lazy-image", "large or slow image decoded", {
                                    dataUriChars,
                                    decodeMs,
                                    loadMs,
                                    naturalHeight,
                                    naturalWidth,
                                });
                            }
                        });
                    }}
                    onError={() => setLoaded(true)}
                    decoding="async"
                />
            </Show>
        </div>
    );
}

function mergeAbortSignals(...signals: AbortSignal[]) {
    const ctrl = new AbortController();
    const listeners = signals.map(sig => {
        const fn = () => ctrl.abort();
        sig.addEventListener("abort", fn);
        return () => sig.removeEventListener("abort", fn);
    });
    if (signals.some(s => s.aborted)) ctrl.abort();
    return {
        signal: ctrl.signal,
        cleanup: () => listeners.forEach(remove => remove()),
    };
}
