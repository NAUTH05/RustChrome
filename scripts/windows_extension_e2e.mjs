import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-extensions-"));
const data = join(root, "RustChrome");
const userscripts = join(data, "userscripts");
const fixture = join(root, "mv3-probe");
const invalid = join(root, "mv2-invalid");
mkdirSync(userscripts, { recursive: true });
mkdirSync(fixture);
mkdirSync(invalid);
writeFileSync(
  join(data, "prefs.json"),
  JSON.stringify({ keep_session: true, setup_seen: true, extensions_enabled: true }),
);
writeFileSync(
  join(userscripts, "coexist.js"),
  "window.__rcUserscript = 'yes';",
);
writeFileSync(
  join(data, "userscripts.json"),
  JSON.stringify([{ name: "coexist", enabled: true, domains: ["127.0.0.1"] }]),
);
writeFileSync(
  join(fixture, "manifest.json"),
  JSON.stringify({
    manifest_version: 3,
    name: "RustChrome MV3 Probe",
    version: "1.0.0",
    permissions: ["storage"],
    host_permissions: ["<all_urls>"],
    background: { service_worker: "worker.js" },
    action: { default_popup: "popup.html" },
    options_page: "options.html",
    content_scripts: [{
      matches: ["<all_urls>"],
      js: ["content.js"],
      run_at: "document_start",
    }],
  }),
);
writeFileSync(
  join(fixture, "worker.js"),
  "chrome.runtime.onInstalled.addListener(() => chrome.storage.local.set({ worker: 'ready' }));\n",
);
writeFileSync(
  join(fixture, "content.js"),
  "document.documentElement.dataset.rcExtension = 'yes';",
);
writeFileSync(
  join(fixture, "options.html"),
  "<!doctype html><title>MV3 options</title><script src='options.js'></script>",
);
writeFileSync(
  join(fixture, "options.js"),
  `(async () => {
    const manifest = chrome.runtime.getManifest();
    await chrome.storage.local.set({ probe: "stored" });
    const value = await chrome.storage.local.get(["probe", "worker"]);
    document.documentElement.dataset.extension =
      manifest.manifest_version + ":" + value.probe + ":" + value.worker;
  })();`,
);
writeFileSync(join(fixture, "popup.html"), "<!doctype html><title>MV3 action</title>action page");
writeFileSync(
  join(invalid, "manifest.json"),
  JSON.stringify({ manifest_version: 2, name: "Old extension", version: "1.0" }),
);

const server = createServer((_request, response) => {
  response.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
  response.end("<!doctype html><title>extension test page</title>ordinary page");
});
await new Promise((resolvePromise) => server.listen(0, "127.0.0.1", resolvePromise));
const page = `http://127.0.0.1:${server.address().port}/`;
const debugPort = 10020 + Math.floor(Math.random() * 200);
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

const child = spawn(exe, [], {
  env: {
    ...process.env,
    LOCALAPPDATA: root,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`,
  },
});

try {
  const chrome = await ui();
  check(
    !(await evaluate(chrome, "document.documentElement.dataset.rcExtension")),
    "MV3 content scripts cannot inject into the privileged UI profile before install",
  );
  const baselineExtensions = await until("baseline native extension inventory", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return Array.isArray(state?.extensions) && state.extensions;
  });

  await send({ cmd: "extensioninstall", text: invalid });
  await until("invalid MV2 rejected", async () =>
    (await evaluate(chrome, "window.__rustChromeState.notice"))?.includes("Manifest V3"));
  const invalidCount = await evaluate(
    chrome,
    "window.__rustChromeState?.extensions?.length ?? -1",
  );
  check(
    invalidCount === baselineExtensions.length,
    "Manifest V2 installation is rejected",
    `count=${invalidCount}`,
  );

  await send({ cmd: "extensioninstall", text: fixture });
  const extension = await until("MV3 extension installed", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state?.extensions?.find((item) => item.name === "RustChrome MV3 Probe");
  }, 40000);
  check(
    await evaluate(chrome, "window.__rustChromeState.extensions_supported === true"),
    "installed WebView2 Runtime exposes native extension APIs",
  );
  check(extension.enabled && extension.manifest_version === 3, "unpacked Manifest V3 extension installs and enables");
  check(
    !(await evaluate(chrome, "document.documentElement.dataset.rcExtension")),
    "extension content scripts remain isolated from the privileged UI profile",
  );

  await send({ cmd: "navigate", text: page });
  const content = await until("ordinary extension test page", async () =>
    (await targets()).find((target) => target.url === page));
  await sleep(1200);
  const coexist = await evaluate(
    content,
    `({
      extension: document.documentElement?.dataset.rcExtension,
      userscript: window.__rcUserscript
    })`,
  );
  check(
    coexist.extension === "yes" && coexist.userscript === "yes",
    "MV3 content scripts and consented userscripts coexist",
    JSON.stringify(coexist),
  );

  await send({ cmd: "extensiontoggle", target: extension.id, allow: false });
  await until("extension disabled", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state.extensions.find((item) => item.id === extension.id)?.enabled === false;
  });
  await send({ cmd: "reload" });
  await until("disabled extension absent after reload", async () =>
    !(await evaluate(content, "document.documentElement.dataset.rcExtension")));
  check(
    await evaluate(content, "window.__rcUserscript === 'yes'"),
    "disabling an extension does not disable unrelated userscripts",
  );

  await send({ cmd: "extensiontoggle", target: extension.id, allow: true });
  await until("extension re-enabled", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return state.extensions.find((item) => item.id === extension.id)?.enabled === true;
  });
  await send({ cmd: "reload" });
  await until("extension restored after reload", async () =>
    (await evaluate(content, "document.documentElement.dataset.rcExtension")) === "yes");
  check(true, "native extension state changes take effect without reinstalling");

  await send({ cmd: "extensionoptions", target: extension.id });
  const options = await until("extension options page", async () =>
    (await targets()).find((target) =>
      target.url.startsWith(`chrome-extension://${extension.id}/options.html`)));
  await until("MV3 service worker storage probe", async () =>
    (await evaluate(options, "document.documentElement.dataset.extension")) === "3:stored:ready");
  check(true, "extension options page, runtime manifest and storage APIs work");

  await send({ cmd: "extensionpin", target: extension.id, allow: true });
  const pinned = await until("extension pinned in toolbar", async () =>
    (await evaluate(chrome, "document.querySelectorAll('#extension-toolbar .extension-button').length")) === 1);
  check(pinned, "extension page launcher can be pinned to the toolbar");

  await send({ cmd: "extensionremove", target: extension.id });
  await until("extension removed", async () => {
    const state = await evaluate(chrome, "window.__rustChromeState");
    return !state.extensions.some((item) => item.id === extension.id);
  });
  check(true, "extension removal updates WebView2 and the managed catalog");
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

console.log(failed ? `${failed} extension check(s) failed` : "all extension checks passed");
process.exit(failed ? 1 : 0);
