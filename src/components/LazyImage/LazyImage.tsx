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
    priorityFromEntry,
    queueImage
} from "../../services/imagesScheduler";
import { pageAbortController } from "../../App";
import { commands } from "../../bindings";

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
        abort = new AbortController();
        if (visibleEntry.isIntersecting) {
            // Try to use cached version immediately if visible or else it will cause some stutters
            const result = await commands.cachedDownloadImage(source);
            setCurrentSrc(result.status === "ok" ? result.data : source);
            setLoaded(true);
            return;
        }
        try {
            const priority = priorityFromEntry(visibleEntry);
            // Do not prefetch images from the entire game list while the user
            // is navigating. They will be requested when they approach the
            // viewport, keeping route transitions responsive.
            if (priority > 500) return;
            const mergedSignal = mergeAbortSignals(abort.signal, pageAbortController.signal);

            const result = await queueImage(
                source,
                priority,
                mergedSignal.signal,
            );
            mergedSignal.cleanup();

            if (result.status === "ok") {
                setCurrentSrc(result.data);
            } else {
                setCurrentSrc(source);
            }
        } catch (err) {
            if (err instanceof DOMException && err.name === "AbortError") {
                return;
            }
            if (!abort.signal.aborted) {
                setCurrentSrc(source);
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
                    onLoad={() => setLoaded(true)}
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
