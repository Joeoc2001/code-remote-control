import { useEffect, useState, useSyncExternalStore } from "react";
import { connectionState, onConnectionStateChange, type ConnectionState } from "../realtime";

const DOWN_INDICATION_DELAY_MS = 2000;

export default function useConnectionState(): ConnectionState {
  const state = useSyncExternalStore(onConnectionStateChange, connectionState);
  const [indicatesDown, setIndicatesDown] = useState(false);

  useEffect(() => {
    if (state !== "disconnected") return;
    const timer = setTimeout(() => setIndicatesDown(true), DOWN_INDICATION_DELAY_MS);
    return () => {
      clearTimeout(timer);
      setIndicatesDown(false);
    };
  }, [state]);

  return state === "disconnected" && !indicatesDown ? "connected" : state;
}
