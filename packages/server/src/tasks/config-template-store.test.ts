import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ConfigTemplateStore } from "./config-template-store.js";
import type { TaskStep } from "../types.js";

const SPLIT: Record<TaskStep, string> = {
  create_issue: "default",
  implement: "big",
  fix_ci: "default",
  rebase: "default",
  review: "big",
  address_comments: "default",
};

function makeStateDir(): string {
  return mkdtempSync(join(tmpdir(), "crc-config-template-store-"));
}

describe("ConfigTemplateStore", () => {
  it("starts empty on a fresh state directory", () => {
    const store = new ConfigTemplateStore(join(makeStateDir(), "nested", "state"));
    assert.deepEqual(store.list(), []);
  });

  it("adds, updates and removes templates, and every change survives a reload", () => {
    const dir = makeStateDir();
    const store = new ConfigTemplateStore(dir);
    const first = store.add("Split", SPLIT);
    const second = store.add("All big", { ...SPLIT, implement: "big", review: "big", create_issue: "big" });

    assert.equal(first.builtIn, false);
    assert.notEqual(first.id, second.id);
    assert.deepEqual(new ConfigTemplateStore(dir).list(), [first, second]);

    const renamed = store.update(first.id, { name: "Renamed", configByStep: { ...SPLIT, rebase: "big" } });
    assert.deepEqual(renamed, { id: first.id, name: "Renamed", configByStep: { ...SPLIT, rebase: "big" }, builtIn: false });
    assert.deepEqual(new ConfigTemplateStore(dir).get(first.id), renamed);

    assert.deepEqual(store.remove(second.id), second);
    assert.deepEqual(new ConfigTemplateStore(dir).list(), [renamed]);

    assert.equal(store.update("missing", { name: "x" }), null);
    assert.equal(store.remove("missing"), null);
    assert.equal(store.get("missing"), null);
    assert.deepEqual(readdirSync(dir), ["config-templates.json"]);
  });

  it("does not let callers mutate stored templates through returned values", () => {
    const store = new ConfigTemplateStore(makeStateDir());
    const added = store.add("Split", SPLIT);
    added.configByStep.implement = "mutated";
    assert.equal(store.get(added.id)?.configByStep.implement, "big");
  });

  it("does not persist the builtIn flag", () => {
    const dir = makeStateDir();
    const template = new ConfigTemplateStore(dir).add("Split", SPLIT);
    assert.deepEqual(JSON.parse(readFileSync(join(dir, "config-templates.json"), "utf-8")), [
      { id: template.id, name: "Split", configByStep: SPLIT },
    ]);
  });

  it("throws on a malformed file", () => {
    const cases: unknown[] = [
      {},
      [{ id: "a", name: "A" }],
      [{ id: "a", name: "A", configByStep: { ...SPLIT, review: undefined } }],
      [{ id: "a", name: "A", configByStep: { ...SPLIT, bogus: "default" } }],
      [{ id: "a", name: 1, configByStep: SPLIT }],
      [{ id: "a", name: "A", configByStep: SPLIT, builtIn: true }],
    ];
    for (const contents of cases) {
      const dir = makeStateDir();
      writeFileSync(join(dir, "config-templates.json"), JSON.stringify(contents));
      assert.throws(() => new ConfigTemplateStore(dir), /config-templates\.json is malformed/, JSON.stringify(contents));
    }

    const dir = makeStateDir();
    writeFileSync(join(dir, "config-templates.json"), "not json");
    assert.throws(() => new ConfigTemplateStore(dir), SyntaxError);
  });
});
