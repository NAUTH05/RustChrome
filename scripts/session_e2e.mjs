// Session persistence regression test for the Windows build (Node 22+).
//
//   node scripts/session_e2e.mjs [path\to\rustchrome.exe]
//
// Drives the real executable over the DevTools protocol against a throwaway
// %LOCALAPPDATA%, restarting it between steps. Close RustChrome first: it only
// allows one instance.

import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-session-"));
const dataDir = join(root, "RustChrome");
mkdirSync(dataDir);

const server = createServer((req, res) => {
  if (req.url?.startsWith("/redirect-session")) {
    res.writeHead(302, { location: "/redirected-final" });
    res.end();
    return;
  }
  res.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
  res.end("<!doctype html><title>session test</title>");
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const site = `http://127.0.0.1:${server.address().port}/`;
const debugPort = 9000 + Math.floor(Math.random() * 900);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, fn, timeout = 30000) {
  const end = Date.now() + timeout;
  let last;
  while (Date.now() < end) {
    try {
      const v = await fn();
      if (v) return v;
    } catch (e) {
      last = e;
    }
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${what}${last ? `: ${last.message}` : ""}`);
}

async function evaluate(target, expression) {
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  try {
    return await new Promise((ok, fail) => {
      const timer = setTimeout(() => fail(new Error("evaluate timed out")), 5000);
      ws.onerror = () => fail(new Error("DevTools socket error"));
      ws.onopen = () =>
        ws.send(JSON.stringify({
          id: 1,
          method: "Runtime.evaluate",
          params: { expression, awaitPromise: true, returnByValue: true },
        }));
      ws.onmessage = (m) => {
        const reply = JSON.parse(m.data);
        if (reply.id !== 1) return;
        clearTimeout(timer);
        const bad = reply.error ?? reply.result.exceptionDetails;
        bad ? fail(new Error(JSON.stringify(bad))) : ok(reply.result.result.value);
      };
    });
  } finally {
    ws.close();
  }
}

const targets = async () =>
  (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json()).filter((t) => t.type === "page");

async function uiTarget() {
  for (const t of await targets()) {
    if (await evaluate(t, "!!document.getElementById('omnibox')")) return t;
  }
}

const siteTarget = () =>
  until("the test page", async () => {
    const t = (await targets()).find((x) => x.url === site);
    return t && (await evaluate(t, "document.readyState === 'complete'")) && t;
  });

let child;

async function launch(keepSession) {
  if (keepSession !== undefined) {
    writeFileSync(
      join(dataDir, "prefs.json"),
      JSON.stringify({ keep_session: keepSession, setup_seen: true }),
    );
  }
  child = spawn(exe, [], {
    env: {
      ...process.env,
      LOCALAPPDATA: root,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`,
    },
  });
  await until("the browser UI", uiTarget);
}

const send = async (msg) =>
  evaluate(await until("the browser UI", uiTarget), `window.chrome.webview.postMessage(${JSON.stringify(msg)})`);

async function visit() {
  await until("the test page to open", async () => {
    if ((await targets()).some((t) => t.url === site)) return true;
    await send({ cmd: "navigate", text: site });
    await sleep(500);
  });
  return siteTarget();
}

const DB = `new Promise((ok, fail) => {
  const r = indexedDB.open("rc", 1);
  r.onupgradeneeded = () => r.result.createObjectStore("s");
  r.onsuccess = () => ok(r.result);
  r.onerror = () => fail(r.error);
})`;

async function writeData() {
  await evaluate(await visit(), `(async () => {
    document.cookie = "login=yes; max-age=3600; path=/";
    localStorage.setItem("login", "yes");
    const db = await ${DB};
    await new Promise((ok) => {
      const tx = db.transaction("s", "readwrite");
      tx.objectStore("s").put("yes", "login");
      tx.oncomplete = ok;
    });
    db.close();
  })()`);
}

async function readData() {
  return evaluate(await visit(), `(async () => {
    const db = await ${DB};
    const idb = await new Promise((ok) => {
      const r = db.transaction("s").objectStore("s").get("login");
      r.onsuccess = () => ok(r.result === "yes");
    });
    db.close();
    return [document.cookie.includes("login=yes"), localStorage.getItem("login") === "yes", idb].join();
  })()`);
}

