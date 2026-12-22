import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-layout-"));
const data = join(root, "RustChrome");
mkdirSync(data);
writeFileSync(join(data, "prefs.json"), JSON.stringify({ keep_session: true, setup_seen: true }));
// Seed a valid previous download without depending on the provider or DNS in CI.
const cached = ["127.0.0.1", ...Array.from({length:499},(_,i)=>"tracker"+i+".example.org")];
writeFileSync(join(data,"filters-v1.txt"), cached.join("\n"));
const debugPort = 14200 + Math.floor(Math.random() * 500);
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
  (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json()).filter(
    (target) => target.type === "page",
  );

async function ui() {
  return until(
    "browser UI",
    async () => {
      for (const target of await targets()) {
        if (await evaluate(target, "!!document.getElementById('omnibox')")) return target;
      }
    },
    30000,
  );
}

const send = async (message) =>
  evaluate(await ui(), `window.chrome.webview.postMessage(${JSON.stringify(message)})`);

let failed = 0;
function check(ok, label, detail = "") {
  if (!ok) failed++;
  console.log(`${ok ? "ok  " : "FAIL"} ${label}${detail ? ` (${detail})` : ""}`);
}

const server = createServer((req, res) => {
  res.setHeader("cache-control", "no-store");
  if (req.url.startsWith("/script")) {
    res.setHeader("content-type", "application/javascript");
    res.end("window.probeLoaded=true");
  } else {
    res.setHeader("content-type", "text/html");
    res.end("<title>Protection fixture</title><article><h1>Test</h1><p>Local article.</p></article>");
  }
});
await new Promise((done) => server.listen(0, "127.0.0.1", done));
const child = spawn(exe, [], {
  env: {
    ...process.env,
    LOCALAPPDATA: root,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`,
  },
});

try {
  const chrome = await ui();
  const port = server.address().port;
  const address = "http://localhost:" + port + "/";
  await send({ cmd: "navigate", text: address });
  const page = await until("local page", async () => (await targets()).find((t) => t.url === address));
  await until("document loaded", () =>
    evaluate(page, "document.title==='Protection fixture' && document.readyState==='complete'"),
  );
  const probe = () =>
    evaluate(
      page,
      "new Promise(done=>{const s=document.createElement('script');s.onload=()=>done(true);s.onerror=()=>done(false);s.src='http://127.0.0.1:" +
        port +
        "/script?'+Math.random();document.head.appendChild(s)})",
    );
  const state = () => evaluate(chrome, "window.__rustChromeState.blocking");
  check(await probe(), "off by default");
  await send({ cmd: "blocking", allow: true, text: "" });
  await until("enabled", async () => (await state()).enabled);
  check((await state()).cached===500 && !(await probe()), "script intercepted from offline cache");
  await send({ cmd: "siteblocking", allow: false });
  await until("excepted", async () => (await state()).excepted);
  check((await state()).blocked === 1 && (await probe()), "counter and exception");
  await send({ cmd: "siteblocking", allow: true });
  await send({cmd:"blocking",allow:true,text:"127.0.0.1$script"});
  await until("custom rule",async()=>(await state()).custom.endsWith("$script"));
  await send({cmd:"blocking",allow:true,text:"invalid/host"});
  await until("bad rule rejected",async()=>(await evaluate(chrome,"window.__rustChromeState.notice"))?.includes("Invalid rule domain"));
  check((await state()).custom==="127.0.0.1$script" && !await probe(),"invalid save keeps previous filters active");
  await send({ cmd: "blocking", allow: true, text: "127.0.0.1$script\n@@127.0.0.1" });
  await until("allow", async () => (await state()).custom.includes("@@"));
  check(await probe(), "allow rule wins");
  await send({ cmd: "blocking", allow: false, text: "127.0.0.1" });
  await until("disabled", async () => !(await state()).enabled);
  check(await probe(), "turning blocking off restores normal requests");
  await send({ cmd: "reader" });
  await until("reader dialog", () =>
    evaluate(page, "document.querySelector('dialog[open]')?.textContent.includes('Local article.')"),
  );
  await send({ cmd: "reader" });
  await until("reader dismissed", () => evaluate(page, "!document.querySelector('dialog')"));
  check(true, "reader opens and closes in the same document");
  if (process.argv.includes("--pip")) {
    if (await evaluate(page,"document.pictureInPictureEnabled")) {
      await evaluate(page,"(async()=>{const canvas=document.createElement('canvas'), c=canvas.getContext('2d');const v=document.createElement('video');v.muted=true; document.body.append(v);v.srcObject=canvas.captureStream(10); c.fillRect(0,0,10,10);await v.play();return true})()");
      await send({cmd:"pip"});
      await until("PiP gesture button",()=>evaluate(page,"!!document.querySelector('button')"));
      await evaluate(page,"document.querySelector('button').click()");
      await until("PiP active",()=>evaluate(page,"!!document.pictureInPictureElement"),5000);
      await send({cmd:"pip"});
      await until("PiP closed",()=>evaluate(page,"!document.pictureInPictureElement"));
      check(true,"picture-in-picture opens and closes for local video");
    } else console.log("SKIP PiP unavailable in this runtime");
  }
  await send({ cmd: "zoom", value: 0.1 });
  await until("zoom", () => evaluate(chrome, "window.__rustChromeState.prefs.zoom>1"));
  await send({ cmd: "sitezoom", allow: true });
  await until("remember zoom", async () =>
    (await evaluate(chrome, "window.__rustChromeState.notice"))?.includes("zoom preference saved"),
  );
  await evaluate(
    page,
    "(async()=>{const a=window.ctx=new AudioContext(); const tone=a.createOscillator(), gain=a.createGain();gain.gain.value=0.0001;tone.connect(gain).connect(a.destination);tone.start();await a.resume();return true})()",
  );
  await send({ cmd: "newtab" });
  await until("independent zoom", () =>
    evaluate(
      chrome,
      "window.__rustChromeState.tabs.length===2 && window.__rustChromeState.prefs.zoom===1",
    ),
  );
  const start = await evaluate(page, "ctx.currentTime");
  await sleep(2200);
  check((await evaluate(page, "ctx.currentTime")) > start + 1.5, "background Web Audio clock advances");
  await evaluate(page, "ctx.close().then(()=>true)");
  await send({ cmd: "navigate", text: address + "other" });
  await until("site zoom reapplied", () => evaluate(chrome, "window.__rustChromeState.prefs.zoom>1"));
  check(true, "independent tab zoom and remembered site zoom");
  await send({ cmd: "sitezoom", allow: false });
  if (process.argv.includes("--network")) {
    await send({ cmd: "updatefilters" });
    await until(
      "download finished",
      async () =>
        (await state()).cached !== 500 ||
        (await evaluate(chrome, "window.__rustChromeState.notice"))?.includes("failed"),
      40000,
    );
    check(
      (await state()).cached > 500,
      "manual HTTPS filter update",
      await evaluate(chrome, "window.__rustChromeState.notice"),
    );
  }
} catch (error) {
  failed++;
  console.error(error);
} finally {
  server.close();
  if (child.exitCode === null)
    execFileSync("powershell", [
      "-NoProfile",
      "-Command",
      "(Get-Process -Id " + child.pid + ").CloseMainWindow() | Out-Null",
    ]);
  await until("exit", () => child.exitCode !== null);
  await sleep(500);
  rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
process.exitCode = failed ? 1 : 0;
