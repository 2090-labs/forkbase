const root = document.documentElement;
try {
  root.dataset.theme = localStorage.getItem("fb.theme") || "dark";
} catch {}

document.addEventListener("DOMContentLoaded", () => {
  const theme = document.querySelector(".theme");
  if (!theme) return;
  theme.hidden = false;
  theme.onclick = () => {
    const next = root.dataset.theme === "light" ? "dark" : "light";
    root.dataset.theme = next;
    try { localStorage.setItem("fb.theme", next); } catch {}
  };

  const reveal = document.querySelector(".reveal");
  if (reveal) {
    const field = document.getElementById("password");
    reveal.hidden = false;
    reveal.onclick = () => {
      const show = field.type === "password";
      field.type = show ? "text" : "password";
      reveal.setAttribute("aria-label", show ? "Hide password" : "Show password");
    };
  }

  // Times are written on the server without a time zone. Say the exact local moment on hover, and dates to act by in full.
  for (const time of document.querySelectorAll("time[data-unix]")) {
    const date = new Date(Number(time.dataset.unix) * 1000);
    time.dateTime = date.toISOString();
    time.title = date.toLocaleString();
    if (time.hasAttribute("data-deadline")) {
      time.textContent = "before " + date.toLocaleString(undefined, {day:"numeric",month:"short",hour:"numeric",minute:"2-digit"});
    }
  }
  const clock = at => new Date(Number(at) * 1000).toLocaleTimeString(undefined, {hour:"numeric",minute:"2-digit"});
  for (const el of document.querySelectorAll(".chart [data-hour]")) {
    if (el.tagName === "title") el.textContent = clock(el.dataset.hour) + ": " + el.textContent;
    else if (el.textContent !== "now") el.textContent = clock(el.dataset.hour);
  }

  // Waiting on the link in the email: move on by itself once it's opened, in this browser or on a phone.
  if (document.querySelector("[data-await-email]")) {
    const ask = async () => {
      if (document.hidden) return;
      try {
        const res = await fetch("/verify/state", {redirect:"error"});
        if (res.ok && await res.text() === "confirmed") location.replace("/projects?m=verified");
      } catch {}
    };
    setInterval(ask, 5000);
    document.addEventListener("visibilitychange", ask);
  }

  // Making a project takes a while. Say what is happening and for how long it has been.
  for (const form of document.querySelectorAll("[data-making]")) {
    form.addEventListener("submit", () => {
      const line = form.querySelector(".making");
      const time = line.querySelector("span");
      const from = Date.now();
      line.hidden = false;
      form.classList.add("is-making");
      const tick = setInterval(() => { time.textContent = Math.round((Date.now() - from) / 1000) + " s"; }, 1000);
      window.addEventListener("pageshow", () => {
        clearInterval(tick);
        line.hidden = true;
        form.classList.remove("is-making");
      }, {once: true});
    });
  }
  for (const form of document.querySelectorAll("[data-autosave]")) {
    const save = form.querySelector("button");
    save.hidden = true;
    form.querySelector("select").onchange = () => form.requestSubmit(save);
  }
  document.addEventListener("submit", event => {
    const ask = event.target.dataset?.confirm;
    if (ask && !window.confirm(ask)) {
      event.preventDefault();
      event.stopImmediatePropagation();
    }
  }, true);

  const actions = { "/signin": "Signing in…", "/signup": "Creating account…", "/projects": "Creating…",
    "/forgot": "Sending…", "/reset": "Updating…" };
  document.addEventListener("submit", event => {
    const button = event.submitter;
    const path = event.target.getAttribute("action");
    const label = Object.hasOwn(actions, path) ? actions[path] :
      path.endsWith("/open") ? "Opening…" : path.endsWith("/restore") ? "Restoring…" : "";
    if (!button || !label) return;
    // Preserve the clicked shortcut's destination before disabling the submitter.
    if (button.name === "next") {
      const target = document.createElement("input");
      target.type = "hidden";
      target.name = "next";
      target.value = button.value;
      event.target.append(target);
      window.addEventListener("pageshow", () => target.remove(), {once: true});
    }
    button.disabled = true;
    // A row's own name opens it: mark the row instead of replacing the name.
    if (button.matches(".p-name")) {
      const row = button.closest(".project");
      row.classList.add("opening");
      window.addEventListener("pageshow", () => { button.disabled = false; row.classList.remove("opening"); }, {once: true});
      return;
    }
    const content = [...button.childNodes];
    button.textContent = label;
    window.addEventListener("pageshow", () => {
      button.disabled = false;
      button.replaceChildren(...content);
    }, { once: true });
  });
});
