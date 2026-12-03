import { createRoot, createStore } from "solid-js";
import { DM } from "../api/manager/api";
import type { Job } from "../bindings";

type MutableNode = Record<string, unknown> | unknown[];

const isMutableNode = (value: unknown): value is MutableNode =>
  value !== null && typeof value === "object";

// Download jobs are serde-generated data trees. Patch those trees through the
// store draft instead of adopting fresh containers from each backend event.
// This preserves every mounted reader until the exact leaf it reads changes.
const mergeStoreNode = (target: MutableNode, incoming: MutableNode): void => {
  if (Array.isArray(target) && Array.isArray(incoming)) {
    for (let index = 0; index < incoming.length; index += 1) {
      const current = target[index];
      const next = incoming[index];

      if (
        isMutableNode(current) &&
        isMutableNode(next) &&
        Array.isArray(current) === Array.isArray(next)
      ) {
        mergeStoreNode(current, next);
      } else if (current !== next) {
        target[index] = next;
      }
    }

    if (target.length !== incoming.length) {
      target.length = incoming.length;
    }
    return;
  }

  if (Array.isArray(target) || Array.isArray(incoming)) return;

  for (const key of Object.keys(incoming)) {
    const current = target[key];
    const next = incoming[key];

    if (
      isMutableNode(current) &&
      isMutableNode(next) &&
      Array.isArray(current) === Array.isArray(next)
    ) {
      mergeStoreNode(current, next);
    } else if (current !== next) {
      target[key] = next;
    }
  }

  for (const key of Object.keys(target)) {
    if (!(key in incoming)) delete target[key];
  }
};

export const createDownloadsStore = () => {
  // Seed the store synchronously. Calling its setter while createRoot is
  // constructing this module-level store is an owned-scope write in Solid 2.
  const initialJobs = DM.getAll();
  const jobsMap = new Map(initialJobs.map((job) => [job.id, job]));
  const [state, setState] = createStore<{ jobs: Job[] }>({
    jobs: initialJobs,
  });

  const syncJobsIntoStore = (store: { jobs: Job[] }) => {
    const incomingJobs = Array.from(jobsMap.values());
    const incomingIds = new Set(incomingJobs.map((job) => job.id));

    for (let index = store.jobs.length - 1; index >= 0; index -= 1) {
      if (!incomingIds.has(store.jobs[index].id)) {
        store.jobs.splice(index, 1);
      }
    }

    for (let index = 0; index < incomingJobs.length; index += 1) {
      const incoming = incomingJobs[index];
      const existingIndex = store.jobs.findIndex(
        (job, candidateIndex) => candidateIndex >= index && job.id === incoming.id
      );

      if (existingIndex === -1) {
        store.jobs.splice(index, 0, incoming);
        continue;
      }

      if (existingIndex !== index) {
        const [existing] = store.jobs.splice(existingIndex, 1);
        store.jobs.splice(index, 0, existing);
      }

      mergeStoreNode(
        store.jobs[index] as unknown as MutableNode,
        incoming as unknown as MutableNode
      );
    }
  };

  const syncState = (updatedJobs: Job[]) => {
    let changed = false;
    for (const job of updatedJobs) {
      const existing = jobsMap.get(job.id);
      if (existing) {
        const reconciled = job;
        if (reconciled !== existing) {
          jobsMap.set(job.id, reconciled);
          changed = true;
        }
      } else {
        jobsMap.set(job.id, job);
        changed = true;
      }
    }
    if (changed) {
      setState(syncJobsIntoStore);
    }
  };

  const unsubscribes: (() => void)[] = [];

  unsubscribes.push(
    DM.onUpdated((job) => {
      syncState([job]);
    })
  );

  unsubscribes.push(
    DM.onCompleted((job) => {
      syncState([job]);
    })
  );

  unsubscribes.push(
    DM.onRemoved((id) => {
      if (jobsMap.delete(id)) {
        setState(syncJobsIntoStore);
      }
    })
  );

  return {
    dispose: () => {
      unsubscribes.forEach((fn) => fn());
      jobsMap.clear();
    },
    getJob: (id: string) => jobsMap.get(id),
    jobs: () => state.jobs,
  };
};

let disposeDownloadsRoot: (() => void) | undefined;

export const DownloadsStore = createRoot((dispose) => {
  disposeDownloadsRoot = dispose;
  return createDownloadsStore();
});

// Module-level roots outlive route components. Dispose their subscriptions
// explicitly during Vite replacement so old progress callbacks cannot remain
// registered alongside the new store implementation.
if (import.meta.hot) {
  import.meta.hot.dispose(() => {
    DownloadsStore.dispose();
    disposeDownloadsRoot?.();
  });
}

