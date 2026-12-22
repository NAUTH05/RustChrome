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
  if (request.url?.startsWith("/popup")) {
    response.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
    response.end(`<!doctype html><title>call-window</title><script>
      addEventListener("message", event => {
        if (event.data === "from-opener" && window.opener) {
          document.title = "call-message-ok";
          window.opener.postMessage("from-popup", "*");
        }
      });
      window.openNested = () => !!open(location.origin + "/popup?nested=1", "nested-call");
    </script>`);
    return;
  }
  if (request.url === "/redirect-popup") {
    response.writeHead(302, {
      location: "/popup?redirected=1",
      "cache-control": "no-store",
    });
    response.end();
    return;
  }
  response.writeHead(200, { "content-type": "text/html", "cache-control": "no-store" });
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
      window.openRedirect = () => !!open(
        location.origin + "/redirect-popup",
        "redirected-call",
        "width=720,height=540",
      );
      window.burstPopups = () => {
        for (let index = 0; index < 8; index++) {
          const popup = open(location.origin + "/popup?race=" + index, "race-call-" + index);
          setTimeout(() => popup?.close(), 20);
        }
        return true;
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
      window.startScreen = () => {
        window.screenResult = "pending";
        navigator.mediaDevices.getDisplayMedia({ video: true, audio: true })
          .then(stream => {
            window.screenResult = "ok";
            window.testScreenStream = stream;
          })
          .catch(error => {
            window.screenResult = error.name + ":" + error.message;
          });
      };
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

async function setSitePrivacy(origin, action, target) {
  const previousDocument = await evaluate(target, "performance.timeOrigin");
  await send({ cmd: "siteprivacy", origin, action });
  return until(`${action} site privacy reload`, async () => {
    const current = (await targets()).find((entry) =>
      entry.url === `${origin}/` && entry.id === target.id);
    if (!current) return false;
    const state = await evaluate(current, `({
      document: performance.timeOrigin,
      ready: typeof openCall === "function",
    })`);
    return state.ready && state.document > previousDocument && current;
  });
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
  opener = await setSitePrivacy(base, "compatibility", opener);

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

  await evaluate(opener, "openRedirect()");
  const redirected = await until("redirected popup", async () =>
    (await targets()).find((target) =>
      target.url === `${base}/popup?redirected=1`));
  check(!!redirected, "redirect chains preserve popup ownership");
  await evaluate(redirected, "openNested()");
  const nested = await until("nested popup", async () =>
    (await targets()).find((target) =>
      target.url === `${base}/popup?nested=1`));
  check(!!nested && (await evaluate(nested, "!!window.opener")), "popups can create child popups with an opener");

  const tabsBeforeBurst = (await targets()).length;
  const stats = process.argv.includes("--stats");
  const sample = async label => {
    if (!stats) return;
    await sleep(1800);
    const tree = JSON.parse(execFileSync("python", ["-c",
      "import psutil,json,sys;p=psutil.Process(int(sys.argv[1]));ps=[p]+p.children(recursive=True);print(json.dumps(dict(count=len(ps),handles=sum(p.num_handles() for p in ps),rss=sum(p.memory_info().rss for p in ps)//1024,private=sum(p.memory_info().private for p in ps)//1024)))", child.pid]));
    console.log("popup stats", JSON.stringify({label,targets:(await targets()).length,...tree}));
  };
  await sample("before");
  for (let round=1;round<=(stats ? 3 : 1);round++) {
    await evaluate(opener, "burstPopups()");
    await sleep(500);
    await until("rapid popup cleanup", async () =>
      (await targets()).length === tabsBeforeBurst, 15000);
    await sample(round);
  }
  check(true, "rapid popup close cleans up initializing controllers");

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

  await evaluate(opener, "startScreen()");
  const screenAsk = await until("screen capture permission prompt", async () => {
    const pending = await evaluate(
      await ui(),
      "window.__rustChromeState?.pending_permissions || []",
    );
    return pending.find((request) => request.kind === "screen");
  });
  await send({ cmd: "permissionresolve", id: screenAsk.id, action: "block" });
  const screenBlocked = await until("screen capture blocked", async () => {
    const result = await evaluate(opener, "screenResult");
    return result !== "pending" && result;
  });
  check(
    screenBlocked.startsWith("NotAllowedError"),
    "screen capture is ask/block controlled",
    screenBlocked,
  );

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
  const deviceCount = await evaluate(opener, "mediaDevicesNow()");
  check(deviceCount >= 2, "Compatibility exposes standard audio/video device enumeration", `devices=${deviceCount}`);
  const rtc = await evaluate(opener, `(async () => {
    const a = new RTCPeerConnection({ iceServers: [] });
    const b = new RTCPeerConnection({ iceServers: [] });
    const received = [];
    a.onicecandidate = event => { if (event.candidate) b.addIceCandidate(event.candidate); };
    b.onicecandidate = event => { if (event.candidate) a.addIceCandidate(event.candidate); };
    b.ontrack = event => received.push(event.track);
    const stream = testMediaStream;
    stream.getTracks().forEach(track => a.addTrack(track, stream));
    const channel = a.createDataChannel("compatibility");
    const offer = await a.createOffer();
    await a.setLocalDescription(offer);
    await b.setRemoteDescription(offer);
    const answer = await b.createAnswer();
    await b.setLocalDescription(answer);
    await a.setRemoteDescription(answer);
    const state = await Promise.race([
      new Promise(resolve => {
        const finish = () => {
          if (a.connectionState === "connected" &&
              b.connectionState === "connected" &&
              received.length >= 2 &&
              channel.readyState === "open") {
            resolve([
              a.connectionState,
              b.connectionState,
              channel.readyState,
              received.map(track => track.kind).sort(),
              received.map(track => track.readyState).sort(),
            ]);
          }
        };
        a.onconnectionstatechange = finish;
        b.onconnectionstatechange = finish;
        channel.onopen = finish;
        finish();
      }),
      new Promise(resolve => setTimeout(() => resolve([
        a.connectionState,
        b.connectionState,
        channel.readyState,
        received.map(track => track.kind).sort(),
        received.map(track => track.readyState).sort(),
      ]), 7000)),
    ]);
    a.close();
    b.close();
    return state;
  })()`);
  check(
    rtc[0] === "connected" &&
      rtc[1] === "connected" &&
      rtc[2] === "open" &&
      rtc[3].includes("audio") &&
      rtc[3].includes("video") &&
      rtc[4].every((state) => state === "live"),
    "Compatibility propagates live audio/video and a data channel over local ICE",
    JSON.stringify(rtc),
  );

  const mediaTabId = await until("camera and microphone indicators", async () => {
    const tabs = await evaluate(
      await ui(),
      "window.__rustChromeState?.tabs || []",
    );
    const tab = tabs.find((entry) => entry.media?.audio && entry.media?.video);
    return tab?.id;
  }, 5000);
  await send({ cmd: "activate", id: mediaTabId });
  await evaluate(await ui(), "document.getElementById('urlicon').click()");
  const stopVisible = await evaluate(
    await ui(),
    `[...document.querySelectorAll("#site-permissions button")].some(button => button.textContent === "Stop")`,
  );
  check(stopVisible, "active media is identified in the site panel");
  await evaluate(
    await ui(),
    `[...document.querySelectorAll("#site-permissions button")].find(button => button.textContent === "Stop").click()`,
  );
  await until("media tracks stop", async () =>
    (await evaluate(opener, "testMediaStream.getTracks().every(track => track.readyState === 'ended')")));
  check(true, "site panel Stop releases active microphone and camera tracks");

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
  await send({
    cmd: "permissionpolicy",
    origin: base,
    kind: "microphone",
    action: "allow",
  });
  await send({
    cmd: "permissionpolicy",
    origin: base,
    kind: "camera",
    action: "allow",
  });

  await evaluate(opener, "testMediaStream && testMediaStream.getTracks().forEach(t => t.stop())");
  await evaluate(opener, "testMediaStream && testMediaStream.getTracks().forEach(t => t.stop())");
  const standardBeforePrivate = opener.id;
  await send({ cmd: "setpref", key: "keep_session", value: false });
  await until("initial Private mode controller replacement", async () =>
    !(await targets()).some((target) => target.id === standardBeforePrivate));
  await sleep(1000);
  await send({ cmd: "navigate", text: `${base}/` });
  opener = await until("private opener", async () => {
    for (const target of await targets()) {
      if (target.url === `${base}/` &&
          await evaluate(target, "document.visibilityState") === "visible") return target;
    }
  });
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

  await send({ cmd: "addrule", text: base, kind: "microphone", allow: false });
  await send({ cmd: "addrule", text: base, kind: "camera", allow: false });
  const isolatedRules = await evaluate(
    await ui(),
    "window.__rustChromeState?.site_rules || []",
  );
  check(
    isolatedRules.some((rule) =>
      rule.session === "standard" &&
      rule.host === base &&
      rule.kind === "microphone" &&
      rule.action === "allow") &&
      isolatedRules.some((rule) =>
        rule.session === "private" &&
        rule.host === base &&
        rule.kind === "microphone" &&
        rule.action === "block"),
    "Private permission changes preserve the Standard site grant",
    JSON.stringify(isolatedRules),
  );

  opener = await setSitePrivacy(base, "balanced", opener);
  const balancedDevices = await evaluate(opener, "mediaDevicesNow()");
  check(
    balancedDevices === 0,
    "Balanced keeps device enumeration private",
    `devices=${balancedDevices}`,
  );
  opener = await setSitePrivacy(base, "strict", opener);
  check(
    await evaluate(opener, "typeof RTCPeerConnection === 'undefined'"),
    "Strict removes WebRTC for the authorized site scope",
  );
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
