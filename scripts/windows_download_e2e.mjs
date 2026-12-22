import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-downloads-"));
const data = join(root, "RustChrome");
const downloadDir = join(root, "Chosen Downloads");
mkdirSync(data);
mkdirSync(downloadDir);
writeFileSync(
  join(data, "prefs.json"),
  JSON.stringify({
    keep_session: true,
    setup_seen: true,
    download_dir: downloadDir,
  }),
);

const payload = Buffer.alloc(4 * 1024 * 1024, 0x5a);
const server = createServer((request, response) => {
  if (!request.url?.startsWith("/file/")) {
    response.writeHead(404);
    response.end();
    return;
  }
  const dangerous = request.url?.includes("/dangerous");
  const filename = dangerous ? "invoice.gpj.exe" : `${request.url.split("/").pop()}.bin`;
  response.writeHead(200, {
    "content-type": "application/octet-stream",
    "content-disposition": `attachment; filename="${filename}"`,
    "content-length": payload.length,
    "cache-control": "no-store",
  });
  let offset = 0;
  const write = () => {
    if (response.writableEnded) return;
    const end = Math.min(offset + 64 * 1024, payload.length);
    response.write(payload.subarray(offset, end));
    offset = end;
    if (offset >= payload.length) response.end();
    else setTimeout(write, 20);
  };
  write();
});
await new Promise((resolvePromise) => server.listen(0, "127.0.0.1", resolvePromise));
const base = `http://127.0.0.1:${server.address().port}`;
const debugPort = 10220 + Math.floor(Math.random() * 200);
const sleep = (ms) => new Promise((resolvePromise) => setTimeout(resolvePromise, ms));

async function until(label, fn, timeout = 30000) {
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
      const timer = setTimeout(() => reject(new Error("CDP evaluation timed out")), 7000);
      ws.onerror = () => reject(new Error("CDP socket error"));
      ws.onopen = () =>
        ws.send(JSON.stringify({
          id: 1,
          method: "Runtime.evaluate",
          params: { expression, awaitPromise: true, returnByValue: true, userGesture: true },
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

const targets = async () =>
  (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json())
    .filter((target) => target.type === "page");

async function ui() {
  return until("browser UI", async () => {
    for (const target of await targets()) {
      if (await evaluate(target, "!!document.getElementById('omnibox')")) return target;
    }
  });
}

const send = async (message) =>
  evaluate(await ui(), `window.chrome.webview.postMessage(${JSON.stringify(message)})`);

let failed = 0;
function check(ok, label, detail = "") {
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${label}${detail ? ` (${detail})` : ""}`);
}

let child;
async function launch() {
  child = spawn(exe, [], {
    env: {
      ...process.env,
      LOCALAPPDATA: root,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`,
    },
  });
  await ui();
}

async function close() {
  if (child.exitCode !== null) return;
  execFileSync("powershell", [
    "-NoProfile",
    "-Command",
    `(Get-Process -Id ${child.pid}).CloseMainWindow() | Out-Null`,
  ]);
  await until("RustChrome exit", () => child.exitCode !== null, 15000);
}

try {
  await launch();
  const chrome = await ui();
  await sleep(300);
  await send({ cmd: "height", height: 96 });
  const configuredDirectory = await until("configured download directory", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state?.downloads_dir;
  });
  check(
    configuredDirectory === downloadDir,
    "configured absolute download directory is active",
  );

  await send({ cmd: "navigate", text: `${base}/file/resume` });
  const first = await until("download starts", async () => {
    const state = await evaluate(await ui(), "window.__rustChromeState");
    return state.downloads.find((item) => item.name.startsWith("resume")) &&
      state.downloads.find((item) => item.name.startsWith("resume")).received > 0
      ? state.downloads.find((item) => item.name.startsWith("resume"))
      : false;
  });
  await send({ cmd: "pausedownload", id: first.id });
  const paused = await until("download paused", async () => {
    const item = await evaluate(
      await ui(),
      `window.__rustChromeState.downloads.find(item => item.id === ${first.id})`,
    );
    return item?.state === "paused" && item;
  });
  await sleep(350);
  const pausedAfter = await evaluate(
    await ui(),
    `window.__rustChromeState.downloads.find(item => item.id === ${first.id}).received`,
  );
  check(
    pausedAfter === paused.received || pausedAfter - paused.received < 128 * 1024,
    "Pause stops download progress",
    `received=${pausedAfter}`,
  );
  check(
    paused.can_resume,
    "WebView2 reports paused download as resumable",
  );
  check(
    typeof paused.eta === "string",
    "download progress exposes remaining-time/ETA metadata",
  );

  await send({ cmd: "resumedownload", id: first.id });
  const completed = await until("download resumed to completion", async () => {
    const item = await evaluate(
      await ui(),
      `window.__rustChromeState.downloads.find(item => item.id === ${first.id})`,
    );
    return item?.state === "completed" && item;
  }, 45000);
  check(
    completed.received > 0 && completed.speed_bps >= 0,
    "download records progress, speed and completion",
    `bytes=${completed.received}`,
  );
  check(
    existsSync(join(downloadDir, completed.name)),
    "download is written inside the configured safe destination",
  );

  await send({ cmd: "navigate", text: `${base}/file/cancel` });
  const second = await until("second download starts", async () => {
    const state = await evaluate(await ui(), "window.__rustChromeState");
    return state.downloads.find((item) => item.name.startsWith("cancel"));
  });
  await send({ cmd: "canceldownload", id: second.id });
  const canceled = await until("download cancellation", async () => {
    const item = await evaluate(
      await ui(),
      `window.__rustChromeState.downloads.find(item => item.id === ${second.id})`,
    );
    return item?.state === "interrupted" && item;
  });
  check(
    canceled.interrupt_reason.toLowerCase().includes("cancel"),
    "interrupted download exposes a meaningful cancellation reason",
    canceled.interrupt_reason,
  );

  await evaluate(await ui(), `document.getElementById("menu-btn").click()`);
  await evaluate(await ui(), `[...document.querySelectorAll("#menu .item")].find(item => item.dataset.act === "downloads").click()`);
  await evaluate(
    await ui(),
    `document.getElementById("download-search").value = "resume";
     document.getElementById("download-search").dispatchEvent(new Event("input", { bubbles: true }))`,
  );
  const searchRows = await evaluate(
    await ui(),
    `document.querySelectorAll("#dl-list .dl").length`,
  );
  check(searchRows === 1, "download history search filters completed downloads");
  const actions = await evaluate(
    await ui(),
    `[...document.querySelectorAll("#dl-list .link")].map(button => button.textContent)`,
  );
  check(
    actions.includes("Review in folder") && actions.includes("Show"),
    "unknown file types expose safe Review and Reveal actions",
  );

  await close();
  await launch();
  const history = await until("download history restored", async () => {
    const state = await evaluate(await ui(), "window.__rustChromeState");
    return state.downloads.some((item) => item.name.startsWith("resume")) &&
      state.downloads.some((item) => item.name.startsWith("cancel")) &&
      state.downloads;
  });
  check(
    history.filter((item) => item.state === "completed" || item.state === "interrupted").length >= 2,
    "completed and interrupted download history survives restart",
  );
} catch (error) {
  failed++;
  console.error(`FAIL ${error.message}`);
} finally {
  if (child?.exitCode === null) {
    await close().catch(() => child.kill());
  }
  server.close();
  await sleep(1200);
  try {
    rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 250 });
  } catch {
    console.warn(`could not remove ${root}`);
  }
}

console.log(failed ? `${failed} download check(s) failed` : "all download checks passed");
process.exit(failed ? 1 : 0);
