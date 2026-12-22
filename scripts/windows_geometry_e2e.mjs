import { execFileSync, spawn } from "node:child_process";
import { readFileSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const exe = resolve(process.argv[2] ?? "target/release/rustchrome.exe");
const root = mkdtempSync(join(tmpdir(), "rc-layout-"));
const data = join(root, "RustChrome");
mkdirSync(data);
writeFileSync(join(data, "prefs.json"), JSON.stringify({ keep_session: true, setup_seen: true }));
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

const child = spawn(exe, [], {
  env: {
    ...process.env,
    LOCALAPPDATA: root,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${debugPort}`,
  },
});

try {
  const chrome = await ui();
  const page = await until("new tab", async () => {
    for (const target of await targets())
      if (await evaluate(target, '!!document.querySelector("#q")')) return target;
  });
  if (process.argv.includes("--window")) {
    // Only move the disposable test window. Do not modify Windows display settings.
    const native = (command) =>
      JSON.parse(
        execFileSync(
          "powershell",
          [
            "-NoProfile",
            "-Command",
            [
              "$ErrorActionPreference='Stop'",
              "Add-Type -AssemblyName System.Windows.Forms",
              'Add-Type -TypeDefinition \'using System; using System.Runtime.InteropServices; public class LayoutTest { [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int w, int height, int flags); [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int cmd); [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h); }\'',
              "$handle=(Get-Process -Id " + child.pid + ").MainWindowHandle",
              "$screens=[System.Windows.Forms.Screen]::AllScreens",
              command,
              "Start-Sleep -Milliseconds 220",
              "[pscustomobject]@{dpi=[LayoutTest]::GetDpiForWindow($handle); count=$screens.Count; index=[array]::IndexOf($screens,[System.Windows.Forms.Screen]::FromHandle($handle))} | ConvertTo-Json -Compress",
            ].join("; "),
          ],
          { encoding: "utf8" },
        ),
      );
    const displays = native("[void][LayoutTest]::ShowWindow($handle,9)").count;
    for (let i = 0; i < displays; i++) {
      const move =
        "$area=$screens[" +
        i +
        "].WorkingArea; [void][LayoutTest]::SetWindowPos($handle,[IntPtr]::Zero,$area.Left,$area.Top,[int]($area.Width*0.64),[int]($area.Height*0.72),20)";
      let normalWidth;
      for (const [mode, command] of [
        ["resize", move],
        ["maximize", "[void][LayoutTest]::ShowWindow($handle,3)"],
        ["restore", "[void][LayoutTest]::ShowWindow($handle,9)"],
      ]) {
        const screen = native(command);
        const values = await Promise.all(
          [chrome, page].map((t) => evaluate(t, "(" + geometry.toString() + ")()")),
        );
        const width = values[0].width;
        if (mode === "resize") normalWidth = width;
        check(
          screen.index === i &&
            values.every(
              (r) => r.ok && r.width === width && Math.abs(r.scale - screen.dpi / 96) < 0.02,
            ) &&
            (mode === "maximize" ? width > normalWidth : width === normalWidth),
          "native monitor " + i + " " + mode,
          JSON.stringify({ screen, values }),
        );
      }
    }
  }
  for (const scale of [1, 1.25, 1.5, 1.75, 2]) {
    for (const width of [1120, 480, 800]) {
      const params = {
        width,
        height: width === 480 ? 300 : 638,
        deviceScaleFactor: scale,
        mobile: false,
      };
      for (const target of [chrome, page]) {
        const ws = new WebSocket(target.webSocketDebuggerUrl);
        try {
          const result = await new Promise((done, reject) => {
            const timer = setTimeout(() => reject(Error("geometry timeout")), 5000);
            const call = (id, method, params) => ws.send(JSON.stringify({ id, method, params }));
            ws.onopen = () => call(1, "Emulation.setDeviceMetricsOverride", params);
            ws.onmessage = (e) => {
              const { id, error, result } = JSON.parse(e.data);
              if (error || result?.exceptionDetails)
                return reject(Error(JSON.stringify(error || result.exceptionDetails)));
              if (id === 1)
                call(2, "Runtime.evaluate", {
                  returnByValue: true,
                  awaitPromise: true,
                  expression: "(" + geometry.toString() + ")()",
                });
              if (id === 2) {
                clearTimeout(timer);
                done(result.result.value);
              }
            };
          });
          check(
            result.ok && result.width === width && result.scale === scale,
            target === chrome ? "toolbar" : "new tab",
            JSON.stringify(result),
          );
        } finally {
          ws.close();
        }
      }
    }
  }
  for (const [target, selector] of [
    [chrome, "#omnibox"],
    [page, "#q"],
  ]) {
    await evaluate(target, 'document.querySelector("' + selector + '").focus()');
    await command(target, "Input.insertText", { text: "Tiếng Việt – Hà Nội" });
    check(
      await evaluate(
        target,
        'document.activeElement.value === "Tiếng Việt – Hà Nội" && document.activeElement.selectionStart === document.activeElement.value.length',
      ),
      "Unicode and caret " + selector,
    );
  }
  check(
    await evaluate(
      chrome,
      '(()=>{const e=document.activeElement;e.setSelectionRange(0,5);e.dispatchEvent(new KeyboardEvent("keydown",{key:"Enter",isComposing:true,bubbles:true}));return document.activeElement===e && e.selectionEnd===5})()',
    ),
    "composition preserves focus and selection",
  );
  const js = (expression) => evaluate(chrome, expression);
  await send({ cmd: "newtab" });
  await until("second tab", () => js("document.querySelectorAll('.tab').length===2"));
  const ids = await js("window.__rustChromeState.tabs.map(t=>t.id)");
  await js(
    "(()=>{const [a,b]=document.querySelectorAll('.tab');const dataTransfer=new DataTransfer();a.dispatchEvent(new DragEvent('dragstart',{dataTransfer}));b.dispatchEvent(new DragEvent('drop',{dataTransfer}))})()",
  );
  await until("tab drag", () => js("window.__rustChromeState.tabs[1].id===" + ids[0]));
  check(await js("window.__rustChromeState.tabs[0].active"), "reorder preserves active ID");
  await js(
    "document.querySelector('.tab:not(.active)').dispatchEvent(new MouseEvent('contextmenu',{bubbles:true}))",
  );
  await js(
    "(()=>{const f=document.querySelector('.group-form');f.querySelector('input').value='Research';f.querySelectorAll('select')[1].selectedIndex=2;f.requestSubmit()})()",
  );
  check(
    await js(
      "document.querySelector('.group-chip').title==='Research' && document.querySelector('.grouped').style.getPropertyValue('--group')==='#cc8a23'",
    ),
    "group title and color",
  );
  await js("document.querySelector('.group-chip').click()");
  check(
    await js("document.querySelectorAll('.tab').length===1 && window.__rustChromeState.tabs.length===2"),
    "collapse retains hidden tab",
  );
  await js(
    "document.querySelector('.group-chip').click();document.querySelector('[data-act=settings]').click()",
  );
  check(
    await js(
      "(()=>{const e=document.querySelector('#settings-filter'); e.value='Vertical tabs'; e.dispatchEvent(new Event('input'));return [...document.querySelectorAll('.settings-section:not(.filtered-out)')].map(h=>h.id).join()==='settings-tabs'})()",
    ),
    "settings search",
  );
  await js("document.querySelector('[data-act=page-extensions]').click()");
  await until("extension heading is visible below sticky navigation",()=>js("document.querySelector('#settings-extensions').getBoundingClientRect().top>=document.querySelector('.settings-nav').getBoundingClientRect().bottom"));
  check(await js("(()=>{const p=document.querySelector('#panel-settings');return p.scrollWidth===p.clientWidth && p.querySelector('#bm-add-folder').offsetWidth>0})()"), "bookmark editor fits settings width");
  await js("document.querySelector('[data-pref=vertical_tabs]').click()");
  await until("vertical panel", () =>
    js("document.querySelectorAll('#panel-vertical .tab').length===2"),
  );
  await js("document.querySelector('#vertical-switch').click()");
  await until("vertical geometry", () =>
    js(
      "(()=>{const [a,b]=document.querySelectorAll('#panel-vertical .tab');return a.offsetHeight>0 && b.offsetTop>=a.offsetTop+a.offsetHeight})()",
    ),
  );
  await js("document.querySelector('#panel-vertical .tab:not(.active)').click()");
  await until("activation in drawer", () =>
    js(
      "document.querySelector('#panel-vertical').classList.contains('hidden') && window.__rustChromeState.tabs[1].active",
    ),
  );
  check(true, "vertical tabs and activation");
  await js("document.querySelector('#palette').value='dark';document.querySelector('#palette').dispatchEvent(new Event('change'))");
  await until('dark palette',()=>js("document.documentElement.dataset.theme==='dark'"));
  await js("document.querySelector('#palette').value='system';document.querySelector('#palette').dispatchEvent(new Event('change'))");
  await until('system palette',()=>js("window.__rustChromeState.prefs.follow_system && document.documentElement.dataset.theme===(matchMedia('(prefers-color-scheme: dark)').matches?'dark':'light')"));
  const migrated=JSON.parse(readFileSync(join(data,'prefs.json')));
  const backup=JSON.parse(readFileSync(join(data,'prefs.json.bak')));
  check(migrated.schema_version===2 && migrated.vertical_tabs && migrated.follow_system && !backup.vertical_tabs && backup.keep_session, "palette, vertical preference and pre-upgrade backup");
} catch (error) {
  failed++;
  console.error(error);
} finally {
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

async function geometry() {
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  const box = (s) => document.querySelector(s).getBoundingClientRect();
  const cx = (b) => b.left + b.width / 2,
    cy = (b) => b.top + b.height / 2;
  const info = { width: innerWidth, scale: devicePixelRatio };
  if (document.querySelector("#omnibox")) {
    const input = box("#omnibox"),
      icon = box("#urlicon");
    const controls = [...document.querySelector("#toolbar").children]
      .map((e) => e.getBoundingClientRect())
      .filter((r) => r.width);
    const dy = Math.abs(cy(input) - cy(icon));
    return {
      ...info,
      dy,
      ok:
        dy < 1 &&
        Math.abs(cy(input) - cy(box("#toolbar"))) < 1 &&
        input.width > 120 &&
        input.right <= box("#star").left &&
        controls.every((r, i) => r.right <= innerWidth && (!i || r.left >= controls[i - 1].right)),
    };
  }
  const q = box("#q"),
    foot = box(".foot"),
    logo = box(".logo"),
    buttons = box(".btns");
  const offset = [q, foot, logo, buttons].map((el) =>
    Math.round(cx(el) - document.documentElement.clientWidth / 2),
  );
  return {
    ...info,
    offset,
    ok:
      offset.every((x) => Math.abs(x) <= 1) &&
      q.width > 200 &&
      q.height >= 44 &&
      q.top >= logo.bottom &&
      q.bottom <= buttons.top &&
      foot.top >= buttons.bottom &&
      document.elementFromPoint(cx(q), cy(q))?.id === "q",
  };
}
