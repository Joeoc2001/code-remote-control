import { after, before, beforeEach, describe, it } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync } from "node:fs";
import type { Server } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import express from "express";
import { createConfigTemplatesRouter } from "./config-template-routes.js";
import { ConfigTemplateStore } from "./config-template-store.js";
import type { ConfigTemplate, ResolvedConfigFile, TaskStep } from "../types.js";

const CONFIG_FILE: ResolvedConfigFile = {
  root_domain: "example.com",
  git: { email: "bot@example.com", username: "bot" },
  configurations: [
    { name: "default", agent: "claude", oauth: { accessToken: "token" } },
    { name: "big", agent: "claude", oauth: { accessToken: "token" } },
  ],
};

function allSteps(configName: string, overrides: Partial<Record<TaskStep, string>> = {}): Record<TaskStep, string> {
  return {
    create_issue: configName,
    implement: configName,
    fix_ci: configName,
    rebase: configName,
    review: configName,
    address_comments: configName,
    ...overrides,
  };
}

const BUILT_INS: ConfigTemplate[] = [
  { id: "builtin:default", name: "default", configByStep: allSteps("default"), builtIn: true },
  { id: "builtin:big", name: "big", configByStep: allSteps("big"), builtIn: true },
];

describe("configuration-template routes", () => {
  let server: Server;
  let origin: string;
  let store: ConfigTemplateStore;
  let configFile: ResolvedConfigFile;

  before(async () => {
    store = new ConfigTemplateStore(mkdtempSync(join(tmpdir(), "crc-config-template-routes-")));
    const app = express();
    app.use(express.json());
    app.use(createConfigTemplatesRouter({ templates: store, loadConfigurations: async () => configFile }));
    await new Promise<void>((resolve) => {
      server = app.listen(0, "127.0.0.1", () => resolve());
    });
    const address = server.address();
    if (address === null || typeof address === "string") throw new Error("server has no port");
    origin = `http://127.0.0.1:${address.port}`;
  });

  beforeEach(() => {
    for (const template of store.list()) store.remove(template.id);
    configFile = CONFIG_FILE;
  });

  after(async () => {
    server.closeAllConnections();
    await new Promise<void>((resolve, reject) => server.close((err) => (err ? reject(err) : resolve())));
  });

  function send(method: string, path: string, body?: unknown): Promise<Response> {
    return fetch(`${origin}${path}`, {
      method,
      headers: { "Content-Type": "application/json" },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  }

  async function list(): Promise<ConfigTemplate[]> {
    const res = await send("GET", "/api/config-templates");
    assert.equal(res.status, 200);
    return (await res.json()) as ConfigTemplate[];
  }

  async function errorOf(res: Response): Promise<string> {
    return ((await res.json()) as { error: string }).error;
  }

  it("lists one built-in per configuration, in config-file order, before user templates", async () => {
    assert.deepEqual(await list(), BUILT_INS);

    const created = await send("POST", "/api/config-templates", { name: "Split", configByStep: allSteps("default", { review: "big" }) });
    assert.equal(created.status, 201);
    const template = (await created.json()) as ConfigTemplate;
    assert.equal(template.name, "Split");
    assert.equal(template.builtIn, false);
    assert.deepEqual(template.configByStep, allSteps("default", { review: "big" }));
    assert.deepEqual(await list(), [...BUILT_INS, template]);
  });

  it("derives built-ins from the current config file, keeping user templates that reference removed configurations", async () => {
    const template = store.add("Split", allSteps("default", { review: "big" }));
    configFile = { ...CONFIG_FILE, configurations: [CONFIG_FILE.configurations[1]] };
    assert.deepEqual(await list(), [BUILT_INS[1], template]);
  });

  it("trims the name on create and update", async () => {
    const created = (await (await send("POST", "/api/config-templates", { name: "  Split  ", configByStep: allSteps("big") })).json()) as ConfigTemplate;
    assert.equal(created.name, "Split");
    const updated = (await (await send("PUT", `/api/config-templates/${created.id}`, { name: " Other ", configByStep: allSteps("big") })).json()) as ConfigTemplate;
    assert.equal(updated.name, "Other");
  });

  it("validates the name and configByStep on create and update", async () => {
    const existing = store.add("Existing", allSteps("default"));
    const cases: Array<{ body: unknown; error: RegExp }> = [
      { body: { configByStep: allSteps("default") }, error: /name must be a non-empty string/ },
      { body: { name: "   ", configByStep: allSteps("default") }, error: /name must be a non-empty string/ },
      { body: { name: "New" }, error: /configByStep is required/ },
      { body: { name: "New", configByStep: { implement: "default" } }, error: /missing step 'create_issue'/ },
      { body: { name: "New", configByStep: { ...allSteps("default"), bogus: "default" } }, error: /Unknown task step 'bogus'/ },
      { body: { name: "New", configByStep: allSteps("default", { fix_ci: "retired" }) }, error: /'retired' for step 'fix_ci' not found/ },
      { body: { name: "New", configByStep: ["default"] }, error: /configByStep must be an object/ },
    ];
    for (const { body, error } of cases) {
      for (const [method, path] of [["POST", "/api/config-templates"], ["PUT", `/api/config-templates/${existing.id}`]]) {
        const res = await send(method, path, body);
        assert.equal(res.status, 400, `${method} ${JSON.stringify(body)}`);
        assert.match(await errorOf(res), error);
      }
    }
    assert.deepEqual(store.list(), [existing]);
  });

  it("rejects a name that matches any existing template, built-in or user, ignoring case and surrounding space", async () => {
    const existing = store.add("Split", allSteps("default"));
    const other = store.add("Other", allSteps("big"));
    for (const name of ["default", " BIG ", "split", "SPLIT "]) {
      const res = await send("POST", "/api/config-templates", { name, configByStep: allSteps("default") });
      assert.equal(res.status, 409, name);
    }
    const renameOntoOther = await send("PUT", `/api/config-templates/${existing.id}`, { name: "other", configByStep: allSteps("default") });
    assert.equal(renameOntoOther.status, 409);
    assert.equal(await errorOf(renameOntoOther), "A template named 'Other' already exists");
    const renameOntoBuiltIn = await send("PUT", `/api/config-templates/${existing.id}`, { name: "Default", configByStep: allSteps("default") });
    assert.equal(renameOntoBuiltIn.status, 409);
    assert.deepEqual(store.list(), [existing, other]);
  });

  it("replaces a user template's name and mapping, keeping its own name allowed", async () => {
    const existing = store.add("Split", allSteps("default"));
    const res = await send("PUT", `/api/config-templates/${existing.id}`, { name: "split", configByStep: allSteps("big", { implement: "default" }) });
    assert.equal(res.status, 200);
    const expected: ConfigTemplate = { id: existing.id, name: "split", configByStep: allSteps("big", { implement: "default" }), builtIn: false };
    assert.deepEqual(await res.json(), expected);
    assert.deepEqual(await list(), [...BUILT_INS, expected]);
  });

  it("deletes a user template", async () => {
    const existing = store.add("Split", allSteps("default"));
    const res = await send("DELETE", `/api/config-templates/${existing.id}`);
    assert.equal(res.status, 204);
    assert.deepEqual(await list(), BUILT_INS);
  });

  it("returns 404 for an unknown template on update and delete", async () => {
    const update = await send("PUT", "/api/config-templates/missing", { name: "x", configByStep: allSteps("default") });
    assert.equal(update.status, 404);
    const remove = await send("DELETE", "/api/config-templates/missing");
    assert.equal(remove.status, 404);
  });

  it("refuses to update or delete a built-in, leaving the list unchanged", async () => {
    for (const id of ["builtin:default", "builtin:big"]) {
      const update = await send("PUT", `/api/config-templates/${encodeURIComponent(id)}`, { name: "Renamed", configByStep: allSteps("big") });
      assert.equal(update.status, 403);
      assert.equal(await errorOf(update), "Built-in templates cannot be changed");
      const remove = await send("DELETE", `/api/config-templates/${encodeURIComponent(id)}`);
      assert.equal(remove.status, 403);
    }
    assert.deepEqual(await list(), BUILT_INS);
  });
});
