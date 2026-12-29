import { EventEmitter } from "node:events";
import type { AppEvents } from "./types.js";

export type AppEventListener = <Type extends keyof AppEvents>(type: Type, payload: AppEvents[Type]) => void;

const events = new EventEmitter();

export function emitEvent<Type extends keyof AppEvents>(type: Type, payload: AppEvents[Type]): void {
  events.emit("app-event", type, payload);
}

export function onAppEvent(listener: AppEventListener): () => void {
  events.on("app-event", listener);
  return () => events.off("app-event", listener);
}
