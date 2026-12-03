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
const WARNING_SUMMARY_INTERVAL_MS = 15_000;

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
  let lastAnimationFrame = startedAt;
  let lagWindowStarted = startedAt;
  let lagCount = 0;
  let maxLagMs = 0;
  let frameWindowStarted = startedAt;
  let frameGapCount = 0;
  let maxFrameGapMs = 0;
  let longTaskWindowStarted = startedAt;
  let longTaskCount = 0;
  let maxLongTaskMs = 0;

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
      lagCount += 1;
      maxLagMs = Math.max(maxLagMs, eventLoopLagMs);
    }
    if (now - lagWindowStarted >= WARNING_SUMMARY_INTERVAL_MS) {
      if (lagCount > 0) {
        logWarning("client-performance", "event loop lag summary", {
          ...details,
          maxLagMs,
          occurrences: lagCount,
          windowMs: Math.round(now - lagWindowStarted),
        });
      }
      lagWindowStarted = now;
      lagCount = 0;
      maxLagMs = 0;
    }

    if (now - lastHeartbeat >= 10_000) {
      lastHeartbeat = now;
      logDebug("client-performance", "heartbeat", details);
    }
  }, 1000);

  let animationFrame = 0;
  const observeFrame = (now: number) => {
    const frameGapMs = Math.max(0, Math.round(now - lastAnimationFrame));
    lastAnimationFrame = now;

    if (document.visibilityState === "visible" && frameGapMs >= 100) {
      frameGapCount += 1;
      maxFrameGapMs = Math.max(maxFrameGapMs, frameGapMs);
    }
    if (now - frameWindowStarted >= WARNING_SUMMARY_INTERVAL_MS) {
      if (frameGapCount > 0) {
        logWarning("client-performance", "animation frame gap summary", {
          imageQueue: getImageQueueStats(),
          maxFrameGapMs,
          occurrences: frameGapCount,
          path: `${location.pathname}${location.search}`,
          uptimeMs: Math.round(now - startedAt),
          windowMs: Math.round(now - frameWindowStarted),
        });
      }
      frameWindowStarted = now;
      frameGapCount = 0;
      maxFrameGapMs = 0;
    }

    animationFrame = requestAnimationFrame(observeFrame);
  };
  animationFrame = requestAnimationFrame(observeFrame);

  const resetFrameClock = () => {
    lastAnimationFrame = performance.now();
  };
  document.addEventListener("visibilitychange", resetFrameClock);

  let longTaskObserver: PerformanceObserver | undefined;
  if ("PerformanceObserver" in window) {
    try {
      longTaskObserver = new PerformanceObserver((list) => {
        const entries = list.getEntries();
        const longest = entries.reduce((max, entry) => Math.max(max, entry.duration), 0);
        if (longest >= 50) {
          longTaskCount += entries.length;
          maxLongTaskMs = Math.max(maxLongTaskMs, longest);
        }
        const now = performance.now();
        if (now - longTaskWindowStarted >= WARNING_SUMMARY_INTERVAL_MS) {
          if (longTaskCount > 0) {
            logWarning("client-performance", "long task summary", {
              count: longTaskCount,
              imageQueue: getImageQueueStats(),
              longestMs: Math.round(maxLongTaskMs),
              windowMs: Math.round(now - longTaskWindowStarted),
            });
          }
          longTaskWindowStarted = now;
          longTaskCount = 0;
          maxLongTaskMs = 0;
        }
      });
      longTaskObserver.observe({ buffered: true, type: "longtask" });
    } catch {
      // WebKit builds may not expose the longtask entry type.
    }
  }

  return () => {
    window.clearInterval(timer);
    cancelAnimationFrame(animationFrame);
    document.removeEventListener("visibilitychange", resetFrameClock);
    longTaskObserver?.disconnect();
    monitorStarted = false;
    logDebug("client-performance", "monitor stopped");
  };
}
