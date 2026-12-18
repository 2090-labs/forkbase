// Unified Forkbase Cloud bridge: mounts the project dashboard directly under app.forkbase.tech/dashboard/
// using the single Cloud session cookie while preserving the project's public <ref>.forkbase.tech API/MCP URLs.
(() => {
  const scriptEl = document.currentScript || document.querySelector('script[src="/_cloud/switch.js"]');
  const ref = scriptEl?.dataset?.ref || "";
  const cloudName = scriptEl?.dataset?.name || "";
  const pub = (scriptEl?.dataset?.pub || location.origin).replace(/\/+$/, "");
  const projects = ref ? `/projects?from=${encodeURIComponent(ref)}` : "/projects";

  if (ref) {
    // Every project's dashboard shares this origin, so it shares localStorage too. What belongs to one project
    // (its address, branch, SQL drafts, diagram layout) is kept under that project's own name. Two tabs on two
    // projects never read each other's. Preferences such as the theme stay shared.
    const perProject = /^fb\.(branch$|key$|sql\.(tabs|active|draft|history)$|snippets$|start\.|vz\.|gql\.(query|variables)$)/;
    const scoped = key => `fb.cloud.${ref}.${key}`;
    try {
      const proto = Storage.prototype;
      const { getItem, setItem, removeItem } = proto;
      const local = window.localStorage;
      const rename = (store, key) => (store === local && perProject.test(key) ? scoped(key) : key);
      // Drafts saved before projects were kept apart go to the first project opened.
      for (const key of Object.keys(local).filter(k => perProject.test(k))) {
        const value = getItem.call(local, key);
        removeItem.call(local, key);
        if (key !== "fb.branch" && key !== "fb.key" && getItem.call(local, scoped(key)) === null) {
          setItem.call(local, scoped(key), value);
        }
      }
      removeItem.call(local, "fb.project");
      removeItem.call(local, "fb.api");
      proto.getItem = function (key) {
        if (this === local && String(key) === "fb.api") return pub;
        if (this === local && String(key) === "fb.project") return null;
        return getItem.call(this, rename(this, String(key)));
      };
      proto.setItem = function (key, value) {
        if (this === local && (String(key) === "fb.api" || String(key) === "fb.project")) return;
        setItem.call(this, rename(this, String(key)), value);
      };
      proto.removeItem = function (key) {
        removeItem.call(this, rename(this, String(key)));
      };
      if (cloudName) sessionStorage.setItem("fb.cloudName", cloudName);
      sessionStorage.setItem("fb.key", "fbts_cloud_unified");
    } catch {}

    // The address names the project, so a refresh, a bookmark or a shared link opens the same one.
    const named = url => {
      try {
        const u = new URL(url ?? location.href, location.href);
        if (u.origin !== location.origin || !u.pathname.startsWith("/dashboard")) return url;
        u.searchParams.set("project", ref);
        return u.href;
      } catch {
        return url;
      }
    };
    const push = history.pushState.bind(history);
    const replace = history.replaceState.bind(history);
    history.pushState = (state, title, url) => {
      const to = named(url);
      return to === location.href ? replace(state, title, to) : push(state, title, to);
    };
    history.replaceState = (state, title, url) => replace(state, title, named(url));
    replace(history.state, "", named(location.href));

    const proxyBase = `${location.origin}/_p/${encodeURIComponent(ref)}`;
    const apiPrefixes = [
      "/platform/", "/rest/", "/auth/", "/storage/", "/functions/", "/jobs/",
      "/agents/", "/evals/", "/gateway/", "/memory/", "/chat/", "/realtime/",
      "/graphql", "/oauth/", "/p/", "/b/", "/health"
    ];

    function mapHttp(raw) {
      try {
        const u = new URL(raw, location.origin);
        if (u.origin === pub) {
          return proxyBase + u.pathname + u.search;
        }
        if (u.origin === location.origin && apiPrefixes.some(p => u.pathname === p || u.pathname.startsWith(p))) {
          return proxyBase + u.pathname + u.search;
        }
      } catch {}
      return null;
    }

    const origFetch = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input?.url;
      const mapped = url ? mapHttp(url) : null;
      if (!mapped) return origFetch(input, init);
      const nextInit = { credentials: "same-origin", ...init };
      if (typeof input === "object" && !(input instanceof URL)) {
        return origFetch(new Request(mapped, input), nextInit);
      }
      return origFetch(mapped, nextInit);
    };

    const OrigWS = window.WebSocket;
    if (OrigWS) {
      const wsPub = pub.replace(/^http/, "ws");
      const wsSelf = location.origin.replace(/^http/, "ws");
      const wsProxy = `${wsSelf}/_p/${encodeURIComponent(ref)}`;
      const WrappedWS = function (url, protocols) {
        let s = String(url);
        if (s.startsWith(wsPub + "/")) {
          s = wsProxy + s.slice(wsPub.length);
        } else if (s.startsWith(wsSelf + "/") && !s.startsWith(wsSelf + "/_p/")) {
          s = wsProxy + s.slice(wsSelf.length);
        }
        return protocols !== undefined ? new OrigWS(s, protocols) : new OrigWS(s);
      };
      WrappedWS.prototype = OrigWS.prototype;
      Object.assign(WrappedWS, OrigWS);
      window.WebSocket = WrappedWS;
    }
  }

  const style = document.createElement("style");
  style.textContent = `
    .crumb .ctx:has(.ctx-br) > .ctx-seg:first-child,
    .crumb .ctx:has(.ctx-br) > .ctx-sep,
    .ctx-pop section[aria-labelledby="ctx-p"] { display:none }
    .crumb .ctx > .ctx-br { display:flex !important }
  `;
  document.head.append(style);

  const isProjects = path => /^\/dashboard\/settings\/projects\/?$/.test(path);
  document.addEventListener("click", event => {
    const link = event.target.closest?.("a[href]");
    if (!link || link.origin !== location.origin || !isProjects(link.pathname)) return;
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    event.stopPropagation();
    location.assign(projects);
  }, true);

  function attach() {
    if (isProjects(location.pathname)) {
      location.replace(projects);
      return;
    }
    const bar = document.querySelector("header.top");
    if (bar && !bar.querySelector("[data-cloud-switch]")) {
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
  }

  const startObserver = () => {
    if (!document.body) return;
    let queued = false;
    const soon = () => {
      if (queued) return;
      queued = true;
      setTimeout(() => {
        queued = false;
        attach();
      }, 50);
    };
    new MutationObserver(soon).observe(document.body, { childList: true, subtree: true });
    attach();
  };
  if (document.body) startObserver();
  else document.addEventListener("DOMContentLoaded", startObserver, { once: true });
})();
