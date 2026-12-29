import useConnectionState from "../hooks/useConnectionState";

export default function ConnectionBanner() {
  const state = useConnectionState();
  if (state === "connected") return null;
  return (
    <div role="status" className="shrink-0 bg-amber-900/40 border-b border-amber-700/60 px-4 py-2 text-center text-amber-200 text-sm">
      {state === "refused" ? "The server refused the connection — sign in again, then reload" : "Connection lost — reconnecting..."}
    </div>
  );
}