const webviewProcesses = () =>
  execFileSync("powershell", [
    "-NoProfile",
    "-Command",
    `@(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like '*${root.split("\\").pop()}*' }).Count`,
  ]).toString().trim();

// "window" is the title-bar close button, "menu" is Quit in the browser menu.
async function close(how = "window") {
  if (child?.killed || child?.exitCode !== null) return;
  if (how === "menu") {
    await send({ cmd: "quit" }).catch(() => {});
  } else {
    execFileSync("powershell", ["-NoProfile", "-Command", `(Get-Process -Id ${child.pid}).CloseMainWindow() | Out-Null`]);
  }
  await until("RustChrome to exit", () => child.exitCode !== null);
  // The engine writes to disk from its own processes.
  await until("WebView2 to exit", () => webviewProcesses() === "0");
}

const KEPT = "true,true,true";
const GONE = "false,false,false";
let failed = 0;

async function expectData(expected, label) {
  const got = await readData();
  const ok = got === expected;
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${label} (cookie,localStorage,indexedDB = ${got})`);
}

try {
  await launch(true);
  await writeData();
  await close();
  await launch();
  await expectData(KEPT, "Standard: data survives closing the window");
  await close("menu");
  await launch();
  await expectData(KEPT, "Standard: data survives menu Quit");
  await close();

  await launch();
  await expectData(KEPT, "Standard: data survives a third consecutive restart");
  await close();

  for (const how of ["window", "menu"]) {
    await launch(true);
    await writeData();
    await close();
    await launch(false);
    await close(how);
    await launch(true);
    await expectData(KEPT, `Private: exit by ${how} preserves Standard data`);
    await close();
  }

  await launch(false);
  await writeData();
  await expectData(KEPT, "Private: data is usable during the run");
  await close();
  await launch();
  await expectData(GONE, "Private: nothing survives a restart");
  await close();

  await launch(true);
  await expectData(KEPT, "Standard: prior Standard data remains while Private was used");
  await close();
  const standardSnapshot = JSON.parse(readFileSync(join(dataDir, "session.json"), "utf8"));
  await launch(false);
  await visit();
  const duringPrivate = JSON.parse(readFileSync(join(dataDir, "session.json"), "utf8"));
  await close();
  const afterPrivate = JSON.parse(readFileSync(join(dataDir, "session.json"), "utf8"));
  const sessionUnchanged =
    JSON.stringify(duringPrivate) === JSON.stringify(standardSnapshot) &&
    JSON.stringify(afterPrivate) === JSON.stringify(standardSnapshot);
  if (!sessionUnchanged) failed++;
  console.log(`${sessionUnchanged ? "ok  " : "FAIL"} Private: session metadata is not persisted`);

  await launch(false);
  await send({ cmd: "setpref", key: "autoclear", value: false });
  await sleep(1000);
  await writeData();
  await close();
  const saved = JSON.parse(readFileSync(join(dataDir, "prefs.json"), "utf8"));
  const synced = saved.keep_session === true && saved.autoclear === false;
  if (!synced) failed++;
  console.log(`${synced ? "ok  " : "FAIL"} Clear data on exit off selects Standard Session`);
  await launch();
  await expectData(KEPT, "Private to Standard: open tabs move to the persistent profile");

  await send({ cmd: "setpref", key: "keep_session", value: false });
  await sleep(1000);
  const privateTabCount = await evaluate(
    await uiTarget(),
    "window.__rustChromeState.tabs.length",
  );
  if (privateTabCount !== 1) failed++;
  console.log(`${privateTabCount === 1 ? "ok  " : "FAIL"} Standard to Private creates exactly one startup tab`);
  await expectData(GONE, "Standard to Private: open tabs move to the InPrivate profile");
  await close();
  await launch(true);
  await expectData(KEPT, "Standard to Private: exit preserves the Standard profile");
  await close();

  await launch(true);
  await writeData();
  await send({ cmd: "newidentity" });
  await until("New identity to close the tab", async () => !(await targets()).some((t) => t.url === site), 4000);
  await expectData(GONE, "Standard: New identity wipes Standard data");
  await close();
  await launch(true);
  await expectData(GONE, "Standard: data stays wiped after New identity");
  await close();

  await launch(true);
  await writeData();
  await close();
  await launch(false);
  await writeData();
  await send({ cmd: "newidentity" });
  await until("Private New identity to close the tab", async () => !(await targets()).some((t) => t.url === site), 4000);
  await expectData(GONE, "Private: New identity wipes Private data");
  await close();
  await launch(true);
  await expectData(KEPT, "Private: New identity preserves Standard data");
  await close();

  writeFileSync(
    join(dataDir, "session.json"),
    JSON.stringify({
      version: 1,
      dirty: true,
      tabs: [
        `${site}?restore=0`,
        `${site}?restore=1`,
        `${site}?restore=2`,
      ],
      closed: [],
      active: 1,
    }),
  );
  await launch(true);
  const restored = await until("crash tabs restored lazily", async () => {
    const ui = await uiTarget();
    const tabs = await evaluate(
      ui,
      `[...document.querySelectorAll("#tabs .tab")].map(t => ({
        id: Number(t.dataset.id),
        active: t.classList.contains("active")
      }))`,
    );
    const pages = await targets();
    return tabs.length === 3 && tabs.findIndex((tab) => tab.active) === 1 &&
      pages.length === 2
      ? { ui, tabs }
      : false;
  });
  const activeAddress = await evaluate(
    restored.ui,
    `document.getElementById("omnibox").value`,
  );
  const lazyRestoreOk =
    activeAddress.includes("restore=1") && restored.tabs[1].active;
  if (!lazyRestoreOk) failed++;
  console.log(`${lazyRestoreOk ? "ok  " : "FAIL"} Crash restore creates only the saved active controller`);

  const pinnedId = restored.tabs[1].id;
  await send({ cmd: "tabpin", id: pinnedId, allow: true });
  await until("tab pinned", async () =>
    (await evaluate(restored.ui, "window.__rustChromeState.tabs")).find(
      (tab) => tab.id === pinnedId,
    )?.pinned);
  await send({ cmd: "closetab", id: pinnedId });
  const protectedPinned = await evaluate(
    restored.ui,
    "window.__rustChromeState.tabs.some(tab => tab.id === " + pinnedId + ")",
  );
  if (!protectedPinned) failed++;
  console.log(`${protectedPinned ? "ok  " : "FAIL"} Pinned tabs cannot be closed accidentally`);
  await close();

  await launch();
  const pinnedStartup = await until("pinned startup restore", async () => {
    const ui = await uiTarget();
    const tabs = await evaluate(ui, "window.__rustChromeState?.tabs || []");
    const pages = await targets();
    return tabs.filter((tab) => tab.pinned).length === 1 &&
      tabs.length === 2 &&
      pages.length === 2
      ? { ui, tabs }
      : false;
  });
  if (pinnedStartup.tabs[0].pinned !== true) failed++;
  console.log(`${pinnedStartup.tabs[0].pinned ? "ok  " : "FAIL"} Standard startup restores a pinned tab before the new tab`);
  await send({ cmd: "tabpin", id: pinnedStartup.tabs[0].id, allow: false });
  await send({
    cmd: "setpref",
    key: "startup_urls",
    value: [
      `${site}?startup=specific`,
      `${site}?startup=specific`,
      "javascript:alert(1)",
    ],
  });
  await send({ cmd: "setpref", key: "startup_mode", value: "specific_page" });
  await sleep(300);
  await close();
  await launch();
  const specific = await until("specific startup page", async () => {
    const ui = await uiTarget();
    const tabs = await evaluate(ui, "window.__rustChromeState?.tabs || []");
    const address = await evaluate(ui, "document.getElementById('omnibox').value");
    return tabs.length === 1 && address.includes("startup=specific")
      ? tabs
      : false;
  });
  console.log(`ok   Specific startup validates and de-duplicates URLs (${specific.length} tab)`);
  await send({
    cmd: "setpref",
    key: "startup_urls",
    value: [`${site}?startup=0`, `${site}?startup=1`],
  });
  await send({ cmd: "setpref", key: "startup_mode", value: "multiple_pages" });
  await sleep(300);
  await close();
  await launch();
  const multiple = await until("multiple startup pages", async () => {
    const ui = await uiTarget();
    const tabs = await evaluate(ui, "window.__rustChromeState?.tabs || []");
    const pages = await targets();
    return tabs.length === 2 &&
      tabs[0].active &&
      pages.length === 2
      ? tabs
      : false;
  });
  if (multiple.length !== 2) failed++;
  console.log(`${multiple.length === 2 ? "ok  " : "FAIL"} Multiple startup pages create metadata lazily with one active controller`);
  await send({ cmd: "setpref", key: "startup_mode", value: "continue" });
  await send({ cmd: "activate", id: multiple[1].id });
  await sleep(300);
  await close();
  await launch();
  const continued = await until("continued startup session", async () => {
    const ui = await uiTarget();
    const tabs = await evaluate(ui, "window.__rustChromeState?.tabs || []");
    const pages = await targets();
    return tabs.length === 2 &&
      tabs[1].active &&
      pages.length === 2
      ? tabs
      : false;
  });
  if (!continued[1].active) failed++;
  console.log(`${continued[1].active ? "ok  " : "FAIL"} Continue mode restores the active tab and stays lazy`);
  await send({ cmd: "newtab" });
  const blank = await until("active blank tab", async () => {
    const state = await evaluate(await uiTarget(), "window.__rustChromeState");
    const active = state?.tabs?.find((tab) => tab.active);
    return active && active.url === "" ? active : false;
  });
  await sleep(800);
  await close();
  await launch();
  const blankRestored = await until("active blank tab restored", async () => {
    const ui = await uiTarget();
    const state = await evaluate(ui, "window.__rustChromeState");
    const active = state?.tabs?.find((tab) => tab.active);
    return active && active.url === "" && state;
  });
  if (!blankRestored) failed++;
  console.log(`${blankRestored ? "ok  " : "FAIL"} Continue mode restores an active New Tab record`);
  await close();

  await launch(false);
  const privateTab = await until("Private tab before pin", async () => {
    const ui = await uiTarget();
    return (await evaluate(ui, "window.__rustChromeState?.tabs || []")).find((tab) => tab.active);
  });
  await send({ cmd: "tabpin", id: privateTab.id, allow: true });
  await close();
  await launch(true);
  const privatePinGone = await until("Private pin not restored", async () => {
    const ui = await uiTarget();
    const tabs = await evaluate(ui, "window.__rustChromeState?.tabs || []");
    return tabs.length > 0 && !tabs.some((tab) => tab.pinned) && true;
  });
  console.log(`${privatePinGone ? "ok  " : "FAIL"} Private pinned tabs are temporary and never restore`);

  await visit();
  await send({ cmd: "navigate", text: `${site}redirect-session` });
  await until("redirect final URL", async () => {
    const current = (await targets()).find((target) =>
      target.url.endsWith("/redirected-final"));
    return current && current.url;
  });
  await new Promise((resolveExit) => {
    child.once("exit", resolveExit);
    child.kill();
  });
  const redirectedSession = JSON.parse(
    readFileSync(join(dataDir, "session.json"), "utf8"),
  );
  const persistedFinal = redirectedSession.tab_records?.some((tab) =>
    tab.url.endsWith("/redirected-final"));
  if (!persistedFinal) failed++;
  console.log(`${persistedFinal ? "ok  " : "FAIL"} Crash restore persists the committed redirect URL`);
  await close();
} catch (e) {
  failed++;
  console.error(`FAIL ${e.message}`);
} finally {
  if (child && child.exitCode === null) child.kill();
  server.close();
  await sleep(1000);
  try {
    rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 });
  } catch {
    console.warn(`could not remove ${root}`);
  }
}

console.log(failed ? `${failed} check(s) failed` : "all session checks passed");
process.exit(failed ? 1 : 0);
