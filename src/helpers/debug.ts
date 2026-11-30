import { commands } from "../bindings";

type DebugValue = Record<string, unknown> | string | number | boolean | null | undefined;

export function logDebug(scope: string, message: string, details?: DebugValue): void {
  const suffix = details === undefined ? "" : ` ${JSON.stringify(details)}`;
  const formatted = `[${scope}] ${message}${suffix}`;
  console.debug(formatted);
  void commands.logFrontendEvent("debug", formatted).catch(() => undefined);
}

export function logWarning(scope: string, message: string, details?: DebugValue): void {
  const suffix = details === undefined ? "" : ` ${JSON.stringify(details)}`;
  const formatted = `[${scope}] ${message}${suffix}`;
  console.warn(formatted);
  void commands.logFrontendEvent("warn", formatted).catch(() => undefined);
}

export function logError(scope: string, message: string, details?: DebugValue): void {
  const suffix = details === undefined ? "" : ` ${JSON.stringify(details)}`;
  const formatted = `[${scope}] ${message}${suffix}`;
  console.error(formatted);
  void commands.logFrontendEvent("error", formatted).catch(() => undefined);
}
