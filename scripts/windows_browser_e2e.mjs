import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-browser-"));
mkdirSync(join(root, "RustChrome"));
mkdirSync(join(root, "RustChrome", "userscripts"));
writeFileSync(
  join(root, "RustChrome", "userscripts", "allowed.js"),
  "window.__rustChromeAllowedScript = true;\n",
);
writeFileSync(
  join(root, "RustChrome", "userscripts", "wrong-domain.js"),
  "window.__rustChromeWrongDomainScript = true;\n",
);
writeFileSync(
  join(root, "RustChrome", "userscripts", "legacy.js"),
  "window.__rustChromeLegacyScript = true;\n",
);
writeFileSync(
  join(root, "RustChrome", "userscripts.json"),
  JSON.stringify([
    { name: "allowed", enabled: true, domains: ["127.0.0.1"] },
    { name: "wrong-domain", enabled: true, domains: ["not-this-host.test"] },
  ]),
);
let delayedCompletions = 0;
let loadCount = 0;

const server = createServer((req, res) => {
  if (req.url?.startsWith("/redirect")) {
    res.writeHead(302, { location: "/ok?redirected=1" });
    res.end();
    return;
  }
  if (req.url?.startsWith("/slow")) {
    res.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
    res.write("<!doctype html><title>slow-loading</title>working");
    setTimeout(() => {
      delayedCompletions++;
      if (!res.writableEnded) res.end("<script>document.title='slow-finished'</script>");
    }, 900);
    return;
  }
  if (req.url?.startsWith("/counter")) {
    loadCount++;
    res.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
    res.end(`<!doctype html><title>counter-${loadCount}</title>counter-${loadCount}`);
    return;
  }
  res.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
  res.end("<!doctype html><title>ok-page</title>ok-page");
});

await new Promise((resolvePromise) => server.listen(0, "127.0.0.1", resolvePromise));
const base = `http://127.0.0.1:${server.address().port}`;
const bad = "http://127.0.0.1:1/unreachable";
const portPicker = createServer();
await new Promise((resolvePromise) => portPicker.listen(0, "127.0.0.1", resolvePromise));
const recoverPort = portPicker.address().port;
await new Promise((resolvePromise) => portPicker.close(resolvePromise));
let retryRequests = 0;
const recoverServer = createServer((req, res) => {
  if (req.url === "/recover") retryRequests++;
  res.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
  res.end("<!doctype html><title>retry-recovered</title>retry-recovered");
});
const recoverUrl = `http://127.0.0.1:${recoverPort}/recover`;
const debugPort = 9300 + Math.floor(Math.random() * 500);
const diagnosticsPath = join(root, "diagnostics.jsonl");
const sleep = (ms) => new Promise((resolvePromise) => setTimeout(resolvePromise, ms));

async function until(label, fn, timeout = 15000) {
  const deadline = Date.now() + timeout;
  let last;
  while (Date.now() < deadline) {
    try {
      const value = await fn();
      if (value) return value;
    } catch (error) {
      last = error;
    }
    await sleep(40);
  }
  throw new Error(`timeout: ${label}${last ? `: ${last.message}` : ""}`);
}

async function evaluate(target, expression) {
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  try {
    return await new Promise((resolvePromise, reject) => {
      const timer = setTimeout(() => reject(new Error("CDP evaluation timed out")), 5000);
      ws.onerror = () => reject(new Error("CDP socket error"));
      ws.onopen = () =>
        ws.send(JSON.stringify({
          id: 1,
          method: "Runtime.evaluate",
          params: { expression, awaitPromise: true, returnByValue: true },
        }));
      ws.onmessage = (event) => {
        const response = JSON.parse(event.data);
        if (response.id !== 1) return;
        clearTimeout(timer);
        const failure = response.error ?? response.result.exceptionDetails;
        if (failure) reject(new Error(JSON.stringify(failure)));
        else resolvePromise(response.result.result.value);
      };
    });
  } finally {
    ws.close();
  }
}

