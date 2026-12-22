import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, readFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";

import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
if (!process.argv[3]) throw Error("Pass an executable path and a new JSONL output path");
const out = resolve(process.argv[3]);
for (let run = 1; run <= 5; run++)
  for (const enabled of [false, true]) {
    const debugPort = 13500 + Math.floor(Math.random() * 1000);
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
            ws.send(
              JSON.stringify({
                id: 1,
                method: "Runtime.evaluate",
                params: { expression, awaitPromise: true, returnByValue: true, userGesture: true },
              }),
            );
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
      (await (await fetch(`http://127.0.0.1:${debugPort}/json/list`)).json()).filter(
        (target) => target.type === "page",
      );

    async function ui() {
      return until("browser UI", async () => {
        for (const target of await targets()) {
          if (await evaluate(target, "!!document.getElementById('omnibox')")) return target;
        }
      });
    }

    const send = async (message) =>
      evaluate(await ui(), `window.chrome.webview.postMessage(${JSON.stringify(message)})`);

    const root = mkdtempSync(join(tmpdir(), "rc-perf-"));
    const log = join(root, "startup.log");
    mkdirSync(join(root, "RustChrome"));
    writeFileSync(
      join(root, "RustChrome", "prefs.json"),
      JSON.stringify({ keep_session: true, setup_seen: true, extensions_enabled: enabled }),
    );
    const child = spawn(exe, [], {
      env: {
        ...process.env,
        LOCALAPPDATA: root,
        RUSTCHROME_STARTUP_LOG: log,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=" + debugPort,
      },
    });
    const stats = () =>
      JSON.parse(
        execFileSync("python", [
          "-c",
          "import psutil,json,sys;p=psutil.Process(int(sys.argv[1]));ps=[p]+p.children(recursive=True);print(json.dumps(dict(count=len(ps),handles=sum(p.num_handles() for p in ps),rss=sum(p.memory_info().rss for p in ps)//1024,private=sum(p.memory_info().private for p in ps)//1024,cpu=sum(sum(p.cpu_times()[:2]) for p in ps)*1000)))",
          child.pid,
        ]),
      );
    try {
      const chrome = await ui();
      const start = await until("startup", () =>
        Number(readFileSync(log, "utf8").match(/startup_ms=([0-9]+)/)[1]),
      );
      const state = () => evaluate(chrome, "window.__rustChromeState.tabs");
      const count = async (n) =>
        until(
          n + " tabs",
          async () => (await state()).length === n && (await targets()).length === n + 1,
        );
      for (const n of [1, 5, 12, 1]) {
        const tabs = await until("initial tabs", state);
        for (let i = tabs.length; i < n; i++) {
          await send({ cmd: "newtab" });
          await count(i + 1);
        }
        if (tabs.length > n)
          for (const t of tabs.slice(1).reverse()) await send({ cmd: "closetab", id: t.id });
        await count(n);
        await sleep(n === 1 && tabs.length === 1 ? 4500 : 1500);
        const first = stats();
        await sleep(5000);
        const last = stats();
        const sample = {
          run,
          enabled,
          start,
          tabs: tabs.length > n ? "after" : n,
          ...last,
          cpu: Math.round(last.cpu - first.cpu),
        };
        console.log(sample);
        appendFileSync(out, JSON.stringify(sample) + String.fromCharCode(10));
      }
    } finally {
      if (child.exitCode === null)
        execFileSync("powershell", [
          "-NoProfile",
          "-Command",
          "(Get-Process -Id " + child.pid + ").CloseMainWindow() | Out-Null",
        ]);
      await until("exit", () => child.exitCode !== null);
      await sleep(900);
      rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
    }
  }
