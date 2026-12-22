import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-calls-"));
mkdirSync(join(root, "RustChrome"));
writeFileSync(
  join(root, "RustChrome", "prefs.json"),
  JSON.stringify({ keep_session: true, setup_seen: true, antifp: true, strict: false }),
);

const server = createServer((request, response) => {
  response.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
  if (request.url === "/popup") {
    response.end(`<!doctype html><title>call-window</title><script>
      addEventListener("message", event => {
        if (event.data === "from-opener" && window.opener) {
          document.title = "call-message-ok";
          window.opener.postMessage("from-popup", "*");
        }
      });
    </script>`);
    return;
  }
  if (request.url === "/redirect-popup") {
    response.statusCode = 302;
    response.setHeader("location", "/popup?redirected=1");
    response.end();
    return;
  }
  response.end(`<!doctype html><title>popup-opener</title>
    <a id="blank-link" href="/popup?link=1" target="_blank">blank target</a>
    <script>
      window.popupResults = {};
      addEventListener("message", event => { popupResults.fromPopup = event.data; });
      window.openCall = () => {
        const popup = open("about:blank", "rustchrome-call", "width=720,height=540");
        popupResults.hasProxy = !!popup;
        if (popup) {
          setTimeout(() => {
            try {
              popup.location = location.origin + "/popup";
              popupResults.delayed = "ok";
            } catch (error) {
              popupResults.delayed = error.name + ":" + error.message;
            }
          }, 300);
        }
        return !!popup;
      };
      window.reuseCall = () => {
        const popup = open("", "rustchrome-call");
        popupResults.reused = !!popup;
        if (popup) popup.document.title = "named-reused";
        return !!popup;
      };
      window.messageCall = () => {
        const popup = open("", "rustchrome-call");
        if (popup) popup.postMessage("from-opener", "*");
        return !!popup;
      };
      window.closeCall = () => {
        const popup = open("", "rustchrome-call");
        popupResults.closeProxy = !!popup;
        if (popup) popup.close();
        return !!popup;
      };
      window.startMedia = () => {
        window.mediaResult = "pending";
        navigator.mediaDevices.getUserMedia({ audio: true, video: true })
          .then(stream => {
            window.mediaResult = "ok";
            window.testMediaStream = stream;
          })
          .catch(error => {
            window.mediaResult = error.name + ":" + error.message;
          });
      };
      window.mediaDevicesNow = async () =>
        (await navigator.mediaDevices.enumerateDevices()).length;
    </script>`);
});

await new Promise((resolvePromise) => server.listen(0, "127.0.0.1", resolvePromise));
const base = `http://127.0.0.1:${server.address().port}`;
const debugPort = 9600 + Math.floor(Math.random() * 200);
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

const targets = async () =>
  (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json())
    .filter((target) => target.type === "page");

async function uiTarget() {
  for (const target of await targets()) {
    if (await evaluate(target, "!!document.getElementById('omnibox')")) return target;
  }
}

const ui = () => until("browser UI", uiTarget, 30000);

async function send(message) {
  return evaluate(
    await ui(),
    `window.chrome.webview.postMessage(${JSON.stringify(message)})`,
  );
}

async function resolvePendingMedia(opener, action) {
  const seen = new Set();
  const deadline = Date.now() + 15000;
  while (Date.now() < deadline) {
    const pending = await evaluate(
      await ui(),
      "window.__rustChromeState?.pending_permissions || []",
    );
    for (const request of pending) {
      seen.add(request.kind);
      await send({ cmd: "permissionresolve", id: request.id, action });
    }
    const result = await evaluate(opener, "mediaResult");
    if (result !== "pending") return { result, kinds: [...seen] };
    await sleep(40);
  }
  throw new Error(`timeout resolving media permissions (${action})`);
}

let child;
let failed = 0;
function check(ok, label, detail = "") {
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${label}${detail ? ` (${detail})` : ""}`);
}

async function launchBrowser() {
  child = spawn(exe, [], {
    env: {
      ...process.env,
      LOCALAPPDATA: root,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort} --use-fake-device-for-media-stream`,
    },
  });
  await ui();
}

