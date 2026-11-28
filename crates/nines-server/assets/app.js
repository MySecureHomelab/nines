// nines — petit JS sans dépendance : fonds tramés, dot-art, dates relatives, confirmations.
(() => {
  "use strict";

  // Matrice de Bayer 8x8 normalisée : seuil de tramage ordonné par pixel.
  const BAYER = [
    0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26,
    12, 44, 4, 36, 14, 46, 6, 38, 60, 28, 52, 20, 62, 30, 54, 22,
    3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25,
    15, 47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21,
  ].map((v) => (v + 0.5) / 64);

  const hash = (x, y) => { const s = Math.sin(x * 12.9898 + y * 78.233) * 43758.5453; return s - Math.floor(s); };
  const clamp = (v, a = 0, b = 1) => Math.min(b, Math.max(a, v));
  const smooth = (a, b, v) => { const t = clamp((v - a) / (b - a)); return t * t * (3 - 2 * t); };
  const mix = (c1, c2, t) => [c1[0] + (c2[0] - c1[0]) * t, c1[1] + (c2[1] - c1[1]) * t, c1[2] + (c2[2] - c1[2]) * t];
  const ramp = (stops, t) => {
    t = clamp(t);
    const n = stops.length - 1, i = Math.min(n - 1, Math.floor(t * n));
    return mix(stops[i], stops[i + 1], t * n - i);
  };

  // Chaque preset : (u, v, t) -> [intensité 0..1, couleur rgb]. u, v dans 0..1.
  const PRESETS = {
    aurora(u, v, t) {
      const center = 0.92 - 0.95 * u + 0.06 * Math.sin(u * 5 + t * 0.6);
      const d = v - center;
      const core = Math.exp(-(d * d) / 0.006);
      const glow = Math.exp(-(d * d) / 0.07) * 0.55;
      const color = ramp([[70, 110, 255], [90, 220, 255], [255, 255, 255], [255, 170, 60], [255, 60, 60]], clamp(0.5 - d * 3.2));
      return [core + glow * (0.7 + 0.3 * Math.sin(u * 13 + t)), color];
    },
    tide(u, v, t) {
      const g = u * 0.55 + v * 0.75 + 0.06 * Math.sin(u * 6 - t * 0.8) * Math.cos(v * 4 + t * 0.5);
      const i = smooth(0.35, 1.25, g);
      return [i, ramp([[20, 50, 140], [40, 120, 220], [110, 220, 235], [235, 250, 255]], i)];
    },
    ember(u, v, t) {
      const dx = u - 0.5, dy = v - 1.25;
      const r = Math.sqrt(dx * dx * 0.6 + dy * dy);
      const flicker = 0.05 * Math.sin(u * 22 + t * 2) * Math.sin(v * 9 - t);
      const i = 1 - smooth(0.25, 1.1, r) + flicker;
      return [i, ramp([[120, 20, 20], [230, 70, 30], [255, 170, 60], [255, 235, 180]], i)];
    },
    mono(u, v, t) {
      const g = u * 0.7 + (1 - v) * 0.5 + 0.05 * Math.sin(v * 7 + t * 0.7);
      const i = smooth(0.3, 1.25, g);
      return [i * 0.85, [200, 200, 200]];
    },
  };

  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function renderer(canvas, cell, shade) {
    const ctx = canvas.getContext("2d");
    let img = null;
    const resize = () => {
      const r = canvas.getBoundingClientRect();
      canvas.width = Math.max(1, Math.ceil(r.width / cell));
      canvas.height = Math.max(1, Math.ceil(r.height / cell));
      img = ctx.createImageData(canvas.width, canvas.height);
    };
    const draw = (t) => {
      const { width: w, height: h } = canvas;
      const data = img.data;
      for (let y = 0; y < h; y++) {
        for (let x = 0; x < w; x++) {
          const [i, c] = shade(x / w, y / h, t, x, y, w, h);
          const k = (y * w + x) * 4;
          if (i > BAYER[(y & 7) * 8 + (x & 7)]) {
            data[k] = c[0]; data[k + 1] = c[1]; data[k + 2] = c[2]; data[k + 3] = 255;
          } else {
            data[k + 3] = 0;
          }
        }
      }
      ctx.putImageData(img, 0, 0);
    };
    return { resize, draw };
  }

  // Animation lente (~12 fps), en pause quand l'onglet est caché ou si l'utilisateur réduit les animations.
  function animate(canvas, cell, shade, still) {
    const r = renderer(canvas, cell, shade);
    r.resize();
    r.draw(0);
    new ResizeObserver(() => { r.resize(); r.draw(performance.now() / 1000); }).observe(canvas);
    if (still || reduceMotion) return;
    let last = 0;
    const tick = (now) => {
      if (!document.hidden && now - last > 80) { last = now; r.draw(now / 1000); }
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }

  document.querySelectorAll("canvas[data-dither]").forEach((c) => {
    const preset = PRESETS[c.dataset.dither];
    if (preset) animate(c, c.hasAttribute("data-static") ? 3 : 4, preset, c.hasAttribute("data-static"));
  });

  // Dot-art de la page d'auth : colonnes cylindriques ombrées, lumière qui balaie lentement.
  const PILLARS = [
    { x: 0.18, r: 0.05, top: 0.06, ruin: 0.18 },
    { x: 0.5, r: 0.04, top: 0.2, ruin: 0.3 },
    { x: 0.8, r: 0.046, top: 0.02, ruin: 0.12 },
  ];
  function pillars(u, v, t, x, y, w, h) {
    const aspect = w / h;
    const light = 0.35 * Math.sin(t * 0.25);
    const n0 = hash(x, y);
    let best = 0;
    for (const p of PILLARS) {
      const r0 = p.r / aspect;
      const dx = u - p.x;
      // Poussière : points épars autour du sommet en ruine.
      if (v > p.top - 0.05 && v < p.top + p.ruin && Math.abs(dx) < r0 * 2.2) {
        const near = 1 - Math.abs(dx) / (r0 * 2.2);
        if (n0 > 0.985 - 0.02 * near) best = Math.max(best, 0.9);
      }
      if (v < p.top || v > 0.97) continue;
      const capital = v < p.top + 0.03 ? 1.45 : v < p.top + 0.045 ? 1.2 : 1;
      const base = v > 0.94 ? 1.4 : v > 0.925 ? 1.18 : 1;
      const r = r0 * Math.max(capital, base);
      const n = dx / r;
      if (Math.abs(n) >= 1) continue;
      let s = Math.sqrt(1 - n * n) * (0.66 - 0.4 * (n - light));
      if (capital === 1 && base === 1) s *= 0.72 + 0.28 * Math.cos(n * Math.PI * 8);
      // Érosion : en haut du fût les points disparaissent au hasard, de plus en plus vers le sommet.
      const ruin = smooth(p.top + p.ruin, p.top, v);
      if (n0 < ruin * 0.85) continue;
      best = Math.max(best, s * (0.5 + 0.5 * smooth(1, 0.35, v)));
    }
    return [best, [210, 210, 210]];
  }
  document.querySelectorAll("canvas[data-pillars]").forEach((c) => animate(c, 3, pillars, false));

  // Dates relatives ("il y a 12 s"), le texte absolu reste en title.
  // Dates relatives compactes ("now", "5m ago", "4h ago", "3d ago"), puis date courte au-delà
  // d'une semaine ; la date exacte reste au survol. Même règle partout.
  const pageLang = document.documentElement.lang || undefined;
  const rtf = new Intl.RelativeTimeFormat(pageLang, { numeric: "auto", style: "narrow" });
  const exact = new Intl.DateTimeFormat(pageLang, { dateStyle: "medium", timeStyle: "short" });
  const shortDay = new Intl.DateTimeFormat(pageLang, { month: "short", day: "numeric" });
  const shortDayYear = new Intl.DateTimeFormat(pageLang, { year: "numeric", month: "short", day: "numeric" });
  const relTimes = document.querySelectorAll("time[data-rel]");
  function updateTimes() {
    const now = Date.now();
    relTimes.forEach((el) => {
      const t = Date.parse(el.dateTime);
      if (Number.isNaN(t)) return;
      el.title = exact.format(t);
      const s = Math.round((t - now) / 1000);
      const abs = Math.abs(s);
      el.textContent =
        abs < 45 ? rtf.format(0, "second") :
        abs < 3600 ? rtf.format(Math.round(s / 60), "minute") :
        abs < 86400 ? rtf.format(Math.round(s / 3600), "hour") :
        abs < 7 * 86400 ? rtf.format(Math.round(s / 86400), "day") :
        (new Date(t).getFullYear() === new Date(now).getFullYear() ? shortDay : shortDayYear).format(t);
    });
  }
  if (relTimes.length) { updateTimes(); setInterval(updateTimes, 10000); }

  // Filtre instantané des cartes (galerie des intégrations).
  document.querySelectorAll("input[data-filter]").forEach((input) => {
    const cards = [...document.querySelectorAll(input.dataset.filter)];
    const empty = document.querySelector("[data-filter-empty]");
    input.addEventListener("input", () => {
      const q = input.value.trim().toLowerCase();
      let shown = 0;
      cards.forEach((c) => {
        const hit = !q || c.dataset.search.toLowerCase().includes(q);
        c.hidden = !hit;
        shown += hit;
      });
      document.querySelectorAll("[data-section]").forEach((s) => {
        s.hidden = !s.querySelector(".kind-card:not([hidden])");
      });
      if (empty) empty.hidden = shown > 0;
    });
  });

  // "All apps" masque la sélection fine.
  document.querySelectorAll("[data-toggle-routing]").forEach((box) => {
    const target = document.querySelector("[data-routing]");
    box.addEventListener("change", () => { if (target) target.hidden = box.checked; });
  });

  // Dates absolues dans le fuseau du visiteur (pages publiques réglées en "local").
  document.querySelectorAll("time[data-local]").forEach((el) => {
    const t = new Date(el.dateTime);
    if (!Number.isNaN(t.getTime())) el.textContent = t.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  });

  // Glisser-déposer des lignes (ordre des apps et des groupes sur les status pages).
  document.querySelectorAll("tbody[data-reorder]").forEach((body) => {
    let dragged = null;
    body.addEventListener("dragstart", (e) => {
      dragged = e.target.closest("tr[data-id]");
      if (dragged) dragged.classList.add("dragging");
    });
    body.addEventListener("dragover", (e) => {
      e.preventDefault();
      const over = e.target.closest("tr[data-id]");
      if (!dragged || !over || over === dragged) return;
      const after = e.clientY > over.getBoundingClientRect().top + over.offsetHeight / 2;
      over.parentNode.insertBefore(dragged, after ? over.nextSibling : over);
    });
    body.addEventListener("dragend", () => {
      if (!dragged) return;
      dragged.classList.remove("dragging");
      dragged = null;
      const ids = [...body.querySelectorAll("tr[data-id]")].map((r) => Number(r.dataset.id));
      fetch(body.dataset.reorder, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ ids }) })
        .then((r) => { if (!r.ok) throw new Error(r.status); body.classList.add("saved"); setTimeout(() => body.classList.remove("saved"), 800); })
        .catch(() => window.location.reload());
    });
  });

  // Formulaire d'app : n'affiche que les champs du type choisi.
  document.querySelectorAll("[data-kinds]").forEach((set) => {
    const form = set.closest("form");
    const target = form.querySelector("[data-target]");
    const label = form.querySelector("[data-target-label]");
    const apply = () => {
      const cur = set.querySelector("input:checked");
      if (!cur) return;
      form.querySelectorAll("[data-for-type]").forEach((el) => { el.hidden = !el.dataset.forType.split(" ").includes(cur.value); });
      if (label && cur.dataset.label) label.textContent = cur.dataset.label;
      if (target) target.placeholder = cur.dataset.placeholder;
    };
    set.addEventListener("change", apply);
    apply();
  });

  // Barres d'uptime : cliquer-glisser pour résumer une période (un clic = un jour).
  const T = {
    en: { days: (n) => (n > 1 ? `${n} days` : "1 day"), down: "down", degraded: "degraded", issues: (n) => (n > 1 ? `${n} days with issues` : "1 day with issues"), none: "No data for this period", clear: "Clear selection", noIssue: "No downtime" },
    fr: { days: (n) => (n > 1 ? `${n} jours` : "1 jour"), down: "de panne", degraded: "dégradé", issues: (n) => (n > 1 ? `${n} jours avec incident` : "1 jour avec incident"), none: "Pas de données sur cette période", clear: "Effacer la sélection", noIssue: "Aucune coupure" },
  };
  const lang = document.documentElement.lang === "fr" ? "fr" : "en";
  const t = T[lang];
  const fmtDay = new Intl.DateTimeFormat(lang, { month: "short", day: "numeric", timeZone: "UTC" });
  const dur = (min) => (min >= 120 ? `~${Math.round(min / 60)} h` : `~${Math.max(1, Math.round(min))} min`);
  let selecting = 0;
  document.querySelectorAll("svg[data-bars]").forEach((svg) => {
    const bars = [...svg.querySelectorAll("g[data-day]")];
    if (!bars.length) return;
    const panel = document.createElement("div");
    panel.className = "bars-range";
    panel.hidden = true;
    panel.setAttribute("role", "status");
    (svg.nextElementSibling && svg.nextElementSibling.classList.contains("svc-axis") ? svg.nextElementSibling : svg).after(panel);
    // Petits écrans : seulement les 30 derniers jours (le viewBox est recadré, l'axe suit).
    const full = svg.getAttribute("viewBox");
    let first = 0;
    const fit = () => {
      first = window.innerWidth < 600 ? Math.max(0, bars.length - 30) : 0;
      svg.setAttribute("viewBox", first ? `${first * 6} 0 ${(bars.length - first) * 6 - 2} 32` : full);
      const label = svg.parentElement.querySelector("[data-axis-days]");
      if (label) label.textContent = bars.length - first;
    };
    fit();
    window.addEventListener("resize", fit);
    const at = (e) => {
      const r = svg.getBoundingClientRect();
      const n = bars.length - first;
      return first + Math.min(n - 1, Math.max(0, Math.floor(((e.clientX - r.left) / r.width) * n)));
    };
    let start = null;
    const paint = (a, b) => {
      const [lo, hi] = a <= b ? [a, b] : [b, a];
      svg.classList.add("has-sel");
      bars.forEach((g, i) => g.classList.toggle("sel", i >= lo && i <= hi));
      return [lo, hi];
    };
    const clear = () => {
      svg.classList.remove("has-sel");
      bars.forEach((g) => g.classList.remove("sel"));
      if (!panel.hidden) selecting--;
      panel.hidden = true;
    };
    const summary = (lo, hi) => {
      let up = 0, deg = 0, total = 0, downMin = 0, degMin = 0, bad = 0;
      for (const g of bars.slice(lo, hi + 1)) {
        const d = g.dataset;
        if (!d.total) continue;
        const [u, dg, tt, m] = [+d.up, +d.degraded, +d.total, +d.minutes];
        up += u; deg += dg; total += tt;
        downMin += ((tt - u) / tt) * m;
        degMin += (dg / tt) * m;
        if (u < tt || dg > 0) bad++;
      }
      const from = fmtDay.format(new Date(bars[lo].dataset.day));
      const to = fmtDay.format(new Date(bars[hi].dataset.day));
      const head = `${lo === hi ? from : `${from} – ${to}`} · ${t.days(hi - lo + 1)}`;
      if (!total) return [head, t.none];
      const pct = up >= total ? "100%" : `${(Math.floor((up / total) * 10000) / 100).toFixed(2)}%`;
      const parts = [pct];
      parts.push(downMin >= 0.5 ? `${dur(downMin)} ${t.down}` : t.noIssue);
      if (degMin >= 0.5) parts.push(`${dur(degMin)} ${t.degraded}`);
      if (bad && lo !== hi) parts.push(t.issues(bad));
      return [head, parts.join(" · ")];
    };
    const show = (lo, hi) => {
      const [head, body] = summary(lo, hi);
      panel.replaceChildren();
      const h = document.createElement("strong");
      h.textContent = head;
      const b = document.createElement("span");
      b.className = "mono";
      b.textContent = body;
      const x = document.createElement("button");
      x.type = "button";
      x.className = "bars-clear";
      x.setAttribute("aria-label", t.clear);
      x.textContent = "×";
      x.addEventListener("click", clear);
      panel.append(h, b, x);
      if (panel.hidden) selecting++;
      panel.hidden = false;
    };
    svg.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      e.preventDefault();
      start = at(e);
      svg.setPointerCapture(e.pointerId);
      const [lo, hi] = paint(start, start);
      show(lo, hi);
    });
    svg.addEventListener("pointermove", (e) => {
      if (start === null) return;
      const [lo, hi] = paint(start, at(e));
      show(lo, hi);
    });
    const end = () => { start = null; };
    svg.addEventListener("pointerup", end);
    svg.addEventListener("pointercancel", end);
    document.addEventListener("keydown", (e) => { if (e.key === "Escape") clear(); });
  });

  // Rechargement périodique des pages publiques, suspendu tant qu'une période est sélectionnée.
  const refresh = document.querySelector('meta[name="nines-refresh"]');
  if (refresh) {
    const every = Math.max(10, +refresh.content || 60) * 1000;
    const tick = () => (selecting > 0 || document.hidden ? setTimeout(tick, 5000) : window.location.reload());
    setTimeout(tick, every);
  }

  // Formulaire d'app : « Test » exécute le check avec les valeurs saisies, sans enregistrer.
  document.querySelectorAll("[data-test]").forEach((btn) => {
    const form = btn.closest("form");
    const out = form.querySelector("[data-test-result]");
    const label = { up: "Operational", degraded: "Degraded", down: "Down", invalid: "Invalid", info: "Heartbeat" };
    btn.addEventListener("click", async () => {
      btn.disabled = true;
      out.hidden = false;
      out.className = "test-result running";
      out.textContent = "Running the check…";
      try {
        const res = await fetch(btn.dataset.test, { method: "POST", body: new URLSearchParams(new FormData(form)) });
        const r = await res.json();
        out.replaceChildren();
        out.className = `test-result test-${r.status}`;
        const pill = document.createElement("span");
        pill.className = `pill pill-${r.status === "invalid" ? "down" : r.status === "info" ? "pending" : r.status}`;
        pill.append(document.createElement("i"), label[r.status] || r.status);
        out.append(pill);
        const facts = [];
        if (r.http_status) facts.push(`HTTP ${r.http_status}`);
        if (r.latency_ms != null) facts.push(`${r.latency_ms} ms`);
        if (r.cert_expires_at) facts.push(`certificate until ${r.cert_expires_at.slice(0, 10)}`);
        if (r.dns_answer) facts.push(r.dns_answer);
        if (facts.length) {
          const f = document.createElement("span");
          f.className = "mono small";
          f.textContent = facts.join(" · ");
          out.append(f);
        }
        if (r.error) {
          const e = document.createElement("span");
          e.className = "mono small muted";
          e.textContent = r.error;
          if (r.error_detail && r.error_detail !== r.error) e.title = r.error_detail;
          out.append(e);
        }
      } catch {
        out.className = "test-result test-down";
        out.textContent = "The test could not run.";
      } finally {
        btn.disabled = false;
      }
    });
  });

  document.querySelectorAll("[data-print]").forEach((b) => b.addEventListener("click", () => window.print()));
  document.addEventListener("click", (e) => {
    const b = e.target.closest("[data-confirm-click]");
    if (b && !window.confirm(b.dataset.confirmClick)) e.preventDefault();
  });

  // Confirmation avant les actions destructrices (pas d'onclick inline : CSP stricte).
  document.addEventListener("submit", (e) => {
    const msg = e.target.dataset && e.target.dataset.confirm;
    if (msg && !window.confirm(msg)) e.preventDefault();
  });
})();
