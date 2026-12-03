import { logDebug } from "../helpers/debug";

type ActiveNavigation = {
  id: number;
  path: string;
  source: string;
  startedAt: number;
};

let nextNavigationId = 0;
let activeNavigation: ActiveNavigation | undefined;

export function navigateToGame(
  source: string,
  path: string,
  navigate: () => void,
): void {
  const transition: ActiveNavigation = {
    id: ++nextNavigationId,
    path,
    source,
    startedAt: performance.now(),
  };
  activeNavigation = transition;

  logDebug("game-navigation", "click handler started", {
    path,
    source,
    transitionId: transition.id,
  });

  navigate();

  logDebug("game-navigation", "navigate returned", {
    elapsedMs: Math.round(performance.now() - transition.startedAt),
    path,
    transitionId: transition.id,
  });
}

export function markGameNavigation(
  stage: string,
  details: Record<string, unknown> = {},
): void {
  const transition = activeNavigation;
  if (!transition) return;

  logDebug("game-navigation", stage, {
    ...details,
    elapsedMs: Math.round(performance.now() - transition.startedAt),
    path: transition.path,
    source: transition.source,
    transitionId: transition.id,
  });

  if (stage === "details first paint") activeNavigation = undefined;
}
