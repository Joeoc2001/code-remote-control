export default function ReleaseCandidateBadge({ position }: { position?: number }) {
  return (
    <span
      title="Approved at least once: kept in the repository's release-candidate chain. Once every member has settled, the approved and ready members at the front of the chain merge into the main branch in one go after their approval cooldown"
      className="inline-flex items-center rounded-full border border-teal-800/80 bg-teal-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-teal-300"
    >
      Release candidate{position === undefined ? "" : ` #${position}`}
    </span>
  );
}
