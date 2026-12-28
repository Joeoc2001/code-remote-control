import { Link } from "react-router-dom";

export default function WatchedRepoBadge({ watchedRepoId }: { watchedRepoId: string }) {
  return (
    <Link
      to={`/watched-repos#${encodeURIComponent(watchedRepoId)}`}
      onClick={(event) => event.stopPropagation()}
      title="Started for a PR/MR opened in a watched repository"
      className="inline-flex items-center rounded-full border border-cyan-500/50 bg-cyan-500/10 px-2 py-0.5 text-[10px] font-medium uppercase tracking-wide text-cyan-200 hover:border-cyan-400 transition-colors"
    >
      Watched
    </Link>
  );
}
