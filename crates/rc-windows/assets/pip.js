(() => {
  if (!document.pictureInPictureEnabled) return false;
  if (document.pictureInPictureElement) { document.exitPictureInPicture(); return true; }
  const video = [...document.querySelectorAll('video')].find(v=>!v.paused && !v.disablePictureInPicture && v.readyState>=2);
  if (!video) return false;
  // Native PiP needs a trusted gesture in the content controller itself.
  const button = document.createElement('button');
  button.textContent = 'Open picture-in-picture';
  button.style.cssText = 'position:fixed;top:16px;right:16px;z-index:2147483647;border:0;border-radius:8px;background:#164dad;color:white;font:16px system-ui;padding:12px';
  button.onclick = async () => {
    try { await video.requestPictureInPicture(); button.remove(); }
    catch {button.textContent = 'Picture-in-picture unavailable';}
  };
  document.body.append(button);button.focus();setTimeout(()=>button.remove(),10000);return true;
})()
