import { logDebug, logWarning } from "../helpers/debug";
import { getImageQueueStats } from "./imagesScheduler";

type PerformanceWithMemory = Performance & {
  memory?: {
    usedJSHeapSize: number;
    totalJSHeapSize: number;
    jsHeapSizeLimit: number;
  };
};

let monitorStarted = false;

/**
 * Records low-volume renderer diagnostics in the native session log. This is
 * intentionally timer-based and throttled: the monitor must remain useful
 * even while the renderer is under load without becoming another source of
 * IPC pressure.
 */
export function startClientPerformanceLogging(): () => void {
  if (monitorStarted) return () => undefined;
  monitorStarted = true;

  const startedAt = performance.now();
  let lastTick = startedAt;
  let lastHeartbeat = startedAt;

  logDebug("client-performance", "monitor started", {
    userAgent: navigator.userAgent,
    visibility: document.visibilityState,
  });

  const timer = window.setInterval(() => {
    const now = performance.now();
    const elapsed = now - lastTick;
    const eventLoopLagMs = Math.max(0, Math.round(elapsed - 1000));
    lastTick = now;

    const queue = getImageQueueStats();
    const memory = (performance as PerformanceWithMemory).memory;
    const details: Record<string, unknown> = {
      eventLoopLagMs,
      imageQueue: queue,
      uptimeMs: Math.round(now - startedAt),
    };

    if (memory) {
      details.heapUsedMb = Math.round(memory.usedJSHeapSize / 1024 / 1024);
      details.heapTotalMb = Math.round(memory.totalJSHeapSize / 1024 / 1024);
      details.heapLimitMb = Math.round(memory.jsHeapSizeLimit / 1024 / 1024);
    }

    if (eventLoopLagMs >= 100) {
      logWarning("client-performance", "event loop lag detected", details);
    } else if (now - lastHeartbeat >= 10_000) {
      lastHeartbeat = now;
      logDebug("client-performance", "heartbeat", details);
    }
  }, 1000);

  let longTaskObserver: PerformanceObserver | undefined;
  if ("PerformanceObserver" in window) {
    try {
      longTaskObserver = new PerformanceObserver((list) => {
        const entries = list.getEntries();
        const longest = entries.reduce((max, entry) => Math.max(max, entry.duration), 0);
        if (longest >= 50) {
          logWarning("client-performance", "long task detected", {
            count: entries.length,
            imageQueue: getImageQueueStats(),
            longestMs: Math.round(longest),
          });
        }
      });
      longTaskObserver.observe({ buffered: true, type: "longtask" });
    } catch {
      // WebKit builds may not expose the longtask entry type.
    }
  }

  return () => {
    window.clearInterval(timer);
    longTaskObserver?.disconnect();
    monitorStarted = false;
    logDebug("client-performance", "monitor stopped");
  };
}
