import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import { demuxLogBuffer, demuxLogLines } from "./docker-stream.js";

function frame(streamType: number, content: string | Buffer): Buffer {
  const body = Buffer.from(content);
  const header = Buffer.alloc(8);
  header[0] = streamType;
  header.writeUInt32BE(body.length, 4);
  return Buffer.concat([header, body]);
}

async function linesFrom(chunks: Buffer[]): Promise<string[]> {
  const raw = new PassThrough();
  const lines = demuxLogLines(raw);
  for (const chunk of chunks) raw.write(chunk);
  raw.end();
  const received: string[] = [];
  for await (const batch of lines) received.push(...(batch as string[]));
  return received;
}

describe("demuxLogLines", () => {
  it("rejoins lines, frames and characters split at every possible byte", async () => {
    const bytes = Buffer.concat([frame(1, "first é✻\nsec"), frame(1, "ond\n\n"), frame(1, "unterminated")]);
    for (let split = 0; split <= bytes.length; split++) {
      assert.deepEqual(
        await linesFrom([bytes.subarray(0, split), bytes.subarray(split)]),
        ["first é✻", "second", "unterminated"],
        `split at byte ${split}`,
      );
    }
  });

  it("does not splice stderr into a partial stdout line", async () => {
    const received = await linesFrom([frame(1, "out "), frame(2, "err\n"), frame(1, "put\n")]);
    assert.deepEqual(received, ["err", "out put"]);
  });

  it("destroys the Docker stream when the reader goes away", async () => {
    const raw = new PassThrough();
    const lines = demuxLogLines(raw);
    const closed = new Promise((resolve) => raw.on("close", resolve));
    lines.destroy();
    await closed;
    assert.equal(raw.destroyed, true);
  });

  it("fails on a stream that is not multiplexed", async () => {
    await assert.rejects(linesFrom([Buffer.from("plain text output")]), /not multiplexed/);
  });
});

describe("demuxLogBuffer", () => {
  it("concatenates stdout and stderr frames", () => {
    assert.equal(demuxLogBuffer(Buffer.concat([frame(1, "a\n"), frame(2, "b\n")])), "a\nb\n");
  });
});
