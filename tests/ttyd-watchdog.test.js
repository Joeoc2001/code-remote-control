const { test, describe } = require("node:test");
const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
const { mkdtempSync, readFileSync, writeFileSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const path = require("node:path");
const watchdog = require("../docker/ttyd-watchdog.js");

const repoRoot = path.join(__dirname, "..");
const { assess, retryDelayMs, tokenUrl, CLOSED_GRACE_MS, CONNECTING_LIMIT_MS, HIDDEN_LIMIT_MS } = watchdog;

function state(overrides) {
  return { hidden: false, readyState: 1, closeCode: null, stateAgeMs: 0, resumedAfterHiddenMs: 0, sinceLastCheckMs: 1000, networkReturned: false, ...overrides };
}

describe("ttyd watchdog decisions", () => {
  test("uses the thresholds the reconnect plan names", () => {
    assert.equal(CLOSED_GRACE_MS, 3000);
    assert.equal(CONNECTING_LIMIT_MS, 10000);
    assert.equal(HIDDEN_LIMIT_MS, 30000);
  });

  test("an open socket is healthy however long it has been open", () => {
    assert.equal(assess(state({ stateAgeMs: 10 * 60 * 1000 })), "healthy");
  });

  test("a closed socket gets a grace period for ttyd's own reconnect, then recovers", () => {
    assert.equal(assess(state({ readyState: 3, closeCode: 1006, stateAgeMs: CLOSED_GRACE_MS })), "wait");
    assert.equal(assess(state({ readyState: 3, closeCode: 1006, stateAgeMs: CLOSED_GRACE_MS + 1 })), "recover");
    assert.equal(assess(state({ readyState: 2, closeCode: null, stateAgeMs: CLOSED_GRACE_MS + 1 })), "recover");
  });

  test("a socket stuck connecting recovers after the connecting limit", () => {
    assert.equal(assess(state({ readyState: 0, stateAgeMs: CONNECTING_LIMIT_MS })), "wait");
    assert.equal(assess(state({ readyState: 0, stateAgeMs: CONNECTING_LIMIT_MS + 1 })), "recover");
  });

  test("a page that never created a socket recovers after the connecting limit", () => {
    assert.equal(assess(state({ readyState: null, stateAgeMs: CONNECTING_LIMIT_MS })), "wait");
    assert.equal(assess(state({ readyState: null, stateAgeMs: CONNECTING_LIMIT_MS + 1 })), "recover");
  });

  test("a normal closure, which ttyd sends when the attached command exits, is left alone", () => {
    assert.equal(assess(state({ readyState: 3, closeCode: 1000, stateAgeMs: 60 * 60 * 1000 })), "healthy");
  });

  test("nothing recovers while the page is hidden", () => {
    for (const readyState of [null, 0, 1, 2, 3]) {
      assert.equal(
        assess(state({ hidden: true, readyState, stateAgeMs: 60 * 60 * 1000, resumedAfterHiddenMs: HIDDEN_LIMIT_MS * 10, sinceLastCheckMs: HIDDEN_LIMIT_MS * 10, networkReturned: true })),
        "wait",
      );
    }
  });

  test("returning after a long absence recovers even an apparently open socket", () => {
    assert.equal(assess(state({ resumedAfterHiddenMs: HIDDEN_LIMIT_MS })), "healthy");
    assert.equal(assess(state({ resumedAfterHiddenMs: HIDDEN_LIMIT_MS + 1 })), "recover");
    assert.equal(assess(state({ readyState: 3, closeCode: 1000, resumedAfterHiddenMs: HIDDEN_LIMIT_MS + 1 })), "recover");
  });

  test("an apparently open socket recovers once the network returns", () => {
    assert.equal(assess(state({ networkReturned: true })), "recover");
  });

  test("an apparently open socket recovers when the page's timers were suspended", () => {
    assert.equal(assess(state({ sinceLastCheckMs: HIDDEN_LIMIT_MS })), "healthy");
    assert.equal(assess(state({ sinceLastCheckMs: HIDDEN_LIMIT_MS + 1 })), "recover");
  });

  test("the first probe is immediate, then the delay doubles from one second to a ten second cap", () => {
    assert.deepEqual([0, 1, 2, 3, 4, 5, 6, 20].map(retryDelayMs), [0, 1000, 2000, 4000, 8000, 10000, 10000, 10000]);
  });

  test("probes the same token URL ttyd's client fetches", () => {
    assert.equal(tokenUrl({ protocol: "https:", host: "box.example.test", pathname: "/" }), "https://box.example.test/token");
    assert.equal(tokenUrl({ protocol: "http:", host: "h:8080", pathname: "/sub//" }), "http://h:8080/sub/token");
  });
});

describe("ttyd index builder", () => {
  test("inlines the font loader and the watchdog verbatim before </head>", () => {
    const dir = mkdtempSync(path.join(tmpdir(), "crc-ttyd-index-"));
    try {
      const indexPath = path.join(dir, "index.html");
      const fontPath = path.join(dir, "font.woff2");
      const outPath = path.join(dir, "out.html");
      writeFileSync(indexPath, "<html><head><title>ttyd</title></head><body></body></html>");
      writeFileSync(fontPath, Buffer.from([1, 2, 3]));

      execFileSync("node", [
        path.join(repoRoot, "docker", "build-ttyd-index.mjs"),
        indexPath,
        fontPath,
        path.join(repoRoot, "docker", "ttyd-watchdog.js"),
        outPath,
        "Test Font",
      ]);

      const out = readFileSync(outPath, "utf8");
      const watchdogSource = readFileSync(path.join(repoRoot, "docker", "ttyd-watchdog.js"), "utf8");
      assert.ok(out.includes(watchdogSource), "the built index does not contain the watchdog source verbatim");
      assert.ok(out.includes('new FontFace("Test Font"'));
      assert.ok(out.indexOf(watchdogSource) < out.indexOf("</head>"));
      assert.ok(out.startsWith("<html><head><title>ttyd</title><script>"));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("the image copies the watchdog next to the builder and the build script passes it in", () => {
    const dockerfile = readFileSync(path.join(repoRoot, "docker", "Dockerfile.env"), "utf8");
    const script = readFileSync(path.join(repoRoot, "docker", "build-ttyd-index.sh"), "utf8");
    assert.match(dockerfile, /^COPY docker\/build-ttyd-index\.sh docker\/build-ttyd-index\.mjs docker\/ttyd-watchdog\.js \/opt\/crc\/ttyd\/$/m);
    assert.ok(script.includes('WATCHDOG="$(dirname "$0")/ttyd-watchdog.js"'));
    assert.ok(script.includes('node "$BUILDER" /tmp/ttyd-index.html "$FONT_PATH" "$WATCHDOG" "$OUT_PATH" "$FONT_FAMILY"'));
  });
});
