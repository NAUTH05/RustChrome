import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-bookmarks-"));
const data = join(root, "RustChrome");
mkdirSync(data);
writeFileSync(
  join(data, "prefs.json"),
  JSON.stringify({ keep_session: true, setup_seen: true }),
);
const legacy = Array.from({ length: 80 }, (_, index) => ({
  title: `Bookmark ${String(index + 1).padStart(2, "0")}`,
  url: `https://example.test/${index + 1}`,
}));
writeFileSync(join(data, "bookmarks.json"), JSON.stringify(legacy));

const server = createServer((request, response) => {
  if (request.url === "/icon.png") {
    response.writeHead(200, {
      "content-type": "image/png",
      "cache-control": "no-store",
    });
    response.end(Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
      "base64",
    ));
    return;
  }
  response.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
  response.end("<!doctype html><title>bookmark icon</title><link rel=icon href=/icon.png>");
});
await new Promise((resolvePromise) => server.listen(0, "127.0.0.1", resolvePromise));
const base = `http://127.0.0.1:${server.address().port}`;
const debugPort = 9800 + Math.floor(Math.random() * 200);
const sleep = (ms) => new Promise((resolvePromise) => setTimeout(resolvePromise, ms));

async function until(label, fn, timeout = 20000) {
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

async function command(target, method, params = {}) {
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  try {
    return await new Promise((resolvePromise, reject) => {
      const timer = setTimeout(() => reject(new Error("CDP command timed out")), 7000);
      ws.onerror = () => reject(new Error("CDP socket error"));
      ws.onopen = () => ws.send(JSON.stringify({ id: 1, method, params }));
      ws.onmessage = (event) => {
        const response = JSON.parse(event.data);
        if (response.id !== 1) return;
        clearTimeout(timer);
        if (response.error) reject(new Error(JSON.stringify(response.error)));
        else resolvePromise(response.result);
      };
    });
  } finally {
    ws.close();
  }
}

async function evaluate(target, expression) {
  const result = await command(target, "Runtime.evaluate", {
    expression,
    awaitPromise: true,
    returnByValue: true,
    userGesture: true,
  });
  if (result.exceptionDetails) {
    throw new Error(JSON.stringify(result.exceptionDetails));
  }
  return result.result.value;
}

const targets = async () =>
  (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json())
    .filter((target) => target.type === "page");

async function ui() {
  return until("browser UI", async () => {
    for (const target of await targets()) {
      if (await evaluate(target, "!!document.getElementById('omnibox')")) return target;
    }
  }, 30000);
}

const send = async (message) =>
  evaluate(await ui(), `window.chrome.webview.postMessage(${JSON.stringify(message)})`);

let failed = 0;
function check(ok, label, detail = "") {
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${label}${detail ? ` (${detail})` : ""}`);
}

const child = spawn(exe, [], {
  env: {
    ...process.env,
    LOCALAPPDATA: root,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`,
  },
});

