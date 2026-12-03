import { createEffect, createSignal, onCleanup, onSettled } from "solid-js";

/** Run async initialization after Solid has settled without returning its
 * Promise to Solid 2, which only accepts synchronous cleanup functions. */
export function onSettledAsync(callback: () => Promise<void | (() => void)>): void {
  onSettled(() => {
    let disposed = false;
    let cleanup: (() => void) | undefined;
    const runCleanup = (candidate: void | (() => void)) => {
      if (typeof candidate !== "function") return;
      try {
        candidate();
      } catch (error) {
        console.error("Async settled cleanup failed", error);
      }
    };

    // Start on a microtask so synchronous callback failures are handled by
    // the same path as rejected promises. Most importantly, do not return
    // this promise from the onSettled callback: Solid 2 treats any returned
    // value as a cleanup and only accepts a function or undefined.
    void Promise.resolve()
      .then(callback)
      .then((result) => {
        if (result !== undefined && typeof result !== "function") {
          throw new TypeError("onSettledAsync callback must resolve to a cleanup function or undefined");
        }
        if (disposed) runCleanup(result);
        else cleanup = result ?? undefined;
      })
      .catch((error) => {
        console.error("Async settled callback failed", error);
      });

    // Solid 2 requires cleanup to be returned from onSettled rather than
    // registered from inside its callback.
    return () => {
      disposed = true;
      runCleanup(cleanup);
      cleanup = undefined;
    };
  });
}

type Resource<T> = (() => T | undefined) & {
  loading: () => boolean;
  error: () => unknown;
};

export function createResource<T, S = T>(
  sourceOrFetcher: (() => S | Promise<S>) | (() => Promise<T>),
  maybeFetcher?: (source: S) => Promise<T> | T,
): [Resource<T>, { refetch: () => Promise<void> }] {
  const [value, setValue] = createSignal<T>();
  // A resource is pending until its first fetch settles. Starting at false
  // briefly rendered not-found states before the first effect had a chance to
  // call run(), which was especially visible during route transitions.
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<unknown>();
  const source = maybeFetcher ? sourceOrFetcher as () => S | Promise<S> : () => undefined;
  let requestId = 0;
  let disposed = false;
  let latestInput: S | undefined;
  const run = async (input?: S) => {
    const currentRequest = ++requestId;
    latestInput = input;
    setLoading(true);
    setError(undefined);
    setValue(undefined);
    try {
      const next = await (maybeFetcher
        ? maybeFetcher(input as S)
        : (sourceOrFetcher as () => Promise<T>)());
      if (!disposed && currentRequest === requestId) setValue(() => next as T);
    } catch (nextError) {
      if (!disposed && currentRequest === requestId) setError(nextError);
    } finally {
      if (!disposed && currentRequest === requestId) setLoading(false);
    }
  };

  // Resource state writes belong in Solid 2's user-effect phase. This also
  // runs once after mount and reruns whenever a source accessor changes.
  createEffect(
    () => source(),
    (input) => { void run(input as S); },
  );
  onCleanup(() => {
    disposed = true;
    requestId += 1;
  });

  const resource = (() => value()) as Resource<T>;
  resource.loading = loading;
  resource.error = error;
  return [resource, { refetch: () => run(latestInput) }];
}