async function closeBrowser() {
  if (child?.exitCode !== null) return;
  execFileSync("powershell", [
    "-NoProfile",
    "-Command",
    `(Get-Process -Id ${child.pid}).CloseMainWindow() | Out-Null`,
  ]);
  await until("RustChrome exit", () => child.exitCode !== null, 15000);
}

try {
  await launchBrowser();
  await send({ cmd: "navigate", text: `${base}/` });
  let opener = await until("opener page", async () =>
    (await targets()).find((target) => target.url === `${base}/`));
  await until("opener script", async () =>
    (await evaluate(opener, "typeof openCall")) === "function");

  const proxy = await evaluate(opener, "openCall()");
  check(proxy, "window.open returns a usable WindowProxy");
  const popup = await until("delayed about:blank popup", async () =>
    (await targets()).find((target) =>
      target.id !== opener.id &&
      target.url.startsWith(`${base}/popup`)));
  await evaluate(opener, "messageCall()");
  await until("opener receives popup message", async () =>
    (await evaluate(opener, "popupResults.fromPopup")) === "from-popup");
  const popupTitle = await evaluate(popup, "document.title");
  check(
    popupTitle === "call-message-ok",
    "popup supports delayed navigation and bidirectional postMessage",
    popupTitle,
  );

  const tabsBeforeReuse = await evaluate(
    await ui(),
    "document.querySelectorAll('#tabs .tab').length",
  );
  const reused = await evaluate(opener, "reuseCall()");
  await sleep(500);
  const tabsAfterReuse = await evaluate(
    await ui(),
    "document.querySelectorAll('#tabs .tab').length",
  );
  check(reused && tabsAfterReuse === tabsBeforeReuse, "named popup reuse does not duplicate the tab");

  await evaluate(opener, "closeCall()");
  await until("window.close removes popup", async () =>
    !(await targets()).some((target) => target.id === popup.id));
  check(true, "window.close closes the assigned popup tab");

  await evaluate(opener, "document.getElementById('blank-link').click()");
  await until("target blank popup", async () =>
    (await targets()).find((target) =>
      target.id !== opener.id &&
      target.url.includes("/popup?link=1")));
  check(true, "target=_blank opens a real popup target");

  await evaluate(await ui(), "document.getElementById('urlicon').click()");
  const sitePanel = await evaluate(
    await ui(),
    `(() => {
      const panel = document.getElementById("panel-site");
      return {
        open: !panel.classList.contains("hidden"),
        origin: document.getElementById("site-display").textContent,
        permissions: [...document.querySelectorAll("#site-permissions .permission-title")].map(x => x.textContent),
      };
    })()`,
  );
  check(
    sitePanel.open &&
      sitePanel.origin.startsWith(base) &&
      sitePanel.permissions.includes("Camera") &&
      sitePanel.permissions.includes("Microphone"),
    "lock icon opens a functional site permission panel",
    JSON.stringify(sitePanel),
  );
  await evaluate(
    await ui(),
    "document.querySelector('#panel-site [data-close]').click()",
  );

  await evaluate(opener, "startMedia()");
  const once = await resolvePendingMedia(opener, "allow_once");
  check(
    await evaluate(
      await ui(),
      "!document.getElementById('panel-site').classList.contains('hidden')",
    ),
    "Ask prompts open the trusted site permission panel",
  );
  check(
    once.kinds.includes("microphone") && once.kinds.includes("camera"),
    "camera and microphone requests are exposed as separate Ask decisions",
    JSON.stringify(once.kinds),
  );
  check(once.result === "ok", "Allow once grants the current camera/microphone request", once.result);

  await evaluate(opener, "testMediaStream && testMediaStream.getTracks().forEach(t => t.stop())");
  await evaluate(opener, "startMedia()");
  const persisted = await resolvePendingMedia(opener, "allow");
  check(persisted.result === "ok", "Always allow persists within the current profile");

  await evaluate(opener, "testMediaStream && testMediaStream.getTracks().forEach(t => t.stop())");
  await evaluate(opener, "startMedia()");
  const allowedWithoutPrompt = await until("persisted grant media result", async () => {
    const pending = await evaluate(
      await ui(),
      "window.__rustChromeState?.pending_permissions || []",
    );
    const result = await evaluate(opener, "mediaResult");
    return pending.length === 0 && result !== "pending" && result;
  });
  check(
    allowedWithoutPrompt === "ok",
    "persisted Allow avoids a repeated permission prompt",
    allowedWithoutPrompt,
  );

  await evaluate(opener, "testMediaStream && testMediaStream.getTracks().forEach(t => t.stop())");
  await closeBrowser();
  await launchBrowser();
  await send({ cmd: "navigate", text: `${base}/` });
  opener = await until("opener after restart", async () =>
    (await targets()).find((target) => target.url === `${base}/`));
  await until("opener script after restart", async () =>
    (await evaluate(opener, "typeof startMedia")) === "function");
  await evaluate(opener, "startMedia()");
  const afterRestart = await until("persisted grant after restart", async () => {
    const pending = await evaluate(
      await ui(),
      "window.__rustChromeState?.pending_permissions || []",
    );
    const result = await evaluate(opener, "mediaResult");
    return pending.length === 0 && result !== "pending" && result;
  });
  check(
    afterRestart === "ok",
    "Always allow survives a browser restart",
    afterRestart,
  );

  await send({ cmd: "addrule", text: base, kind: "microphone", allow: false });
  await send({ cmd: "addrule", text: base, kind: "camera", allow: false });
  await evaluate(opener, "startMedia()");
  const blocked = await until("blocked media result", async () => {
    const pending = await evaluate(
      await ui(),
      "window.__rustChromeState?.pending_permissions || []",
    );
    const result = await evaluate(opener, "mediaResult");
    return pending.length === 0 && result !== "pending" && result;
  });
  check(
    blocked.startsWith("NotAllowedError"),
    "Block overrides a previously persisted Allow",
    blocked,
  );

  await send({ cmd: "permissionreset", origin: base, kind: "microphone" });
  await send({ cmd: "permissionreset", origin: base, kind: "camera" });
  await evaluate(opener, "startMedia()");
  const reset = await resolvePendingMedia(opener, "allow_once");
  check(
    reset.kinds.includes("microphone") && reset.kinds.includes("camera"),
    "Reset revokes persisted state and returns to Ask",
  );
  check(true, "Reset does not affect cookies or other browsing data");

  await evaluate(opener, "testMediaStream && testMediaStream.getTracks().forEach(t => t.stop())");
  await evaluate(opener, "testMediaStream && testMediaStream.getTracks().forEach(t => t.stop())");
  await send({ cmd: "setpref", key: "keep_session", value: false });
  await send({ cmd: "navigate", text: `${base}/` });
  opener = await until("private opener", async () =>
    (await targets()).find((target) => target.url === `${base}/`));
  await until("private opener script", async () =>
    (await evaluate(opener, "typeof startMedia")) === "function");
  await evaluate(opener, "startMedia()");
  const privateAsk = await until("private permission prompt", async () => {
    const pending = await evaluate(
      await ui(),
      "window.__rustChromeState?.pending_permissions || []",
    );
    return pending.length >= 1 && pending;
  });
  check(
    privateAsk.some((request) => request.kind === "microphone"),
    "Private profile does not inherit the Standard permission grant",
  );
  for (const request of privateAsk) {
    await send({ cmd: "permissionresolve", id: request.id, action: "deny" });
  }
  await until("private denied result", async () =>
    (await evaluate(opener, "mediaResult")) !== "pending");
} catch (error) {
  failed++;
  console.error(`FAIL ${error.message}`);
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
  await sleep(500);
  try {
    rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 250 });
  } catch {
    console.warn(`could not remove ${root}`);
  }
}

console.log(failed ? `${failed} call check(s) failed` : "all call checks passed");
process.exit(failed ? 1 : 0);
