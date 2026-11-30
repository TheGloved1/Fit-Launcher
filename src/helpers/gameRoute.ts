/** Creates a stable route-only identifier without waiting on Tauri IPC. */
export function gameRouteId(href: string): string {
  let hash = 2166136261;
  for (let index = 0; index < href.length; index += 1) {
    hash ^= href.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return (hash >>> 0).toString(16);
}
