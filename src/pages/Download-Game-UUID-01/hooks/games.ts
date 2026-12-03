import {
  Accessor,
  createEffect,
  createMemo,
  createSignal,
} from "solid-js";
import { createResource } from "../../../lib/solidCompat";
import { LibraryApi } from "../../../api/library/api";
import { GamesCacheApi } from "../../../api/cache/api";
import { listen } from "@tauri-apps/api/event";
import { commands, DownloadedGame } from "../../../bindings";
import * as Debrid from "../../../api/debrid/api";
import { useToast } from "../../../components/Notifications/Notifications";
import {
  extractCompany,
  extractLanguage,
  formatBytesToSize,
  parseGameSize,
} from "../../../helpers/gameFilters";
import { GameDetails } from "../../../types/game";
import { logDebug, logError, logWarning } from "../../../helpers/debug";

const library = new LibraryApi();
const cache = new GamesCacheApi();

const GAME_REQUEST_TIMEOUT_MS = 30_000;

async function withTimeout<T>(promise: Promise<T>, timeoutMs: number): Promise<T> {
  let timeoutId: ReturnType<typeof setTimeout> | undefined;

  try {
    return await Promise.race([
      promise,
      new Promise<T>((_, reject) => {
        timeoutId = setTimeout(
          () => reject(new Error(`Game request timed out after ${timeoutMs / 1000} seconds`)),
          timeoutMs,
        );
      }),
    ]);
  } finally {
    if (timeoutId !== undefined) clearTimeout(timeoutId);
  }
}

export const useGameResource = (href: () => string) => {
  const fetcher = async (gameHref: string) => {
    const startedAt = performance.now();
    logDebug("game-detail", "resource fetch started", { href: gameHref });
    if (!gameHref) {
      logWarning("game-detail", "resource fetch skipped because href is empty");
      return null;
    }

    // Read the database first so a slow or unavailable source site cannot hold
    // the entire detail page behind an uncapped network request.
    const cacheLookupStartedAt = performance.now();
    const cached = await withTimeout(
      commands.getSingularGameLocal(gameHref),
      GAME_REQUEST_TIMEOUT_MS,
    );
    logDebug("game-detail", "local cache lookup completed", {
      elapsedMs: Math.round(performance.now() - cacheLookupStartedAt),
      href: gameHref,
      status: cached.status,
    });
    if (cached.status === "ok") {
      logDebug("game-detail", "local cache returned game", {
        href: gameHref,
        title: cached.data.title,
        totalElapsedMs: Math.round(performance.now() - startedAt),
      });
      void withTimeout(cache.getSingularGameInfo(gameHref), GAME_REQUEST_TIMEOUT_MS)
        .then(() => logDebug("game-detail", "background refresh completed", {
          elapsedMs: Math.round(performance.now() - startedAt),
          href: gameHref,
        }))
        .catch((error) => {
          logWarning("game-detail", "background refresh failed", { error: String(error), href: gameHref });
        });
      return library.gameToDownloadedGame(cached.data);
    }

    logDebug("game-detail", "local cache miss; requesting scraper refresh", { error: cached.error, href: gameHref });

    try {
      const refreshStartedAt = performance.now();
      await withTimeout(cache.getSingularGameInfo(gameHref), GAME_REQUEST_TIMEOUT_MS);
      logDebug("game-detail", "scraper refresh completed", {
        elapsedMs: Math.round(performance.now() - refreshStartedAt),
        href: gameHref,
      });
    } catch (error) {
      logError("game-detail", "scraper refresh failed", { error: String(error), href: gameHref });
      return null;
    }

    const refreshed = await withTimeout(
      commands.getSingularGameLocal(gameHref),
      GAME_REQUEST_TIMEOUT_MS,
    );
    logDebug("game-detail", "local cache read after refresh", {
      href: gameHref,
      status: refreshed.status,
      totalElapsedMs: Math.round(performance.now() - startedAt),
    });
    return refreshed.status === "ok" ? library.gameToDownloadedGame(refreshed.data) : null;
  };

  const [game] = createResource(href, fetcher);
  return game;
};

export const useGameImages = (href: () => string) => {
  const [images, setImages] = createSignal<string[]>([]);

  createEffect(
    () => href(),
    (h) => {
      let cancelled = false;
      let unlisten: (() => void) | undefined;

      logDebug("game-detail-images", "image resource changed", { href: h });
      setImages([]);

      if (h) {
        void (async () => {
          const imageFetchStartedAt = performance.now();
          // Subscribe before starting the fetch: the scraper can emit
          // progressive images while getGameImages is still in flight.
          unlisten = await listen<{ game_link: string; image_url: string }>(
            "game_images::image_ready",
            (e) => {
              if (!cancelled && e.payload.game_link === h) {
                setImages((prev) =>
                  prev.includes(e.payload.image_url)
                    ? prev
                    : [...prev, e.payload.image_url]
                );
              }
            }
          );

          if (cancelled) {
            unlisten();
            return;
          }

          const cached = await cache.getGameImages(h);
          if (cancelled) return;

          if (cached.status === "ok") {
            logDebug("game-detail-images", "image cache returned images", {
              count: cached.data.length,
              elapsedMs: Math.round(performance.now() - imageFetchStartedAt),
              href: h,
            });
            setImages(cached.data);
          } else {
            logWarning("game-detail-images", "image cache request failed", { error: cached.error, href: h });
          }
        })();
      }

      return () => {
        cancelled = true;
        unlisten?.();
      };
    },
  );

  return images;
};

