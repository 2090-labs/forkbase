document.addEventListener("DOMContentLoaded", () => {
  const shell = document.querySelector(".console, .ws");
  if (!shell) return;
  window.addEventListener("pageshow", event => {
    if (event.persisted && location.pathname !== "/account/mcp") location.reload();
  });
  for (const button of shell.querySelectorAll("[data-copy-value]")) {
    if (!navigator.clipboard) continue;
    button.hidden = false;
    const label = button.textContent;
    button.onclick = async () => {
      try {
        await navigator.clipboard.writeText(button.dataset.copyValue || "");
        button.textContent = "Copied";
      } catch {
        button.textContent = "Copy failed";
      }
      setTimeout(() => button.textContent = label, 1800);
    };
  }
  for (const group of shell.querySelectorAll("[data-tabs]")) {
    const tabs = [...group.querySelectorAll("[role=tab]")];
    const panels = [...group.querySelectorAll("[data-tab-panel]")];
    const activate = name => {
      tabs.forEach(t => t.setAttribute("aria-selected", String(t.dataset.tab === name)));
      panels.forEach(p => { p.hidden = p.dataset.tabPanel !== name; });
    };
    const show = name => tabs.forEach(t => { t.tabIndex = t.dataset.tab === name ? 0 : -1; });
    show(tabs[0]?.dataset.tab);
    tabs.forEach((t, i) => {
      t.onclick = () => { activate(t.dataset.tab); show(t.dataset.tab); };
      t.onkeydown = e => {
        const step = {ArrowRight: 1, ArrowLeft: -1}[e.key];
        if (!step) return;
        const next = tabs[(i + step + tabs.length) % tabs.length];
        next.click();
        next.focus();
      };
    });
  }
  for (const input of shell.querySelectorAll("[data-filter]")) {
    const list = shell.querySelector(input.dataset.filter);
    if (!list) continue;
    const items = [...list.querySelectorAll("[data-filter-item]")];
    const none = input.dataset.filterNone && shell.querySelector(input.dataset.filterNone);
    input.oninput = () => {
      const term = input.value.toLowerCase().trim();
      items.forEach(el => { el.hidden = !el.dataset.filterItem.toLowerCase().includes(term); });
      if (none) none.hidden = items.some(el => !el.hidden);
    };
  }
  const toggle = shell.querySelector(".nav-toggle");
  const nav = shell.querySelector("#side");
  // Only the platform admin has a sidebar.
  const setMenu = open => {
    if (!nav) return;
    nav.classList.toggle("expanded", open);
    toggle.setAttribute("aria-expanded", String(open));
  };
  if (toggle) toggle.onclick = () => {
    const open = !nav.classList.contains("expanded");
    setMenu(open);
    if (open) nav.querySelector("summary, a")?.focus();
  };
  matchMedia("(max-width:900px)").addEventListener("change", () => setMenu(false));
  const closeMenus = target => {
    shell.querySelectorAll(".pop[open]").forEach(menu => {
      if (!menu.contains(target)) menu.open = false;
    });
    if (nav && !nav.contains(target) && !toggle.contains(target)) setMenu(false);
  };
  document.addEventListener("click", event => closeMenus(event.target));
  document.addEventListener("keydown", e => {
    if (e.key !== "Escape") return;
    if (nav?.classList.contains("expanded")) toggle.focus();
    const menu = shell.querySelector(".pop[open]");
    closeMenus(null);
    menu?.querySelector("summary").focus();
  });
  const find = shell.querySelector(".find");
  const dialog = shell.querySelector(".finder");
  if (find && dialog) finder();
  function finder() {
  const query = dialog.querySelector("input");
  const links = [...dialog.querySelectorAll("a")];
  const matches = () => links.filter(link => !link.hidden);
  query.oninput = () => {
    const term = query.value.toLowerCase().trim();
    links.forEach(link => {link.hidden = !link.textContent.toLowerCase().includes(term)});
    dialog.querySelector("p").hidden = matches().length !== 0;
  };
  dialog.querySelector("button").onclick = () => dialog.close();
  dialog.onclick = e => { if (e.target === dialog) dialog.close(); };
  find.hidden = false;
  find.onclick = () => {
    query.value = "";
    query.oninput();
    dialog.showModal();
    query.focus();
  };
  dialog.onkeydown = e => {
    const visible = matches();
    if (e.key === "Enter" && e.target === query) visible[0]?.click();
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const index = visible.indexOf(document.activeElement) + (e.key === "ArrowDown" ? 1 : -1);
      (visible[index] || query).focus();
    }
  };
  document.addEventListener("keydown", e => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k" && !document.querySelector("dialog[open]")) {
      e.preventDefault();
      find.click();
    }
  });
  }

  for (const form of shell.querySelectorAll(".credential")) {
    const input = form.querySelector("input[readonly]");
    const reveal = form.querySelector(".reveal-key");
    const copy = form.querySelector(".copy-key");
    const status = form.querySelector("small");
    let timer;
    const hide = () => {
      clearTimeout(timer);
      input.value = "";
      reveal.textContent = "Reveal";
      copy.hidden = true;
      status.textContent = "";
    };
    form.onsubmit = async event => {
      event.preventDefault();
      if (input.value) return hide();
      reveal.disabled = true;
      form.setAttribute("aria-busy", "true");
      status.textContent = "Loading key…";
      const controller = new AbortController();
      const deadline = setTimeout(() => controller.abort(), 15000);
      try {
        const res = await fetch(form.action, {method:"POST", signal:controller.signal, body:new URLSearchParams(new FormData(form)),redirect:"error",cache:"no-store"});
        if (!res.ok || !res.headers.get("content-type")?.startsWith("text/plain")) throw Error();
        const value = await res.text();
        if (document.hidden) return;
        input.value = value;
        reveal.textContent = "Hide";
        copy.hidden = !navigator.clipboard;
        status.textContent = "Hidden again in 30 seconds.";
        timer = setTimeout(hide, 30000);
      } catch {
        status.textContent = "Could not load key. Refresh the page and check your access.";
      } finally {
        clearTimeout(deadline);
        reveal.disabled = false;
        form.removeAttribute("aria-busy");
      }
    };
    copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(input.value);
        status.textContent = "Copied";
      } catch {input.select(); status.textContent = "Copy the selected key manually."}
    };
    document.addEventListener("visibilitychange", () => {if (document.hidden) hide()});
    window.addEventListener("pagehide", hide);
  }

  // A running project says when agents wait for a decision in it. Only running projects are asked.
  for (const node of shell.querySelectorAll("[data-live]")) {
    const r = node.dataset.live;
    fetch(`/_p/${r}/platform/v1/project`, {redirect: "error", headers: {"x-forkbase-glance": "1"}}).then(res => res.ok ? res.json() : null).then(p => {
      const held = p?.counts?.held;
      if (!held) return;
      const link = document.createElement("a");
      link.href = `/projects/${r}/enter?next=/dashboard/agents/approvals/`;
      link.textContent = held === 1 ? "1 change waiting for you" : `${held} changes waiting for you`;
      node.prepend(link);
    }).catch(() => {});
  }

  // Transitions can finish while the dashboard is loading. Preserve open forms.
  shell.querySelectorAll("[data-watch]").forEach(node => {
    let attempts = 0;
    const poll = async () => {
      try {
        const res = await fetch("/projects/" + node.dataset.watch + "/state", {redirect:"error"});
        if (!res.ok) throw Error();
        if (!["busy","creating"].includes(await res.text())) {
          if (location.pathname.endsWith("/restore") || document.querySelector("dialog[open],.destructive[open],.credential input[readonly]:not(:placeholder-shown)")) {
            node.textContent = "Refresh for latest status";
          } else location.replace("/projects" + (location.pathname === "/projects" ? location.search : "/" + node.dataset.watch));
          return;
        }
      } catch { node.textContent = "Refresh to check status"; return; }
      if (++attempts < 20) setTimeout(poll, 3000);
      else node.textContent = "Still updating. Refresh to check.";
    };
    setTimeout(poll, 3000);
  });
});

// A slow page keeps the one you're on, with a line across the top. Fast loads never flash it.
(() => {
  let delay, timeout;
  const line = document.createElement("div");
  line.className = "fb-pending";
  line.innerHTML = '<b role="status"></b>';
  const clear = () => {
    clearTimeout(delay);
    clearTimeout(timeout);
    line.remove();
  };
  const pending = (target, label) => {
    clear();
    delay = setTimeout(() => {
      (target.closest("dialog[open]") || document.body).append(line);
      line.firstElementChild.textContent = label;
      timeout = setTimeout(clear, 30000);
    }, 140);
  };
  document.addEventListener("click", event => {
    const link = event.target.closest("a[href]");
    if (!link || event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey ||
        link.target || link.origin !== location.origin || link.hash || link.hasAttribute("download")) return;
    pending(link, "Loading");
  });
  document.addEventListener("submit", event => {
    if (event.defaultPrevented) return;
    const button = event.submitter;
    pending(event.target, button?.disabled ? button.textContent : "Saving");
  });
  window.addEventListener("pageshow", clear);
  window.addEventListener("pagehide", clear);
  document.addEventListener("keydown", event => { if (event.key === "Escape") clear(); });
})();
