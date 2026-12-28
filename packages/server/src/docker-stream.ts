import { Transform, pipeline, type Readable, type TransformCallback } from "node:stream";
import { StringDecoder } from "node:string_decoder";

const FRAME_HEADER_BYTES = 8;
const HIGHEST_STREAM_TYPE = 2;

export function demuxLogBuffer(buffer: Buffer): string {
  if (buffer.length === 0) return "";
  if (buffer[0] > HIGHEST_STREAM_TYPE) return buffer.toString("utf-8");

  const parts: string[] = [];
  let offset = 0;
  while (offset + FRAME_HEADER_BYTES <= buffer.length) {
    const start = offset + FRAME_HEADER_BYTES;
    const end = start + buffer.readUInt32BE(offset + 4);
    parts.push(buffer.subarray(start, Math.min(end, buffer.length)).toString("utf-8"));
    offset = end;
  }
  return parts.join("");
}

class LineAssembler {
  private readonly decoder = new StringDecoder("utf-8");
  private partial = "";

  push(content: Buffer): string[] {
    const lines = (this.partial + this.decoder.write(content)).split("\n");
    this.partial = lines.pop()!;
    return lines;
  }

  end(): string[] {
    return [this.partial + this.decoder.end()];
  }
}

class LogLineDemuxer extends Transform {
  private pending: Buffer = Buffer.alloc(0);
  private readonly assemblers = new Map<number, LineAssembler>();

  constructor() {
    super({ readableObjectMode: true });
  }

  override _transform(chunk: Buffer, _encoding: BufferEncoding, done: TransformCallback): void {
    this.pending = Buffer.concat([this.pending, chunk]);
    const lines: string[] = [];
    while (this.pending.length >= FRAME_HEADER_BYTES) {
      const streamType = this.pending[0];
      if (streamType > HIGHEST_STREAM_TYPE) {
        done(new Error(`Container log stream is not multiplexed: unexpected stream type ${streamType}`));
        return;
      }
      const end = FRAME_HEADER_BYTES + this.pending.readUInt32BE(4);
      if (this.pending.length < end) break;
      lines.push(...this.assembler(streamType).push(this.pending.subarray(FRAME_HEADER_BYTES, end)));
      this.pending = this.pending.subarray(end);
    }
    this.pushLines(lines);
    done();
  }

  override _flush(done: TransformCallback): void {
    this.pushLines([...this.assemblers.values()].flatMap((assembler) => assembler.end()));
    done();
  }

  private assembler(streamType: number): LineAssembler {
    let assembler = this.assemblers.get(streamType);
    if (!assembler) {
      assembler = new LineAssembler();
      this.assemblers.set(streamType, assembler);
    }
    return assembler;
  }

  private pushLines(lines: string[]): void {
    const visible = lines.filter((line) => line.trim() !== "");
    if (visible.length > 0) this.push(visible);
  }
}

export function demuxLogLines(raw: Readable): Readable {
  const lines = new LogLineDemuxer();
  pipeline(raw, lines, () => {});
  return lines;
}
