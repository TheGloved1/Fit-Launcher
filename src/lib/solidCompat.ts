import { createRenderEffect, createSignal } from "solid-js";

type Resource<T> = (() => T | undefined) & {
  loading: () => boolean;
  error: () => unknown;
};

export function createResource<T, S = T>(
  sourceOrFetcher: (() => S | Promise<S>) | (() => Promise<T>),
  maybeFetcher?: (source: S) => Promise<T> | T,
): [Resource<T>, { refetch: () => Promise<void> }] {
  const [value, setValue] = createSignal<T>();
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<unknown>();
  const source = maybeFetcher ? sourceOrFetcher as () => S | Promise<S> : () => undefined;
  const fetcher = maybeFetcher ?? (sourceOrFetcher as () => Promise<T>);

  const run = async (input?: S) => {
    setLoading(true);
    setError(undefined);
    try {
      const next = await (maybeFetcher
        ? maybeFetcher(input as S)
        : (sourceOrFetcher as () => Promise<T>)());
      setValue(() => next as T);
    } catch (nextError) {
      setError(nextError);
    } finally {
      setLoading(false);
    }
  };

  // createEffect is deferred until a signal changes in Solid 2. Resources
  // must fetch once during component creation, so use the render-phase effect
  // for the initial request and for subsequent route changes.
  createRenderEffect(
    () => source(),
    (input) => { void run(input as S); },
  );

  const resource = (() => value()) as Resource<T>;
  resource.loading = loading;
  resource.error = error;
  return [resource, { refetch: () => run() }];
}