async function command(target, method) {
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  try {
    await new Promise((resolvePromise, reject) => {
      const timer = setTimeout(() => reject(new Error(`CDP ${method} timed out`)), 5000);
      ws.onerror = () => resolvePromise();
      ws.onclose = () => resolvePromise();
      ws.onopen = () => ws.send(JSON.stringify({ id: 1, method, params: {} }));
      ws.onmessage = (event) => {
        const response = JSON.parse(event.data);
        if (response.id === 1) {
          clearTimeout(timer);
          resolvePromise();
        }
      };
    });
  } finally {
    ws.close();
  }
}

const targets = async () =>
  (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json())
    .filter((target) => target.type === "page");

async function uiTarget() {
  for (const target of await targets()) {
    if (await evaluate(target, "!!document.getElementById('omnibox')")) return target;
  }
}

const ui = () => until("browser UI", uiTarget, 30000);

async function contentTarget() {
  const uiPage = await uiTarget();
  return (await targets()).find((target) => target.id !== uiPage?.id);
}

const content = () => until("content target", contentTarget);

async function contentTargets() {
  const uiPage = await uiTarget();
  return (await targets()).filter((target) => target.id !== uiPage?.id);
}

async function send(message) {
  return evaluate(
    await ui(),
    `window.chrome.webview.postMessage(${JSON.stringify(message)})`,
  );
}

async function navigate(url) {
  await send({ cmd: "navigate", text: url });
}

let child;
let failed = 0;

