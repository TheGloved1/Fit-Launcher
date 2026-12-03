import type { RuntimeInstallation } from "../bindings";

export const RUNTIME_INSTALLED_EVENT = "fit-launcher:runtime-installed";
export const RUNTIME_CATALOG_CHANGED_EVENT = "fit-launcher:runtime-catalog-changed";

export function announceRuntimeCatalogChanged(): void {
  window.dispatchEvent(new Event(RUNTIME_CATALOG_CHANGED_EVENT));
}

export function announceRuntimeInstalled(runtime: RuntimeInstallation): void {
  window.dispatchEvent(new CustomEvent<RuntimeInstallation>(RUNTIME_INSTALLED_EVENT, {
    detail: runtime,
  }));
  announceRuntimeCatalogChanged();
}
