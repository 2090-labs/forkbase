document.addEventListener("DOMContentLoaded", () => {
  const shell = document.querySelector(".console");
  if (!shell) return;
  window.addEventListener("pageshow", event => {
    if (event.persisted && location.pathname !== "/account/mcp") location.reload();
  });
  for (const button of shell.querySelectorAll("[data-copy-text]")) {
    if (!navigator.clipboard) continue;
    button.hidden = false;
    const label = button.textContent;
    button.onclick = async () => {
      const field = button.previousElementSibling;
      try {
        await navigator.clipboard.writeText(field.value ?? field.textContent);
        button.textContent = "Copied";
      } catch {
        field.select?.();
        button.textContent = "Copy manually";
      }
      setTimeout(() => button.textContent = label, 1800);
    };
  }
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
    tabs.forEach(t => { t.onclick = () => activate(t.dataset.tab); });
  }
  for (const input of shell.querySelectorAll("[data-filter]")) {
    const list = shell.querySelector(input.dataset.filter);
    if (!list) continue;
    const items = [...list.querySelectorAll("[data-filter-item]")];
    const chips = [...shell.querySelectorAll(`[data-state-filter="${input.dataset.filter}"]`)];
    let state = "all";
    const apply = () => {
      const term = input.value.toLowerCase().trim();
      items.forEach(el => {
        const matchText = el.dataset.filterItem.toLowerCase().includes(term);
        const matchState = state === "all" || el.dataset.state === state;
        el.hidden = !(matchText && matchState);
      });
    };
    input.oninput = apply;
    chips.forEach(btn => {
      btn.onclick = () => {
        state = btn.dataset.stateValue || "all";
        chips.forEach(c => c.setAttribute("aria-pressed", String(c === btn)));
        apply();
      };
    });
  }
  for (const nameInput of shell.querySelectorAll("[data-slug-source]")) {
    const out = shell.querySelector(nameInput.dataset.slugSource);
    const chips = [...shell.querySelectorAll("[data-fill-target]")];
    const updatePreview = () => {
      const clean = nameInput.value.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
      if (out) out.textContent = clean || "my-app";
      chips.forEach(c => c.setAttribute("aria-pressed", String(nameInput.value.trim() === c.dataset.fillValue)));
    };
    nameInput.addEventListener("input", updatePreview);
    chips.forEach(chip => {
      chip.onclick = () => {
        nameInput.value = chip.dataset.fillValue || "";
        updatePreview();
        nameInput.focus();
      };
    });
    updatePreview();
  }
  const toggle = shell.querySelector(".nav-toggle");
  const nav = shell.querySelector("#side");
  const setMenu = open => {
    nav.classList.toggle("expanded", open);
    toggle.setAttribute("aria-expanded", String(open));
  };
  toggle.onclick = () => {
    const open = !nav.classList.contains("expanded");
    setMenu(open);
    if (open) nav.querySelector("summary, a")?.focus();
  };
  matchMedia("(max-width:900px)").addEventListener("change", () => setMenu(false));
  const closeMenus = target => {
    shell.querySelectorAll(".pop[open]").forEach(menu => {
      if (!menu.contains(target)) menu.open = false;
    });
    if (!nav.contains(target) && !toggle.contains(target)) setMenu(false);
  };
  document.addEventListener("click", event => closeMenus(event.target));
  const find = shell.querySelector(".find");
  const dialog = shell.querySelector(".finder");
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
    if (e.key === "Escape") {
      if (nav.classList.contains("expanded")) toggle.focus();
      closeMenus(null);
    }
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k" && !document.querySelector("dialog[open]")) {
      e.preventDefault();
      find.click();
    }
  });

  for (const form of shell.querySelectorAll(".credential")) {
    const input = form.querySelector("input[readonly]");
    const reveal = form.querySelector(".line");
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
        status.textContent = "Hides automatically in 30 seconds.";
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

  // First-time guided walkthrough controller
  const tour = document.getElementById("fb-tour");
  if (tour) {
    const steps = [...tour.querySelectorAll("[data-tour-step]")];
    const segs = [...tour.querySelectorAll("[data-tour-jump]")];
    const counter = document.getElementById("fb-tour-count");
    let focusedEl = null;
    const clearFocus = () => {
      if (focusedEl) {
        focusedEl.classList.remove("tour-focus");
        focusedEl = null;
      }
    };
    const showStep = idx => {
      const i = Math.max(0, Math.min(steps.length - 1, idx));
      clearFocus();
      steps.forEach((el, k) => { el.hidden = k !== i; });
      segs.forEach((el, k) => el.setAttribute("aria-current", String(k === i)));
      if (counter) counter.textContent = `Step ${i + 1} / ${steps.length}`;
      try { sessionStorage.setItem("fb.tour.step", String(i)); } catch {}
      const active = steps[i];
      const sel = active?.dataset.tourTarget || "";
      if (sel) {
        for (const s of sel.split(",")) {
          const hit = document.querySelector(s.trim());
          if (hit && hit.offsetParent !== null) {
            focusedEl = hit;
            hit.classList.add("tour-focus");
            hit.scrollIntoView({ block: "nearest", behavior: "smooth" });
            break;
          }
        }
      }
      const actionLink = active?.querySelector("[data-tour-action]");
      if (actionLink && i === 1 && document.getElementById("name")) {
        actionLink.onclick = e => {
          e.preventDefault();
          const inp = document.getElementById("name");
          inp.focus();
          inp.scrollIntoView({ block: "center", behavior: "smooth" });
        };
      } else if (actionLink && i === 3 && document.querySelector(".search-btn")) {
        actionLink.onclick = e => {
          e.preventDefault();
          document.querySelector(".search-btn")?.click();
        };
      } else if (actionLink) {
        actionLink.onclick = null;
      }
    };
    let initial = Number(tour.dataset.tourDefault || "0");
    try {
      const saved = sessionStorage.getItem("fb.tour.step");
      if (saved !== null) {
        const n = Number(saved);
        if (!Number.isNaN(n) && n >= 0 && n < steps.length) initial = n;
      }
    } catch {}
    showStep(initial);
    segs.forEach(b => { b.onclick = () => showStep(Number(b.dataset.tourJump)); });
    tour.querySelectorAll("[data-tour-next]").forEach(b => {
      b.onclick = () => {
        const cur = steps.findIndex(s => !s.hidden);
        showStep(cur + 1);
      };
    });
    tour.querySelectorAll("[data-tour-prev]").forEach(b => {
      b.onclick = () => {
        const cur = steps.findIndex(s => !s.hidden);
        showStep(cur - 1);
      };
    });
    const doneForm = tour.querySelector("[data-tour-dismiss]");
    if (doneForm) {
      doneForm.addEventListener("submit", async event => {
        event.preventDefault();
        clearFocus();
        tour.hidden = true;
        try { sessionStorage.removeItem("fb.tour.step"); } catch {}
        const body = new URLSearchParams(new FormData(doneForm));
        body.set("async", "1");
        try { await fetch("/tour/complete", { method: "POST", body }); } catch {}
      });
    }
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

// Keep the shell visible during a slow document navigation. Fast loads never flash a placeholder.
(() => {
  let delay, timeout, region;
  const skeleton = document.createElement("section");
  skeleton.className = "fb-pending";
  skeleton.innerHTML = '<b role="status"></b><div aria-hidden="true"><i></i><i></i><i></i><i></i></div>';
  const clear = () => {
    clearTimeout(delay);
    clearTimeout(timeout);
    skeleton.remove();
    region?.removeAttribute("aria-busy");
  };
  const pending = (target, label) => {
    clear();
    region = target.closest("dialog[open]") || document.querySelector(".workspace, .auth");
    if (!region) return;
    delay = setTimeout(() => {
      region.setAttribute("aria-busy", "true");
      skeleton.firstElementChild.textContent = label;
      region.append(skeleton);
      if (region.matches(".workspace")) {
        skeleton.style.paddingTop = Math.max(36, 100 - region.getBoundingClientRect().top) + "px";
      } else skeleton.style.paddingTop = "";
      timeout = setTimeout(clear, 30000);
    }, 140);
  };
  document.addEventListener("click", event => {
    const link = event.target.closest("a[href]");
    if (!link || event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey ||
        link.target || link.origin !== location.origin || link.hash || link.hasAttribute("download")) return;
    pending(link, "Loading…");
  });
  document.addEventListener("submit", event => {
    if (event.defaultPrevented) return;
    const button = event.submitter;
    pending(event.target, button?.disabled ? button.textContent : "Saving changes…");
  });
  window.addEventListener("pageshow", clear);
  window.addEventListener("pagehide", clear);
  document.addEventListener("keydown", event => { if (event.key === "Escape") clear(); });
})();
