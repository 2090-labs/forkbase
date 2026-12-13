// The dashboard mounts after session validation and remounts on sign-in.
(() => {
  const projects = "/_cloud/projects";
  const style = document.createElement("style");
  style.textContent = `
    .crumb .ctx:has(.ctx-br) > .ctx-seg:first-child,
    .crumb .ctx:has(.ctx-br) > .ctx-sep,
    .ctx-pop section[aria-labelledby="ctx-p"] { display:none }
    .crumb .ctx > .ctx-br { display:flex !important }
  `;
  document.head.append(style);

  // Cover just the initial Cloud session check, without modifying the hydrated app tree.
  const root = document.documentElement;
  let cloudSession = false;
  try { cloudSession = sessionStorage.getItem("fb.key")?.startsWith("fbts_cloud_"); } catch {}
  if (cloudSession) {
    style.textContent += `
      html[data-fb-wait]::after {
        content:"Opening dashboard…"; position:fixed; inset:0; z-index:9999;
        font:500 14px system-ui; color:#bbb; padding:12vh 10vw; pointer-events:none;
        background:linear-gradient(#242424 0 0) 10vw 21vh / 26vw 4vh,
          linear-gradient(#202020 0 0) 10vw 29vh / 51vw 32vh,
          linear-gradient(#202020 0 0) 64vw 29vh / 26vw 32vh,
          linear-gradient(#202020 0 0) 10vw 66vh / 60vw 2vh, #101010;
        background-repeat:no-repeat;
      }
      @media (prefers-reduced-motion:no-preference) {
        html[data-fb-wait]::after{animation:fb-enter 1s alternate infinite}
        @keyframes fb-enter{to{filter:brightness(1.2)}}
      }`;
    const ready = () => document.querySelector("header.top, input[type=password], [role=alert]");
    const delay = setTimeout(() => { if (!ready()) root.dataset.fbWait = ""; }, 160);
    const finish = () => {
      clearTimeout(delay);
      delete root.dataset.fbWait;
      observer.disconnect();
    };
    const observer = new MutationObserver(() => { if (ready()) finish(); });
    observer.observe(document.body, {childList:true,subtree:true});
    setTimeout(finish, 8000);
    window.addEventListener("pagehide", finish, {once:true});
  }
  const isProjects = path => /^\/dashboard\/settings\/projects\/?$/.test(path);
  // Next handles internal links without requesting another HTML document.
  document.addEventListener("click", event => {
    const link = event.target.closest?.("a[href]");
    if (!link || link.origin !== location.origin || !isProjects(link.pathname)) return;
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    event.stopPropagation();
    location.assign(projects);
  }, true);

  function attach() {
    // Also cover command palette and programmatic navigation.
    if (isProjects(location.pathname)) {
      location.replace(projects);
      return;
    }
    const bar = document.querySelector("header.top");
    if (!bar || bar.querySelector("[data-cloud-switch]")) return;
    const link = document.createElement("a");
    link.dataset.cloudSwitch = "";
    link.href = projects;
    link.className = "ctx";
    link.textContent = "Switch project";
    link.style.cssText = "flex:none;white-space:nowrap;text-decoration:none;font-size:13px;padding:0 8px";
    const crumb = bar.querySelector("nav.crumb");
    if (crumb) crumb.before(link);
    else bar.prepend(link);
  }
  new MutationObserver(attach).observe(document.body, { childList: true, subtree: true });
  attach();
})();
