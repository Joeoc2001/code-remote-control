export const CLOSE_GRACE_MS = 300;

export interface StreamSink {
  onEvent: (type: string, data: string) => void;
  onReopen: () => void;
  onConnectionChange: (connected: boolean) => void;
}

export function createSharedEventStream(openStream: (sink: StreamSink) => () => void): (sink: StreamSink) => () => void {
  const subscribers = new Set<StreamSink>();
  let closeStream: (() => void) | null = null;
  let closeTimer: ReturnType<typeof setTimeout> | null = null;
  let connected: boolean | null = null;

  function broadcast(deliver: (subscriber: StreamSink) => void): void {
    for (const subscriber of [...subscribers]) {
      if (subscribers.has(subscriber)) deliver(subscriber);
    }
  }

  function cancelClose(): void {
    if (closeTimer !== null) clearTimeout(closeTimer);
    closeTimer = null;
  }

  return (sink) => {
    const subscriber = { ...sink };
    cancelClose();
    subscribers.add(subscriber);
    if (closeStream === null) {
      closeStream = openStream({
        onEvent: (type, data) => broadcast((each) => each.onEvent(type, data)),
        onReopen: () => broadcast((each) => each.onReopen()),
        onConnectionChange: (nowConnected) => {
          connected = nowConnected;
          broadcast((each) => each.onConnectionChange(nowConnected));
        },
      });
    } else if (connected !== null) {
      subscriber.onConnectionChange(connected);
    }

    return () => {
      if (!subscribers.delete(subscriber) || subscribers.size > 0) return;
      closeTimer = setTimeout(() => {
        closeTimer = null;
        closeStream?.();
        closeStream = null;
        connected = null;
      }, CLOSE_GRACE_MS);
    };
  };
}
