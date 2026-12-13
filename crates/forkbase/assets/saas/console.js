const root = document.documentElement;
try {
  root.dataset.theme = localStorage.getItem("fb.theme") || "dark";
} catch {}

document.addEventListener("DOMContentLoaded", () => {
  const theme = document.querySelector(".theme");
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

  if (navigator.clipboard) document.querySelectorAll(".copy").forEach(button => {
    button.hidden = false;
    let timer;
    button.onclick = async () => {
      const code = button.previousElementSibling;
      const status = button.nextElementSibling;
      try {
        await navigator.clipboard.writeText(code.textContent);
        status.textContent = "Copied";
      } catch {
        window.getSelection()?.selectAllChildren(code);
        status.textContent = "Copy manually";
      }
      clearTimeout(timer);
      timer = setTimeout(() => { status.textContent = ""; }, 2000);
    };
  });

  const views = document.querySelector(".views");
  if (views) {
    const projects = document.querySelector(".projects");
    const setView = compact => {
      projects.classList.toggle("compact", compact);
      views.firstElementChild.setAttribute("aria-pressed", String(!compact));
      views.lastElementChild.setAttribute("aria-pressed", String(compact));
    };
    try { setView(localStorage.getItem("fb.layout") === "compact"); } catch {}
    views.hidden = false;
    for (const button of views.children) {
      button.onclick = () => {
        const compact = button === views.lastElementChild;
        setView(compact);
        try { localStorage.setItem("fb.layout", compact ? "compact" : "cards"); } catch {}
      };
    }
  }
  const projects = document.querySelector(".projects");
  if (projects) {
    for (const time of projects.querySelectorAll("time")) {
      const date = new Date(Number(time.dataset.unix) * 1000);
      time.dateTime = date.toISOString();
      time.title = date.toLocaleString();
      if (time.hasAttribute("data-deadline")) {
        time.textContent = "before " + date.toLocaleString(undefined, {day:"numeric",month:"short",hour:"numeric",minute:"2-digit"});
      } else if (time.matches(".facts > div:first-child time")) {
        time.textContent = date.toLocaleDateString(undefined, {day:"numeric",month:"short",year:"numeric"});
      }
    }
    const observer = new ResizeObserver(entries => {
      for (const entry of entries) {
        if (entry.contentRect.width) drawRidge(entry.target);
      }
    });
    projects.querySelectorAll("canvas").forEach(canvas => observer.observe(canvas));
  }

  const add = document.querySelector(".add");
  if (add && typeof HTMLDialogElement !== "undefined" && location.hash !== "#new-project") {
    const form = document.getElementById("new-project");
    if (!form.classList.contains("visible")) {
      const dialog = document.createElement("dialog");
      dialog.setAttribute("aria-labelledby","create-title");
      const close = document.createElement("button");
      close.className = "icon";
      close.type = "button";
      close.setAttribute("aria-label", "Cancel");
      close.textContent = "×";
      close.onclick = () => dialog.close();
      dialog.append(form, close);
      document.body.append(dialog);
      add.onclick = event => {
        event.preventDefault();
        dialog.showModal();
        form.querySelector("#name").focus();
      };
    }
  }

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
    const content = [...button.childNodes];
    button.textContent = label;
    window.addEventListener("pageshow", () => {
      button.disabled = false;
      button.replaceChildren(...content);
    }, { once: true });
  });
});

// Decorative contour map. Stable per project, independent of its activity.
function drawRidge(canvas) {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const ratio = Math.min(devicePixelRatio, 2);
  canvas.width = canvas.clientWidth * ratio;
  canvas.height = canvas.clientHeight * ratio;
  ctx.scale(canvas.width / 760, canvas.height / 180);
  const phase = Number(canvas.dataset.seed) * 2.4;
  const glow = ctx.createRadialGradient(600, 110, 1, 600, 110, 294);
  glow.addColorStop(0, "#ff5923");
  glow.addColorStop(.5, "#89230e");
  glow.addColorStop(1, "#201312");
  ctx.fillStyle = glow;
  ctx.fillRect(0, 0, 760, 180);
  for (let row = 0; row < 72; row++) {
    const t = row / 71;
    ctx.beginPath();
    for (let x = 0; x <= 764; x += 3) {
      const center = 590 + Math.sin(phase + t * 5) * 58;
      const peak = Math.exp(-(((x - center) / 106) ** 2));
      const y = 92 + 134 * t - peak * (76 - t * 29)
        + 22 * Math.sin(x / 55 + t * 6 + phase) + 8 * Math.cos(x / 28 - t * 4);
      ctx.lineTo(x,y);
    }
    ctx.lineTo(764,255);
    ctx.lineTo(0,255);
    ctx.fillStyle = "#1a100e";
    ctx.fill();
    ctx.lineWidth = .9;
    ctx.strokeStyle = "hsl(" + (24 - t * 16) + " 100% " + (74 - t * 45) + "%)";
    ctx.stroke();
  }
}
