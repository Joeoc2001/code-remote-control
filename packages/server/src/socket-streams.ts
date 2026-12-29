import type { Readable } from "node:stream";

const MAX_UNACKNOWLEDGED_CHUNKS = 32;

export class SocketStreams<Source extends { dispose: () => Promise<void> }> {
  private readonly entries = new Map<number, { source: Source | null }>();
  private readonly disposals = new Set<Promise<void>>();

  async open(streamId: number, opener: () => Promise<Source>): Promise<Source | null> {
    if (this.entries.has(streamId)) throw new Error(`Stream ${streamId} is already open`);
    const entry: { source: Source | null } = { source: null };
    this.entries.set(streamId, entry);
    let source: Source;
    try {
      source = await opener();
    } catch (err) {
      this.entries.delete(streamId);
      throw err;
    }
    if (this.entries.get(streamId) !== entry) {
      this.dispose(source);
      return null;
    }
    entry.source = source;
    return source;
  }

  get(streamId: number): Source | null {
    return this.entries.get(streamId)?.source ?? null;
  }

  close(streamId: number): boolean {
    const entry = this.entries.get(streamId);
    if (!entry) return false;
    this.entries.delete(streamId);
    if (entry.source) this.dispose(entry.source);
    return true;
  }

  closeAll(): void {
    for (const streamId of [...this.entries.keys()]) this.close(streamId);
  }

  async settled(): Promise<void> {
    await Promise.all(this.disposals);
  }

  private dispose(source: Source): void {
    const disposal = source
      .dispose()
      .catch((err) => console.error("Failed to release a stream:", err))
      .finally(() => this.disposals.delete(disposal));
    this.disposals.add(disposal);
  }
}

export function relay<Chunk>(readable: Readable, send: (chunk: Chunk, received: () => void) => void): void {
  let unacknowledged = 0;
  readable.on("data", (chunk: Chunk) => {
    unacknowledged += 1;
    if (unacknowledged >= MAX_UNACKNOWLEDGED_CHUNKS) readable.pause();
    send(chunk, () => {
      unacknowledged -= 1;
      if (unacknowledged < MAX_UNACKNOWLEDGED_CHUNKS) readable.resume();
    });
  });
}
