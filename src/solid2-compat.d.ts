import "solid-js";

declare module "solid-js" {
  export function onSettled(
    callback: () => void | (() => void) | Promise<void | (() => void)>,
  ): void;
}