try {
  const chrome = await ui();
  const migrated = await until("legacy bookmark migration", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state?.bookmark_tree?.length === 80 && state;
  });
  check(
    migrated.bookmarks.length === 80,
    "legacy bookmarks migrate without loss",
    `count=${migrated.bookmarks.length}`,
  );
  check(
    existsSync(join(data, "bookmarks.json.bak")),
    "legacy bookmark file is backed up before migration",
  );

  await evaluate(chrome, `document.getElementById("bookmarks").style.width = "420px"`);
  await sleep(200);
  const narrow = await evaluate(chrome, `(() => {
    const visible = [...document.querySelectorAll("#bookmark-items > .bm")]
      .filter(button => !button.classList.contains("hidden")).length;
    return {
      visible,
      hidden: document.querySelectorAll("#bookmark-items > .bm.hidden").length,
      overflow: !document.getElementById("bookmark-overflow").classList.contains("hidden"),
    };
  })()`);
  check(
    narrow.visible > 0 && narrow.hidden > 0 && narrow.overflow,
    "bookmark bar overflows responsively at narrow width",
    JSON.stringify(narrow),
  );
  await evaluate(chrome, `document.getElementById("bookmark-overflow").click()`);
  const overflowCount = await evaluate(
    chrome,
    `document.querySelectorAll("#panel-bookmarks > .item").length`,
  );
  check(overflowCount === narrow.hidden, "overflow menu exposes every hidden top-level bookmark");
  const overflowScrollable = await evaluate(
    chrome,
    `document.getElementById("panel-bookmarks").scrollHeight >
      document.getElementById("panel-bookmarks").clientHeight`,
  );
  check(overflowScrollable, "bookmark overflow menu scrolls vertically");
  await evaluate(chrome, `document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))`);
  check(
    await evaluate(chrome, `document.getElementById("panel-bookmarks").classList.contains("hidden")`),
    "Escape closes bookmark overflow",
  );

  await evaluate(chrome, `document.getElementById("bookmarks").style.width = "1100px"`);
  await command(chrome, "Emulation.setDeviceMetricsOverride", {
    width: 1600,
    height: 800,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await sleep(200);
  const wide = await evaluate(chrome,
    `document.querySelectorAll("#bookmark-items > .bm.hidden").length`);
  check(wide < narrow.hidden, "bookmark visibility recalculates after resize", `hidden=${wide}`);
  await command(chrome, "Emulation.clearDeviceMetricsOverride");
  await sleep(100);

  await command(chrome, "Emulation.setDeviceMetricsOverride", {
    width: 700,
    height: 500,
    deviceScaleFactor: 2,
    mobile: false,
  });
  await sleep(150);
  const dpi = await evaluate(chrome,
    `getComputedStyle(document.getElementById("bookmark-items")).width`);
  check(!!dpi && dpi !== "0px", "bookmark layout remains measurable at 2x DPI", dpi);
  await command(chrome, "Emulation.clearDeviceMetricsOverride");

  await send({ cmd: "bookmarkfolder", text: "Project" });
  const folder = await until("bookmark folder", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state.bookmark_tree.find((node) => node.title === "Project");
  });
  check(!!folder && !folder.url, "bookmark folders can be created");
  await send({
    cmd: "bookmarkcreate",
    parent: folder.id,
    text: "Favicon site",
    url: `${base}/`,
  });
  const created = await until("nested bookmark", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    const current = state.bookmark_tree.find((node) => node.id === folder.id);
    return current?.children?.find((node) => node.title === "Favicon site");
  });
  check(created.url === `${base}/`, "bookmarks can be added inside nested folders");

  await send({ cmd: "navigate", text: `${base}/` });
  const favicon = await until("local favicon cache", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    const current = state.bookmark_tree
      .flatMap((node) => node.children || [])
      .find((node) => node.id === created.id);
    return current?.favicon?.startsWith("https://rustchrome.internal/favicons/") && current.favicon;
  }, 30000);
  check(favicon.endsWith(".png"), "bookmarked favicons are cached locally", favicon);

  await send({
    cmd: "bookmarkedit",
    target: created.id,
    text: "Renamed site",
    url: `${base}/renamed`,
  });
  const edited = await until("bookmark edit", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    const node = state.bookmark_tree
      .flatMap((item) => item.children || [])
      .find((item) => item.id === created.id);
    return node?.title === "Renamed site" && node;
  });
  check(edited.url.endsWith("/renamed"), "bookmark title and URL can be edited");

  await send({ cmd: "bookmarkrename", target: folder.id, text: "Renamed folder" });
  const renamedFolder = await until("folder rename", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state.bookmark_tree.find((node) => node.id === folder.id)?.title === "Renamed folder";
  });
  check(renamedFolder, "bookmark folders can be renamed");

  await send({ cmd: "bookmarkmove", target: created.id, parent: undefined, position: 0 });
  const moved = await until("bookmark move", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state.bookmark_tree[0]?.id === created.id;
  });
  check(moved, "bookmarks can move between folders through stable IDs");

  await send({ cmd: "bookmarkdelete", target: created.id });
  const removed = await until("bookmark delete", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return !state.bookmark_tree.some((node) => node.id === created.id);
  });
  check(removed, "bookmarks can be deleted without affecting sibling data");
  check(
    (await evaluate(chrome, "window.__rustChromeState.bookmarks.length")) === 80,
    "bookmark management preserves existing bookmark count",
  );

  const stored = JSON.parse(readFileSync(join(data, "bookmarks.json"), "utf8"));
  check(stored.version === 2 && Array.isArray(stored.roots), "bookmark migration writes version 2 tree");
} catch (error) {
  failed++;
  console.error(`FAIL ${error.message}`);
} finally {
  if (child.exitCode === null) {
    execFileSync("powershell", [
      "-NoProfile",
      "-Command",
      `(Get-Process -Id ${child.pid}).CloseMainWindow() | Out-Null`,
    ]);
    await until("RustChrome exit", () => child.exitCode !== null, 15000)
      .catch(() => child.kill());
  }
  server.close();
  await sleep(300);
  rmSync(root, { recursive: true, force: true });
}

console.log(failed ? `${failed} bookmark check(s) failed` : "all bookmark checks passed");
process.exit(failed ? 1 : 0);