function check(ok, label, detail = "") {
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${label}${detail ? ` (${detail})` : ""}`);
}

try {
  child = spawn(exe, [], {
    env: {
      ...process.env,
      LOCALAPPDATA: root,
      RUSTCHROME_DIAGNOSTICS_LOG: diagnosticsPath,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`,
    },
  });
  await ui();

  await navigate(`${base}/redirect`);
  await until("redirect final URL", async () => {
    const target = await content();
    return target.url.startsWith(`${base}/ok?redirected=1`);
  });
  check(true, "redirect chain reaches its final URL");
  const scriptState = await evaluate(
    await content(),
    `({
      allowed: window.__rustChromeAllowedScript === true,
      wrongDomain: "__rustChromeWrongDomainScript" in window,
      legacy: "__rustChromeLegacyScript" in window
    })`,
  );
  check(
    scriptState.allowed && !scriptState.wrongDomain && !scriptState.legacy,
    "userscripts require consent and run only on allowed domains",
    JSON.stringify(scriptState),
  );
  await send({
    cmd: "userscriptpolicy",
    label: "allowed",
    allow: false,
    domains: ["127.0.0.1"],
  });
  await until("disabled userscript removed", async () => {
    const marker = await evaluate(await content(), `"__rustChromeAllowedScript" in window`);
    return marker === false;
  });
  check(true, "disabling a userscript removes it on the next reload");
  await send({
    cmd: "userscriptpolicy",
    label: "allowed",
    allow: true,
    domains: ["127.0.0.1"],
  });
  await until("re-enabled userscript", async () =>
    (await evaluate(await content(), "window.__rustChromeAllowedScript === true")));
  check(true, "explicitly re-enabling a domain-scoped userscript works");

  for (const key of ["strict", "restore_session"]) {
    const before = await evaluate(
      await ui(),
      `document.querySelector('[data-pref="${key}"]').classList.contains("on")`,
    );
    await evaluate(await ui(), `document.querySelector('[data-pref="${key}"]').click()`);
    await until(`${key} toggle on`, async () => {
      const after = await evaluate(
        await ui(),
        `document.querySelector('[data-pref="${key}"]').classList.contains("on")`,
      );
      return after !== before;
    });
    await evaluate(await ui(), `document.querySelector('[data-pref="${key}"]').click()`);
    await until(`${key} toggle restored`, async () => {
      const after = await evaluate(
        await ui(),
        `document.querySelector('[data-pref="${key}"]').classList.contains("on")`,
      );
      return after === before;
    });
    check(true, `${key} settings control is functional`);
  }

  await navigate(`${base}/ok?history=base`);
  await until("base page", async () => (await content()).url.includes("/ok?history=base"));
  const pageBeforeFailure = await content();
  const historyBeforeFailure = await evaluate(pageBeforeFailure, "history.length");

  await navigate(bad);
  const errorPage = await until("genuine network error", async () => {
    const target = await content();
    return (await evaluate(target, "/can.t be reached/i.test(document.body?.innerText || '')")) && target;
  });
  const errorInfo = await evaluate(errorPage, `({
    history: history.length,
    text: document.body.innerText,
    retry: !!document.querySelector("[data-action='retry']")
  })`);
  check(
    errorInfo.history === historyBeforeFailure + 1,
    "genuine error occupies the failed entry without a history-only page",
    `history=${errorInfo.history}/${historyBeforeFailure + 1}`,
  );
  check(
    errorInfo.retry,
    "genuine network error offers Retry",
  );
  check(
    errorInfo.text.includes("connection") || errorInfo.text.includes("connect"),
    "genuine network error has a meaningful diagnostic",
    errorInfo.text.slice(0, 80),
  );

  await send({ cmd: "back" });
  await until("one Back returns to base page", async () => {
    const target = await content();
    return target.url.includes("/ok?history=base");
  }, 4000);
  check(true, "one Back restores the page before the failed navigation");

  await send({ cmd: "forward" });
  await until("Forward returns to the failure entry", async () => {
    const target = await content();
    return await evaluate(target, "/can.t be reached/i.test(document.body?.innerText || '')");
  }, 4000);
  check(true, "Forward restores the genuine failure entry");

  await navigate(recoverUrl);
  await until("retryable genuine error", async () => {
    const target = await content();
    return await evaluate(target, "!!document.querySelector(\"[data-action='retry']\")");
  });
  await new Promise((resolvePromise) =>
    recoverServer.listen(recoverPort, "127.0.0.1", resolvePromise));
  await evaluate(await content(), "document.querySelector(\"[data-action='retry']\").click()");
  await until("Retry succeeds", async () => {
    const target = await content();
    return (await evaluate(target, "document.title")) === "retry-recovered";
  });
  check(retryRequests === 1, "Retry performs one explicit new navigation", `requests=${retryRequests}`);

  await navigate(`${base}/counter`);
  const counterBefore = await until("counter page", async () => {
    const target = await content();
    return target.url.includes("/counter") && (await evaluate(target, "document.title"));
  });
  await send({ cmd: "reload" });
  const counterAfter = await until("counter reload", async () => {
    const title = await evaluate(await content(), "document.title");
    return title !== counterBefore && title;
  });
  check(counterAfter === "counter-2", "Reload creates a fresh document load");

  await navigate(`${base}/ok?stop=base`);
  await until("Stop base page", async () => (await content()).url.includes("/ok?stop=base"));
  await navigate(`${base}/slow?stop=1`);
  await sleep(100);
  await send({ cmd: "stop" });
  await sleep(1200);
  const stoppedTitle = await evaluate(await content(), "document.title");
  check(stoppedTitle !== "slow-finished", "explicit Stop is not silently retried");

  await navigate(`${base}/ok?tab=original`);
  await until("original tab page", async () => (await content()).url.includes("/ok?tab=original"));
  const original = await content();
  await send({ cmd: "newtab" });
  const loadingSelection = await until("foreground tab selects and shows loading", async () => {
    const snapshot = await evaluate(
      await ui(),
      `(() => {
        const tabs = [...document.querySelectorAll("#tabs .tab")];
        const active = tabs.findIndex(tab => tab.classList.contains("active"));
        return {
          ids: tabs.map(tab => Number(tab.dataset.id)),
          active,
          spinner: !!tabs[active]?.querySelector(".spinner"),
          address: document.getElementById("omnibox").value
        };
      })()`,
    );
    return snapshot.active === 1 && snapshot.spinner ? snapshot : false;
  });
  check(
    loadingSelection.address === "",
    "new active tab synchronizes the address bar before its controller is ready",
  );
  const oldVisibility = await evaluate(original, "document.visibilityState");
  check(oldVisibility === "hidden", "foreground creation hides the previous WebView immediately");

  const newTarget = await until("new foreground controller", async () => {
    const pages = await contentTargets();
    return pages.find((target) => target.id !== original.id && target.id);
  });
  await until("new controller visible", async () =>
    (await evaluate(newTarget, "document.visibilityState")) === "visible");
  check(
    (await evaluate(original, "document.visibilityState")) === "hidden",
    "only the selected controller remains visible after creation",
  );

  const originalTabId = loadingSelection.ids[0];
  const newTabId = loadingSelection.ids[1];
  await send({ cmd: "bookmarktab", id: originalTabId });
  const bookmarkNode = await until("bookmark created from tab command", async () => {
    const state = await evaluate(await ui(), "window.__rustChromeState");
    return state.bookmark_tree.find((node) => node.url?.includes("/ok?tab=original"));
  });
  await send({ cmd: "bookmarkfavorite", target: bookmarkNode.id, allow: true });
  await until("bookmark favorite enabled", async () => {
    const state = await evaluate(await ui(), "window.__rustChromeState");
    return state.bookmark_tree.some((node) =>
      node.id === bookmarkNode.id && node.favorite);
  });
  await send({
    cmd: "setpref",
    key: "new_tab_shortcuts",
    value: [{ title: "Daily", url: `${base}/ok?shortcut=1` }],
  });
  await send({
    cmd: "setpref",
    key: "shortcuts",
    value: { new_tab: "Alt+N" },
  });
  const newTabReady = await until("custom new-tab shortcuts and favorites", async () => {
    return await evaluate(newTarget, `(() => {
      const links = [...document.querySelectorAll(".shortcut")];
      return links.some(link => link.textContent.includes("Daily")) &&
        links.some(link => link.textContent.includes("ok")) && links.length;
    })()`);
  });
  check(newTabReady >= 2, "new tab renders configured local shortcuts and favorite websites");
  const shortcutBefore = await evaluate(
    await ui(),
    "document.querySelectorAll('#tabs .tab').length",
  );
  await evaluate(
    await ui(),
    `document.dispatchEvent(new KeyboardEvent("keydown", {
      key: "n", altKey: true, bubbles: true
    }))`,
  );
  const shortcutAfter = await until("custom keyboard shortcut", async () => {
    const count = await evaluate(
      await ui(),
      "document.querySelectorAll('#tabs .tab').length",
    );
    return count > shortcutBefore && count;
  });
  check(shortcutAfter === shortcutBefore + 1, "custom keyboard shortcuts dispatch one browser action");
  const shortcutActiveId = await evaluate(
    await ui(),
    "Number(document.querySelector('#tabs .tab.active')?.dataset.id || 0)",
  );
  await send({ cmd: "closetab", id: shortcutActiveId });
  await send({ cmd: "activate", id: newTabId });
  const settingCategories = await evaluate(
    await ui(),
    "document.querySelectorAll('[data-settings-section]').length",
  );
  check(settingCategories >= 13, "settings expose all requested categories", `categories=${settingCategories}`);

  await navigate(`${base}/ok?tab=new`);
  await until("new tab URL", async () => {
    const current = (await targets()).find((target) => target.id === newTarget.id);
    return current?.url.includes("/ok?tab=new");
  });
  const synced = await evaluate(
    await ui(),
    `({
      address: document.getElementById("omnibox").value,
      active: [...document.querySelectorAll("#tabs .tab")].findIndex(t => t.classList.contains("active"))
    })`,
  );
  check(
    synced.address.includes("/ok?tab=new") && synced.active === 1,
    "selected content, tab and address bar stay synchronized",
  );

  await evaluate(
    await ui(),
    `document.querySelectorAll("#tabs .tab")[0].click()`,
  );
  await until("original tab visible after click", async () =>
    (await evaluate(original, "document.visibilityState")) === "visible");
  const switchedAwayHidden = await until(
    "switched-away tab hidden",
    async () => (await evaluate(newTarget, "document.visibilityState")) === "hidden",
    1000,
  );
  check(
    switchedAwayHidden,
    "switching tabs hides the previous content immediately",
  );

  for (let index = 0; index < 3; index++) {
    await send({ cmd: "newtab" });
    await sleep(40);
  }
  const ids = await evaluate(
    await ui(),
    `[...document.querySelectorAll("#tabs .tab")].map(t => Number(t.dataset.id))`,
  );
  await send({ cmd: "activate", id: ids[2] });
  await sleep(80);
  await send({ cmd: "closetab", id: ids[0] });
  await sleep(120);
  const activeAfterLeftClose = await evaluate(
    await ui(),
    `Number(document.querySelector("#tabs .tab.active")?.dataset.id || 0)`,
  );
  check(
    activeAfterLeftClose === ids[2],
    "closing a tab left of the active tab preserves the active ID",
  );

  const contextTabId = activeAfterLeftClose;
  await evaluate(
    await ui(),
    `document.querySelector("#tabs .tab.active").dispatchEvent(
      new MouseEvent("contextmenu", { bubbles: true, clientX: 40, clientY: 40 })
    )`,
  );
  const contextLabels = await evaluate(
    await ui(),
    `[...document.querySelectorAll("#panel-tab-context .item")].map(item => item.textContent)`,
  );
  check(
    [
      "Reload", "Duplicate tab", "Pin tab", "Mute tab", "Close other tabs",
      "Close tabs to the right", "Bookmark tab", "Copy page URL",
    ].every((label) => contextLabels.includes(label)),
    "tab right-click menu exposes complete tab actions",
  );
  await evaluate(
    await ui(),
    `document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))`,
  );

  await send({ cmd: "mutetab", id: contextTabId, allow: true });
  const muted = await until("target tab muted", async () => {
    const tabs = await evaluate(await ui(), "window.__rustChromeState.tabs");
    return tabs.find((tab) => tab.id === contextTabId)?.muted;
  });
  check(muted, "mute affects only the requested tab");
  await send({ cmd: "mutetab", id: contextTabId, allow: false });
  await send({ cmd: "duplicatetab", id: contextTabId });
  const duplicate = await until("duplicated tab active", async () => {
    const tabs = await evaluate(await ui(), "window.__rustChromeState.tabs");
    return tabs.find((tab) => tab.active && tab.id !== contextTabId);
  });
  check(
    duplicate && duplicate.url === (await evaluate(await ui(),
      `window.__rustChromeState.tabs.find(tab => tab.id === ${contextTabId}).url`)),
    "duplicate tab preserves the target URL with a new ID",
  );
  await send({ cmd: "tabpin", id: duplicate.id, allow: true });
  await send({ cmd: "closeothers", id: duplicate.id });
  const onlyPinned = await until("close others protects pinned target", async () => {
    const tabs = await evaluate(await ui(), "window.__rustChromeState.tabs");
    return tabs.length === 1 && tabs[0].id === duplicate.id && tabs[0].pinned && tabs;
  });
  check(onlyPinned.length === 1, "Close other tabs preserves the pinned target");
  await send({ cmd: "tabpin", id: duplicate.id, allow: false });

  await send({ cmd: "newtab" });
  await send({ cmd: "newtab" });
  const rightIds = await until("right-close tabs ready", async () => {
    const tabs = await evaluate(await ui(), "window.__rustChromeState.tabs");
    return tabs.length === 3 && tabs.map((tab) => tab.id);
  });
  await send({ cmd: "tabpin", id: rightIds[2], allow: true });
  await send({ cmd: "closeright", id: rightIds[0] });
  const rightClose = await until("right close protects pinned tab", async () => {
    const tabs = await evaluate(await ui(), "window.__rustChromeState.tabs");
    return tabs.length === 2 &&
      tabs.some((tab) => tab.id === rightIds[2] && tab.pinned) &&
      tabs;
  });
  check(
    rightClose.every((tab) => tab.id !== rightIds[1]),
    "Close tabs to the right skips pinned tabs",
  );
  await send({ cmd: "tabpin", id: rightIds[2], allow: false });

  for (let cycle = 0; cycle < 10; cycle++) {
    await send({ cmd: "newtab" });
    await until("rapid tab appears", async () => {
      const tabs = await evaluate(
        await ui(),
        `[...document.querySelectorAll("#tabs .tab")].map(t => Number(t.dataset.id))`,
      );
      return tabs.length > 2;
    });
    await evaluate(
      await ui(),
      `document.querySelector("#tabs .tab:last-child .close").click()`,
    );
  }
  await sleep(500);
  const visibleCount = await (async () => {
    let visible = 0;
    for (const target of await contentTargets()) {
      try {
        if ((await evaluate(target, "document.visibilityState")) === "visible") visible++;
      } catch {}
    }
    return visible;
  })();
  check(visibleCount === 1, "rapid create/close leaves exactly one visible content controller", `visible=${visibleCount}`);

  const uiPage = await ui();
  await evaluate(uiPage, `location.href = ${JSON.stringify(`${base}/untrusted-ui`)}`);
  await sleep(250);
  const trustedUi = await until("privileged UI remains local after rejected navigation", async () => {
    const target = await uiTarget();
    return target?.id === uiPage.id && target;
  });
  check(
    trustedUi.url === "https://rustchrome.internal/chrome.html",
    "privileged chrome rejects external navigation",
    trustedUi.url,
  );

  const visibleTarget = await until("visible controller before crash", async () => {
    for (const target of (await targets()).filter((entry) => entry.id !== uiPage.id)) {
      if (await evaluate(target, "document.visibilityState === 'visible'")) return target;
    }
  });
  const crashId = visibleTarget.id;
  const crashUrl = visibleTarget.url;
  await evaluate(
    visibleTarget,
    `(() => {
      try { window.chrome?.webview?.postMessage({cmd: "quit"}); } catch {}
      return true;
    })()`,
  );
  await sleep(200);
  check(
    !!(await uiTarget()),
    "ordinary page content cannot dispatch privileged commands",
  );
  await command(visibleTarget, "Page.crash").catch(() => {});
  const recovered = await until("renderer controller recovery", async () => {
    const replacement = (await targets()).find(
      (target) =>
        target.id !== uiPage.id &&
        target.id !== crashId &&
        target.url === crashUrl,
    );
    if (!replacement) return false;
    const ready = await evaluate(
      replacement,
      "document.visibilityState === 'visible' && document.readyState === 'complete'",
    );
    return ready && replacement;
  }, 20000);
  check(recovered.id !== crashId, "renderer crash recreates the failed controller once");
  const recoveredId = recovered.id;
  await command(recovered, "Page.crash").catch(() => {});
  const recoveredAgain = await until("second independent renderer recovery", async () => {
    const replacement = (await targets()).find(
      (target) =>
        target.id !== uiPage.id &&
        target.id !== crashId &&
        target.id !== recoveredId &&
        target.url === crashUrl,
    );
    if (!replacement) return false;
    const ready = await evaluate(
      replacement,
      "document.visibilityState === 'visible' && document.readyState === 'complete'",
    );
    return ready && replacement;
  }, 20000);
  check(
    recoveredAgain.id !== recoveredId,
    "a later independent renderer crash recovers again",
  );

  const diagnosticLines = readFileSync(diagnosticsPath, "utf8").trim().split("\n");
  const diagnosticRecords = diagnosticLines.map((line) => JSON.parse(line));
  check(diagnosticRecords.length > 0, "lifecycle diagnostics are written");
  check(
    diagnosticRecords.every(
      (record) =>
        Object.keys(record).sort().join(",") ===
        "code,event,secondary,tab_id,timestamp_unix_s",
    ) &&
      !diagnosticLines.some((line) => /https?:|cookie|header|document/i.test(line)),
    "lifecycle diagnostics contain no URL or page data",
  );
} catch (error) {
  failed++;
  console.error(`FAIL ${error.message}`);
  if (existsSync(diagnosticsPath)) {
    console.error(readFileSync(diagnosticsPath, "utf8"));
  }
} finally {
  if (child?.exitCode === null) {
    execFileSync("powershell", [
      "-NoProfile",
      "-Command",
      `(Get-Process -Id ${child.pid}).CloseMainWindow() | Out-Null`,
    ]);
    await until("RustChrome exit", () => child.exitCode !== null, 15000)
      .catch(() => child.kill());
  }
  server.close();
  if (recoverServer.listening) await new Promise((resolvePromise) => recoverServer.close(resolvePromise));
  await sleep(500);
  try {
    rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  } catch {
    console.warn(`could not remove ${root}`);
  }
}

console.log(
  failed ? `${failed} navigation check(s) failed` : "all navigation checks passed",
);
process.exit(failed ? 1 : 0);
