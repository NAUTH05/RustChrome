// A reversible, text-only article view. Keep the original DOM and media alive.
(() => {
  const previous = document.getElementById('rustchrome-reader-dialog');
  if (previous instanceof HTMLDialogElement) { previous.close(); return true; }
  const source = document.querySelector('article, [role=article], main');
  if (!source) return false;
  const paragraphs = [...source.querySelectorAll('h1,h2,h3,p,blockquote,li,pre')].slice(0,1200);
  if (!paragraphs.some(p=>p.tagName === 'P')) return false;
  const dialog = document.createElement('dialog');
  dialog.id = 'rustchrome-reader-dialog';
  dialog.setAttribute('aria-label','Reader mode');
  dialog.style.cssText = 'width:min(90vw,740px);height:88vh;overflow:auto;border:none;padding:3vw;background:Canvas;color:CanvasText;color-scheme:light dark;font:19px/1.7 Georgia,serif';
  const exit = document.createElement('button');
  exit.textContent = 'Close reader'; exit.onclick = () => dialog.close();
  dialog.addEventListener('close', () => dialog.remove(), {once:true});
  dialog.append(exit);
  let remaining=500000;
  for (const p of paragraphs) {
    const text=p.innerText.trim().slice(0,remaining);
    if (!text) continue;
    const line=document.createElement(p.localName); line.textContent=text;
    dialog.append(line); remaining-=text.length; if(!remaining)break;
  }
  document.body.append(dialog); dialog.showModal(); return true;
})()
