export const DOWN_INDICATION_DELAY_MS = 2000;

export interface ConnectionIndicator {
  up: () => void;
  down: () => void;
  stop: () => void;
}

export function createConnectionIndicator(
  document: EventTarget & { readonly hidden: boolean },
  onChange: (connected: boolean) => void,
): ConnectionIndicator {
  let isDown = false;
  let timer: ReturnType<typeof setTimeout> | null = null;

  function cancel(): void {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  }

  function schedule(): void {
    if (!isDown || document.hidden || timer !== null) return;
    timer = setTimeout(() => {
      timer = null;
      onChange(false);
    }, DOWN_INDICATION_DELAY_MS);
  }

  function onVisibilityChange(): void {
    if (document.hidden) cancel();
    else schedule();
  }

  document.addEventListener("visibilitychange", onVisibilityChange);

  return {
    up: () => {
      isDown = false;
      cancel();
      onChange(true);
    },
    down: () => {
      isDown = true;
      schedule();
    },
    stop: () => {
      cancel();
      document.removeEventListener("visibilitychange", onVisibilityChange);
    },
  };
}
