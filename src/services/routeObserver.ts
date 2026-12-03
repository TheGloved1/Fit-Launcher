import { routeHistory, setRouteHistory } from "../stores/routeStore";
import { MemoryHistoryWrapper } from "../types/router";
import { logDebug } from "../helpers/debug";
import { markGameNavigation } from "./gameNavigation";

const MAX_ROUTER_HISTORY = 50;

export function initRouteObserver(history: MemoryHistoryWrapper) {
  history.listen((path) => {
    logDebug("router", "route changed", { path });
    if (path.includes("/game/")) {
      markGameNavigation("route changed", { route: path });
    }

    // Keep a valid page for the detail-page Back button. The previous code
    // wrote `undefined` before the first non-game route had been recorded;
    // navigating to that value resolved relative to `/game/` as
    // `/game/undefined`.
    const previousRoute = routeHistory.at(-1) ?? "/";
    localStorage.setItem(
      "latestGlobalHref",
      previousRoute,
    );

    if (!path.includes("/game/")) {
      setRouteHistory((prev) => {
        const next = [...prev, path];
        return next.length > MAX_ROUTER_HISTORY
          ? next.slice(-MAX_ROUTER_HISTORY)
          : next;
      });
    }
  });
}
