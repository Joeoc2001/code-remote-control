export default function ReleaseCandidateBadge({ position }: { position?: number }) {
  return (
    <span
      title="Approved at least once: kept in the repository's release-candidate chain, which merges into the main branch in one go once every member's approval cooldown has passed and the top of the chain is passing"
      className="inline-flex items-center rounded-full border border-teal-800/80 bg-teal-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-teal-300"
    >
      Release candidate{position === undefined ? "" : ` #${position}`}
    </span>
  );
}
