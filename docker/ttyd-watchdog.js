(function (factory) {
  var watchdog = factory();
  if (typeof module === "object" && module.exports) {
    module.exports = watchdog;
  } else {
    watchdog.install(window);
  }
})(function () {
  var OPEN = 1;
  var NORMAL_CLOSURE = 1000;
  var CLOSED_GRACE_MS = 3000;
  var CONNECTING_LIMIT_MS = 10000;
  var HIDDEN_LIMIT_MS = 30000;
  var PROBE_TIMEOUT_MS = 5000;
  var RELOAD_TIMEOUT_MS = 10000;
  var RETRY_BASE_MS = 1000;
  var RETRY_CAP_MS = 10000;
  var CHECK_INTERVAL_MS = 1000;
  var ATTEMPT_KEY = "crc-ttyd-reconnect-attempt";

  function assess(state) {
    if (state.hidden) return "wait";
    if (state.resumedAfterHiddenMs > HIDDEN_LIMIT_MS) return "recover";
    if (state.sinceLastCheckMs > HIDDEN_LIMIT_MS) return "recover";
    if (state.networkReturned) return "recover";
    if (state.readyState === OPEN) return "healthy";
    if (state.readyState === null || state.readyState === 0) {
      return state.stateAgeMs > CONNECTING_LIMIT_MS ? "recover" : "wait";
    }
    if (state.closeCode === NORMAL_CLOSURE) return "healthy";
    return state.stateAgeMs > CLOSED_GRACE_MS ? "recover" : "wait";
  }

  function retryDelayMs(attempt) {
    if (attempt <= 0) return 0;
    return Math.min(RETRY_BASE_MS * Math.pow(2, attempt - 1), RETRY_CAP_MS);
  }

  function tokenUrl(location) {
    var path = location.pathname.replace(/[/]+$/, "");
    return location.protocol + "//" + location.host + path + "/token";
  }

  function attemptStore(win) {
    var memory = 0;
    try {
      var storage = win.sessionStorage;
      storage.getItem(ATTEMPT_KEY);
      return {
        read: function () {
          return Number(storage.getItem(ATTEMPT_KEY)) || 0;
        },
        write: function (attempt) {
          storage.setItem(ATTEMPT_KEY, String(attempt));
        },
      };
    } catch (err) {
      return {
        read: function () {
          return memory;
        },
        write: function (attempt) {
          memory = attempt;
        },
      };
    }
  }

  function install(win) {
    var doc = win.document;
    var NativeWebSocket = win.WebSocket;
    var latest = null;
    var closeCode = null;
    var stateSince = Date.now();
    var hiddenSince = doc.hidden ? Date.now() : null;
    var resumedAfterHiddenMs = 0;
    var lastCheckAt = Date.now();
    var offlineSeen = false;
    var recovering = false;
    var overlay = null;
    var attempts = attemptStore(win);

    function report(event, detail) {
      if (win.parent === win) return;
      win.parent.postMessage({ type: "crc-terminal-telemetry", event: event, detail: detail }, "*");
    }

    function TrackedWebSocket(url, protocols) {
      var socket = protocols === undefined ? new NativeWebSocket(url) : new NativeWebSocket(url, protocols);
      latest = socket;
      closeCode = null;
      stateSince = Date.now();
      socket.addEventListener("open", function () {
        if (latest !== socket) return;
        report("socket-open", { connectingMs: Date.now() - stateSince });
        stateSince = Date.now();
        offlineSeen = false;
        attempts.write(0);
      });
      socket.addEventListener("error", function () {
        if (latest !== socket) return;
        report("socket-error", { readyState: socket.readyState, stateAgeMs: Date.now() - stateSince });
      });
      socket.addEventListener("close", function (event) {
        if (latest !== socket) return;
        closeCode = event.code;
        report("socket-close", { code: event.code, wasClean: event.wasClean, stateAgeMs: Date.now() - stateSince });
        stateSince = Date.now();
      });
      return socket;
    }
    TrackedWebSocket.prototype = NativeWebSocket.prototype;
    TrackedWebSocket.CONNECTING = NativeWebSocket.CONNECTING;
    TrackedWebSocket.OPEN = NativeWebSocket.OPEN;
    TrackedWebSocket.CLOSING = NativeWebSocket.CLOSING;
    TrackedWebSocket.CLOSED = NativeWebSocket.CLOSED;
    win.WebSocket = TrackedWebSocket;

    function showStatus(text) {
      if (!overlay) {
        overlay = doc.createElement("div");
        overlay.id = "crc-reconnect-status";
        overlay.style.cssText =
          "position:fixed;left:0;right:0;bottom:0;z-index:2147483647;padding:6px 10px;" +
          "font:14px sans-serif;color:#fff;background:rgba(0,0,0,0.75);text-align:center;";
        doc.body.appendChild(overlay);
      }
      overlay.textContent = text;
    }

    function sleep(ms) {
      return new Promise(function (resolve) {
        win.setTimeout(resolve, ms);
      });
    }

    function whenVisible() {
      if (!doc.hidden) return Promise.resolve();
      return new Promise(function (resolve) {
        doc.addEventListener("visibilitychange", function onChange() {
          if (doc.hidden) return;
          doc.removeEventListener("visibilitychange", onChange);
          resolve();
        });
      });
    }

    function probe() {
      var startedAt = Date.now();
      var controller = new win.AbortController();
      var timer = win.setTimeout(function () {
        controller.abort();
      }, PROBE_TIMEOUT_MS);
      return win
        .fetch(tokenUrl(win.location), { cache: "no-store", credentials: "same-origin", signal: controller.signal })
        .then(function (res) {
          if (!res.ok) return false;
          return res.json().then(function (body) {
            return body !== null && typeof body === "object" && typeof body.token === "string";
          });
        })
        .catch(function () {
          return false;
        })
        .finally(function () {
          win.clearTimeout(timer);
        })
        .then(function (reachable) {
          report("probe", { reachable: reachable, durationMs: Date.now() - startedAt });
          return reachable;
        });
    }

    function recover() {
      if (recovering) return;
      recovering = true;
      var attempt = attempts.read();
      (function loop() {
        attempt += 1;
        attempts.write(attempt);
        showStatus("Reconnecting (attempt " + attempt + ")...");
        whenVisible()
          .then(function () {
            return sleep(retryDelayMs(attempt - 1));
          })
          .then(whenVisible)
          .then(probe)
          .then(function (reachable) {
            if (reachable) {
              report("reload", { attempt: attempt });
              win.location.reload();
              return sleep(RELOAD_TIMEOUT_MS).then(function () {
                report("reload-timeout", { attempt: attempt });
                loop();
              });
            }
            loop();
          });
      })();
    }

    function check() {
      if (recovering) return;
      var state = {
        hidden: doc.hidden,
        readyState: latest ? latest.readyState : null,
        closeCode: closeCode,
        stateAgeMs: Date.now() - stateSince,
        resumedAfterHiddenMs: resumedAfterHiddenMs,
        sinceLastCheckMs: Date.now() - lastCheckAt,
        networkReturned: offlineSeen && win.navigator.onLine,
      };
      resumedAfterHiddenMs = 0;
      lastCheckAt = Date.now();
      if (assess(state) !== "recover") return;
      report("recover", state);
      recover();
    }

    function resumed() {
      if (hiddenSince !== null) resumedAfterHiddenMs = Date.now() - hiddenSince;
      hiddenSince = null;
      check();
    }

    doc.addEventListener("visibilitychange", function () {
      if (doc.hidden) {
        hiddenSince = Date.now();
      } else {
        resumed();
      }
    });
    win.addEventListener("pageshow", function (event) {
      if (!event.persisted) return;
      resumedAfterHiddenMs = HIDDEN_LIMIT_MS + 1;
      check();
    });
    win.addEventListener("offline", function () {
      offlineSeen = true;
      report("offline", { readyState: latest ? latest.readyState : null });
    });
    win.addEventListener("online", check);
    win.setInterval(check, CHECK_INTERVAL_MS);
  }

  return {
    assess: assess,
    retryDelayMs: retryDelayMs,
    tokenUrl: tokenUrl,
    install: install,
    CLOSED_GRACE_MS: CLOSED_GRACE_MS,
    CONNECTING_LIMIT_MS: CONNECTING_LIMIT_MS,
    HIDDEN_LIMIT_MS: HIDDEN_LIMIT_MS,
  };
});