export const useDebridCache = (
  game: Accessor<DownloadedGame | null | undefined>
): Accessor<boolean> => {
  const [hasDebridCached, setHasDebridCached] = createSignal(false);

  createEffect(
    () => game()?.magnetlink,
    (magnet) => {

    if (!magnet) {
      setHasDebridCached(false);
      return;
    }

    let cancelled = false;

    void (async () => {
      try {
        const hash = Debrid.extractHashFromMagnet(magnet);
        if (!hash || cancelled) return;

        const credentialsStartedAt = performance.now();
        logDebug("game-detail-debrid", "credential lookup started");
        const credInfo = await Debrid.listCredentials();
        logDebug("game-detail-debrid", "credential lookup settled", {
          elapsedMs: Math.round(performance.now() - credentialsStartedAt),
          status: credInfo.status,
        });
        if (cancelled || credInfo.status !== "ok") return;

        const configured = new Set(credInfo.data.configured_providers);

        const providers = await Debrid.listProviders();
        if (cancelled) return;

        const results = await Promise.all(
          providers
            .filter((p) => p.supports_cache_check && configured.has(p.id))
            .map(async (p) => {
              const res = await Debrid.checkCache(p.id, hash);
              return res.status === "ok" && res.data.is_cached;
            })
        );

        if (!cancelled) {
          setHasDebridCached(results.some(Boolean));
        }
      } catch {
        if (!cancelled) {
          setHasDebridCached(false);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  });

  return hasDebridCached;
};

export type FavoritesSave = {
  isSaved: Accessor<boolean>;
  toggle: () => Promise<void>;
};

export const useFavorites = (
  game: Accessor<DownloadedGame | null | undefined>
): FavoritesSave => {
  const [isSaved, setIsSaved] = createSignal(false);
  const { notify } = useToast();

  // keeps state in sync with current game
  createEffect(
    () => game(),
    (g) => {
      let cancelled = false;
      if (!g?.title) {
        setIsSaved(false);
        return;
      }

      void (async () => {
        try {
          const list = await library.getGamesToDownload();
          if (!cancelled) setIsSaved(list.some((item) => item.title === g.title));
        } catch {
          if (!cancelled) setIsSaved(false);
        }
      })();

      return () => { cancelled = true; };
    },
  );

  const toggle = async () => {
    const g = game();
    if (!g) return;

    try {
      if (isSaved()) {
        await library.removeGameToDownload(g.title);
        setIsSaved(false);
        notify(`${g.title} removed from favorites`, { type: "success" });
      } else {
        await library.addGameToCollection(
          "games_to_download",
          library.downloadedGameToGame(g)
        );
        setIsSaved(true);
        notify(`${g.title} added to favorites`, { type: "success" });
      }
    } catch {
      notify("Error updating favorites", { type: "error" });
    }
  };

  return {
    isSaved,
    toggle,
  };
};

export const useGameDetails = (
  game: Accessor<DownloadedGame | null | undefined>
): Accessor<GameDetails> => {
  return createMemo<GameDetails>(() => {
    const description = game()?.details;

    if (!description) {
      return {
        companies: "N/A",
        language: "N/A",
        originalSize: "N/A",
        repackSize: "N/A",
        tags: "N/A",
      };
    }

    const originalBytes = parseGameSize(description, "original");
    const repackBytes = parseGameSize(description, "repack");
    const tagsMatch = description.match(/Genres\/Tags:\s*([^\n]+)/i);

    return {
      companies: extractCompany(description),
      language: extractLanguage(description),
      originalSize:
        originalBytes > 0 ? formatBytesToSize(originalBytes) : "N/A",
      repackSize: repackBytes > 0 ? formatBytesToSize(repackBytes) : "N/A",
      tags: tagsMatch?.[1]?.trim() ?? "N/A",
    };
  });
};

export const useGameDatabase = (
  game: Accessor<DownloadedGame | null | undefined>
): Accessor<DownloadedGame | null> => {
  const [downloadedGames] = createResource(async () => {
    return await commands.getDownloadedGames();
  });

  const foundGame = createMemo<DownloadedGame | null>(() => {
    const g = game();
    const list = downloadedGames();

    if (!g || !list) return null;

    return list.find((dg) => dg.href === g.href) ?? null;
  });

  return foundGame;
};
