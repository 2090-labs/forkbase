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
    .fb-tour-dock{position:fixed;right:24px;bottom:24px;z-index:9999;width:min(380px,calc(100vw - 32px));background:#141414;background-image:linear-gradient(180deg,rgba(255,255,255,.045),rgba(255,255,255,.01));color:#f1f1f3;border:1px solid rgba(255,255,255,.14);border-radius:14px;box-shadow:0 20px 44px rgba(0,0,0,.55),0 0 0 1px rgba(255,255,255,.04);padding:16px;display:flex;flex-direction:column;gap:12px;font:13px/1.45 -apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}
    .fb-tour-head{display:flex;align-items:center;gap:8px}
    .fb-tour-badge{display:inline-flex;align-items:center;height:20px;padding:0 8px;border-radius:99px;background:rgba(249,69,18,.14);border:1px solid rgba(249,69,18,.34);color:#ff8664;font-size:11px;font-weight:600;letter-spacing:.04em;text-transform:uppercase}
    .fb-tour-count{font-size:12px;color:#9b9ba3;font-variant-numeric:tabular-nums}
    .fb-tour-sp{flex:1}
    .fb-tour-prog{display:grid;grid-template-columns:repeat(4,minmax(0,1fr));gap:5px}
    .fb-tour-seg{height:4px;border-radius:99px;background:rgba(255,255,255,.12);border:0;padding:0;cursor:pointer;transition:background 140ms ease}
    .fb-tour-seg[aria-current="true"]{background:#f94512}
    .fb-tour-title{font-size:14.5px;font-weight:600;color:#ffffff;margin:0}
    .fb-tour-copy{margin:0;color:#a8a8b2;font-size:12.8px;line-height:1.5}
    .fb-tour-actions{display:flex;align-items:center;gap:6px;padding-top:2px}
    .fb-tour-btn{display:inline-flex;align-items:center;justify-content:center;height:28px;padding:0 11px;border-radius:7px;font:500 12.5px/1 inherit;cursor:pointer;text-decoration:none;border:1px solid rgba(255,255,255,.14);background:rgba(255,255,255,.05);color:#f1f1f3}
    .fb-tour-btn[hidden]{display:none}
    .fb-tour-btn:hover{background:rgba(255,255,255,.1)}
    .fb-tour-btn-ghost{background:transparent;border-color:transparent;color:#9b9ba3}
    .fb-tour-btn-ghost:hover{color:#fff;background:rgba(255,255,255,.06)}
    .fb-tour-btn-primary{background:#f94512;border-color:#f94512;color:#fff}
    .fb-tour-btn-primary:hover{background:#ff5726;border-color:#ff5726}
    .fb-tour-focus{outline:2px solid #f94512 !important;outline-offset:3px !important;box-shadow:0 0 0 6px rgba(249,69,18,.18) !important}
    @media(max-width:600px){.fb-tour-dock{right:14px;left:14px;bottom:14px;width:auto}}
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

  const tourEnabled = scriptEl?.dataset?.tour === "1";
  const tourCsrf = scriptEl?.dataset?.csrf || "";
  const dashSteps = [
    {
      title: "Tables, SQL & live API",
      copy: "Inspect Postgres tables, run queries, and view instant REST endpoints for this project from the navigation rail.",
      target: "aside nav a[href*='table'], aside nav a[href*='sql'], aside nav a, nav a",
      actionLabel: "Open SQL editor",
      actionHref: "/dashboard/sql/"
    },
    {
      title: "Agents work on a copy",
      copy: "Each agent run changes its own copy of your data. Changes your policy won't merge alone wait for you in Approvals.",
      target: "a[href*='approvals'], a[href*='/agents'], header.top",
      actionLabel: "Open Approvals",
      actionHref: "/dashboard/agents/approvals/"
    },
    {
      title: "Auth, Storage & Settings",
      copy: "Configure project auth providers, S3-compatible buckets, webhooks, and client API keys in one dashboard.",
      target: "a[href*='auth'], a[href*='storage'], a[href*='setting']",
      actionLabel: "Project settings",
      actionHref: "/dashboard/settings/"
    },
    {
      title: "Back to Forkbase Cloud fleet",
      copy: "Use Switch project anytime to return to all projects, usage metrics, billing, organizations, or MCP OAuth connections.",
      target: "[data-cloud-switch], header.top",
      actionLabel: "Switch project",
      actionHref: projects
    }
  ];
  let tourDismissed = false;
  let tourWaiting = false;
  let tourFocused = null;
  const clearTourFocus = () => {
    if (tourFocused) {
      tourFocused.classList.remove("fb-tour-focus");
      tourFocused = null;
    }
  };
  const applyTourStep = (dock, idx) => {
    const i = Math.max(0, Math.min(dashSteps.length - 1, idx));
    const step = dashSteps[i];
    try { sessionStorage.setItem("fb.dash.tour.step", String(i)); } catch {}
    const countEl = dock.querySelector("[data-fb-tour-count]");
    const titleEl = dock.querySelector("[data-fb-tour-title]");
    const copyEl = dock.querySelector("[data-fb-tour-copy]");
    const actionEl = dock.querySelector("[data-fb-tour-action]");
    const prevEl = dock.querySelector("[data-fb-tour-prev]");
    const nextEl = dock.querySelector("[data-fb-tour-next]");
    if (countEl) countEl.textContent = `Step ${i + 1} / ${dashSteps.length}`;
    if (titleEl) titleEl.textContent = step.title;
    if (copyEl) copyEl.textContent = step.copy;
    if (actionEl) {
      actionEl.textContent = step.actionLabel;
      actionEl.setAttribute("href", ref && step.actionHref.startsWith("/dashboard/")
        ? `${step.actionHref}?project=${encodeURIComponent(ref)}`
        : step.actionHref);
    }
    if (prevEl) prevEl.hidden = i === 0;
    if (nextEl) nextEl.textContent = i + 1 < dashSteps.length ? "Next →" : "Done ✓";
    dock.querySelectorAll("[data-fb-tour-jump]").forEach((b, k) => {
      b.setAttribute("aria-current", String(k === i));
    });
    focusTour(i);
  };
  // Outlines the part of the page a step is about.
  const focusTour = i => {
    let hit = null;
    for (const s of dashSteps[i].target.split(",")) {
      const cand = document.querySelector(s.trim());
      if (cand && cand.offsetParent !== null) {
        hit = cand;
        break;
      }
    }
    if (hit !== tourFocused) {
      clearTourFocus();
      if (hit) {
        tourFocused = hit;
        hit.classList.add("fb-tour-focus");
      }
    }
  };
  const dismissTour = async dock => {
    tourDismissed = true;
    clearTourFocus();
    dock?.remove();
    try {
      sessionStorage.removeItem("fb.dash.tour.step");
      sessionStorage.removeItem("fb.tour.step");
    } catch {}
    const body = new URLSearchParams();
    body.set("csrf", tourCsrf);
    body.set("async", "1");
    try { await fetch("/tour/complete", { method: "POST", body, credentials: "same-origin" }); } catch {}
  };
  const attachTour = () => {
    if (!tourEnabled || tourDismissed || !document.body) return;
    let dock = document.getElementById("fb-dash-tour");
    // The dashboard's own "Get started" card already guides: two guides at once compete. It can take a moment to
    // come up on the Overview page, so the walkthrough waits for it there.
    try {
      if (document.getElementById("start-h")) sessionStorage.setItem("fb.dash.guide", "1");
      if (sessionStorage.getItem("fb.dash.guide")) {
        clearTourFocus();
        dock?.remove();
        return;
      }
    } catch {}
    const wait = 2500 - performance.now();
    if (!dock && wait > 0 && location.pathname === "/dashboard/") {
      if (!tourWaiting) {
        tourWaiting = true;
        setTimeout(attach, wait + 10);
      }
      return;
    }
    let stepIdx = 0;
    try {
      const saved = sessionStorage.getItem("fb.dash.tour.step");
      if (saved !== null) {
        const n = Number(saved);
        if (!Number.isNaN(n) && n >= 0 && n < dashSteps.length) stepIdx = n;
      }
    } catch {}
    if (dock) {
      // The page re-rendered under the walkthrough: only the outline may need a new element. Rewriting the dock
      // here would count as another page change and never stop.
      if (!tourFocused?.isConnected || tourFocused.offsetParent === null) focusTour(stepIdx);
    } else {
      dock = document.createElement("aside");
      dock.id = "fb-dash-tour";
      dock.className = "fb-tour-dock";
      dock.setAttribute("aria-label", "Guided walkthrough");
      dock.innerHTML = `
        <div class="fb-tour-head">
          <span class="fb-tour-badge">Quickstart</span>
          <span class="fb-tour-count" data-fb-tour-count></span>
          <span class="fb-tour-sp"></span>
          <button type="button" class="fb-tour-btn fb-tour-btn-ghost" data-fb-tour-skip>Skip</button>
        </div>
        <div class="fb-tour-prog" role="tablist" aria-label="Dashboard walkthrough steps">
          ${dashSteps.map((_, idx) => `<button type="button" class="fb-tour-seg" data-fb-tour-jump="${idx}" aria-label="Step ${idx + 1} of ${dashSteps.length}"></button>`).join("")}
        </div>
        <h3 class="fb-tour-title" data-fb-tour-title></h3>
        <p class="fb-tour-copy" data-fb-tour-copy></p>
        <div class="fb-tour-actions">
          <a class="fb-tour-btn" data-fb-tour-action href="/dashboard/"></a>
          <span class="fb-tour-sp"></span>
          <button type="button" class="fb-tour-btn fb-tour-btn-ghost" data-fb-tour-prev>Back</button>
          <button type="button" class="fb-tour-btn fb-tour-btn-primary" data-fb-tour-next>Next →</button>
        </div>
      `;
      dock.querySelector("[data-fb-tour-skip]").addEventListener("click", () => dismissTour(dock));
      dock.querySelectorAll("[data-fb-tour-jump]").forEach(b => {
        b.addEventListener("click", () => applyTourStep(dock, Number(b.dataset.fbTourJump)));
      });
      dock.querySelector("[data-fb-tour-prev]").addEventListener("click", () => {
        const cur = Number(sessionStorage.getItem("fb.dash.tour.step") || "0") || 0;
        applyTourStep(dock, cur - 1);
      });
      dock.querySelector("[data-fb-tour-next]").addEventListener("click", () => {
        const cur = Number(sessionStorage.getItem("fb.dash.tour.step") || "0") || 0;
        if (cur + 1 >= dashSteps.length) dismissTour(dock);
        else applyTourStep(dock, cur + 1);
      });
      applyTourStep(dock, stepIdx);
      document.body.append(dock);
    }
  };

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
    attachTour();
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
