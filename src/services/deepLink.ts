import { getCurrent, onOpenUrl } from "@tauri-apps/plugin-deep-link";
import { commands } from "../bindings";

type RouteHistory = { push: (path: string) => void };

function routeParts(value: string): string[] {
  try {
    const url = new URL(value);
    if (url.protocol !== "fitlauncher:") return [];
    return [url.hostname, ...url.pathname.split("/").filter(Boolean)].map((part) => decodeURIComponent(part));
  } catch {
    return [];
  }
}

export async function handleDeepLinks(urls: string[], history: RouteHistory): Promise<void> {
  for (const url of urls) {
    const [action, value] = routeParts(url);
    if (action === "launch" && value) {
      const result = await commands.launchGameById(value);
      if (result.status === "error") {
        console.error("Deep-link launch failed:", result.error);
      }
      history.push("/library");
    } else if (action === "open" && value === "library") {
      history.push("/library");
    } else if (action === "open" && value === "settings" && routeParts(url)[2] === "runtime") {
      history.push("/settings");
    } else {
      console.warn("Ignoring unsupported Fit Launcher deep link:", url);
    }
  }
}

export async function registerDeepLinkHandling(history: RouteHistory): Promise<() => void> {
  const current = await getCurrent();
  if (current?.length) await handleDeepLinks(current, history);
  return await onOpenUrl((urls) => {
    void handleDeepLinks(urls, history);
  });
}
