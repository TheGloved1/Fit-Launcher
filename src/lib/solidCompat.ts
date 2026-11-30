import { createEffect, createSignal, onCleanup, onSettled } from "solid-js";

/** Run async initialization after Solid has settled without returning its
 * Promise to Solid 2, which only accepts synchronous cleanup functions. */
export function onSettledAsync(callback: () => Promise<void | (() => void)>): void {
  onSettled(() => { void callback().then(() => undefined); });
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
  const run = async (input?: S) => {
    const currentRequest = ++requestId;
    setLoading(true);
    setError(undefined);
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
  return [resource, { refetch: () => run() }];
}
